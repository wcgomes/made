//! The engine of one conversation: what Codex says becomes events. What the
//! user does is in `actions`, subagents and stored conversations are in
//! `threads`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Map, Value};

use super::content::{
    self, changes, error_text, failure, flag, list, notice, replies, string, Place, IMAGES, REPLY,
};
use super::link::Link;
use super::requests::{self, Asked, Call};
use super::rewind::{own, Look, Rewind};
use super::settings::{Catalog, Settings};
use super::threads::{Agent, Background, Facts, Pages};
use super::usage::Usage;
use super::{greeting, is_supported, version_in, NEEDED};
use crate::look::Finds;
use crate::process::Input;
use crate::watch::Watch;
use crate::wire::Message;
use crate::{
    Activity, AgentOption, Capabilities, ChatError, Command, ConversationId, Event, Item, ItemId,
    ItemKind, ItemState, Made, NoticeKind, Opened, OptionKind, Outcome, Outlet, PromptId, Reason,
    Reply, Request, RequestId, RequestKind, Server, TaskId, Text, Tool, UserMessage, ValueId,
};

/// What a conversation begins with.
pub(super) struct Start {
    pub conversation: Option<String>,
    pub folder: PathBuf,
    pub options: Vec<(OptionKind, ValueId)>,
}

/// Runs until Codex ends or the connection is closed. `greeted` is the answer
/// to the greeting where that was sent already.
pub(super) fn run(
    start: Start,
    outlet: Outlet,
    link: Link,
    greeted: Option<Value>,
    inbox: Receiver<Input>,
) {
    let mut session = Session::new(start, outlet, link);
    match greeted {
        Some(answer) => session.greeted(Ok(answer)),
        None => session.ask("initialize", greeting(), Ours::Initialize),
    }
    let mut reads = true;
    while !matches!(session.phase, Phase::Over) {
        session.look_at_servers();
        session.look_at_provider_usage();
        let due = session.branch_due().into_iter();
        let input = match due
            .chain(session.servers.wait())
            .chain(session.usage_due)
            .min()
        {
            None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(due) => inbox.recv_timeout(due.saturating_duration_since(Instant::now())),
        };
        match input {
            Err(RecvTimeoutError::Timeout) => {
                if session
                    .branch_due()
                    .is_some_and(|due| due <= Instant::now())
                {
                    session.branch_is_free();
                }
            }
            Ok(Input::Message(message)) => session.message(message),
            Ok(Input::Action(action)) => session.action(action),
            Ok(Input::Ended) => {
                reads = false;
                session.ended();
            }
            Ok(Input::Close) | Err(RecvTimeoutError::Disconnected) => session.close(),
        }
    }
    drop(session);
    // Codex may still write while it ends.
    while reads {
        reads = !matches!(inbox.recv(), Ok(Input::Ended) | Err(_));
    }
}

pub(super) enum Phase {
    /// Before the conversation is on screen, with the messages that came
    /// earlier.
    Opening(Vec<Value>),
    Open,
    /// `Ended` was reported, or nobody listens any more.
    Over,
}

/// What Made asked Codex.
pub(super) enum Ours {
    Initialize,
    Account,
    /// The account again, after a change to a sign-in of another name.
    AccountAgain,
    ProviderUsage,
    /// The configuration, for the address that an API key is used at.
    Address,
    Thread,
    /// The settings that were missing at the opening.
    Prepared(Map<String, Value>, Vec<OptionKind>),
    Models,
    Skills,
    /// The servers, after those of earlier pages.
    Servers(Vec<Server>),
    /// A message, by the identifier Made gave it.
    Prompt {
        id: String,
        steers: bool,
    },
    Set {
        option: OptionKind,
        change: Value,
    },
    /// Stored items.
    Page {
        thread: String,
        older: bool,
        limit: u32,
    },
    /// Stored items that are looked through for files and images.
    LookBack {
        cursor: String,
        limit: u32,
        finds: Finds,
        /// Pages that may still be read.
        left: u32,
    },
    Terminals(String),
    /// Stored answers with the messages that can be taken back.
    Turns {
        look: Look,
        cursor: Option<Value>,
        limit: u32,
    },
    Revert,
    Fork(Option<Text>),
    /// The new conversation, whose name was set.
    Named(String),
    /// A background command of this conversation was asked to end.
    Stopped(String),
    /// What a subagent of a conversation that is open elsewhere does now.
    Agent(String),
    Join(String),
    /// The effect shows elsewhere.
    Other,
}

/// A message on its way.
pub(super) struct Sent {
    pub purpose: Purpose,
    pub message: UserMessage,
    pub thread: String,
    pub input: Value,
    /// Settings that change with it.
    pub change: Option<Value>,
}

pub(super) enum Purpose {
    Prompt(PromptId),
    /// The answer to a question, by its request.
    Reply(RequestId, Vec<Reply>),
    /// The go-ahead for a plan, or words about it.
    Plan(RequestId),
}

/// An item that has not ended.
pub(super) struct Running {
    pub thread: String,
    pub item: Item,
    /// The process of a command; empty while Codex has not named it, as when
    /// it asked for permission first.
    pub process: Option<String>,
    pub started: Option<SystemTime>,
}

pub(super) struct Session {
    pub start: Start,
    outlet: Outlet,
    pub link: Link,
    pub phase: Phase,
    version: String,
    /// Codex's identifier of the conversation; empty before it has one.
    pub thread: String,
    /// The identifier was reported. A new conversation is stored, and can be
    /// opened again, only once something was sent.
    is_named: bool,
    directory: PathBuf,
    /// An answer was in progress when the conversation was opened.
    pub is_active: bool,
    /// The last answer before the conversation was opened did not end by itself.
    pub was_stopped: bool,

    sent: u64,
    pub ours: HashMap<u64, Ours>,
    pub settings: Settings,
    pub catalog: Catalog,
    options: Vec<AgentOption>,
    commands: Vec<Command>,

    pub requests: HashMap<RequestId, Asked>,
    pub items: HashMap<ItemId, Running>,
    pub prompts: HashMap<String, Sent>,
    /// Messages of the user that were reported when Codex accepted them.
    pub shown: HashSet<String>,
    /// Questions in messages, by the identifier of their item.
    pub questions: HashMap<ItemId, Item>,
    /// The plan of this answer.
    plan: Option<(String, Text)>,

    pub agents: HashMap<String, Agent>,
    pub background: HashMap<TaskId, Background>,
    /// Where the stored items of a conversation go on.
    pub pages: HashMap<String, Pages>,

    /// When Codex asked the model for what it writes now.
    asked: Option<Instant>,
    /// It began to write text. A tool that ends then was asked for with it.
    writes: bool,
    /// The last item of this answer.
    last: Option<ItemId>,
    /// The answer in progress.
    pub turn: Option<String>,
    pub working: bool,
    pub stopping: bool,
    /// The error of this answer has its item.
    told: bool,
    /// Notices that do not belong to an answer.
    notices: HashSet<String>,
    pub rewind: Rewind,
    pub servers: Watch,
    count: u64,
    provider_usage: Usage,
    usage_plan: Option<String>,
    usage_provider: Option<String>,
    usage_ready: bool,
    usage_stale: bool,
    usage_read_at: Option<Instant>,
    usage_due: Option<Instant>,
}

impl Session {
    fn new(start: Start, outlet: Outlet, link: Link) -> Self {
        Self {
            directory: start.folder.clone(),
            thread: start.conversation.clone().unwrap_or_default(),
            is_named: start.conversation.is_some(),
            start,
            outlet,
            link,
            phase: Phase::Opening(Vec::new()),
            version: String::new(),
            is_active: false,
            was_stopped: false,
            // The greeting of a shared server had the first number.
            sent: 1,
            ours: HashMap::new(),
            settings: Settings::default(),
            catalog: Catalog::default(),
            options: Vec::new(),
            commands: Vec::new(),
            requests: HashMap::new(),
            items: HashMap::new(),
            prompts: HashMap::new(),
            shown: HashSet::new(),
            questions: HashMap::new(),
            plan: None,
            agents: HashMap::new(),
            background: HashMap::new(),
            pages: HashMap::new(),
            asked: None,
            writes: false,
            last: None,
            turn: None,
            working: false,
            stopping: false,
            told: false,
            notices: HashSet::new(),
            rewind: Rewind::default(),
            servers: Watch::default(),
            count: 0,
            provider_usage: Usage::default(),
            usage_plan: None,
            usage_provider: None,
            usage_ready: false,
            usage_stale: false,
            usage_read_at: None,
            usage_due: None,
        }
    }

    pub(super) fn emit(&mut self, event: Event) {
        if !matches!(self.phase, Phase::Over) && !self.outlet.send(event) {
            self.close();
        }
    }

    pub(super) fn put(&mut self, item: Item) {
        if item.parent.is_none() && self.turn.is_some() {
            match item.kind {
                ItemKind::Answer(_) | ItemKind::Thinking(_) => {
                    self.writes = true;
                    self.last = Some(item.id.clone());
                }
                ItemKind::Tool(_) => {
                    self.last = Some(item.id.clone());
                    if item.state.is_finished() && !self.writes {
                        self.asked = Some(Instant::now());
                    }
                }
                _ => {}
            }
        }
        self.emit(Event::Item(item));
    }

    /// Asks Codex for something; its answer comes with the number.
    pub(super) fn ask(&mut self, method: &str, params: Value, what: Ours) {
        self.sent += 1;
        self.link
            .write(&json!({ "id": self.sent, "method": method, "params": params }));
        self.ours.insert(self.sent, what);
    }

    /// Leaves the conversation. An answer of the process that ends now is
    /// stopped; on the shared server it goes on.
    fn close(&mut self) {
        if matches!(self.phase, Phase::Over) {
            return;
        }
        self.phase = Phase::Over;
        if self.link.own().is_some() {
            self.interrupt();
        } else if !self.thread.is_empty() {
            let threads: Vec<_> = self
                .agents
                .iter()
                .filter(|(_, agent)| agent.is_live)
                .map(|(thread, _)| thread.clone())
                .chain([self.thread.clone()])
                .collect();
            for thread in threads {
                self.ask(
                    "thread/unsubscribe",
                    json!({ "threadId": thread }),
                    Ours::Other,
                );
            }
        }
        self.link.leave();
    }

    pub(super) fn interrupt(&mut self) {
        if let Some(turn) = &self.turn {
            let params = json!({ "threadId": self.thread, "turnId": turn });
            self.ask("turn/interrupt", params, Ours::Other);
        }
    }

    pub(super) fn fail(&mut self, error: ChatError) {
        self.emit(Event::Activity(Activity::Ended(error)));
        self.phase = Phase::Over;
        self.link.leave();
        if let Some(process) = self.link.own() {
            process.end();
        }
    }

    /// Codex closed its output or the connection.
    fn ended(&mut self) {
        let is_open = matches!(self.phase, Phase::Open);
        let Some(process) = self.link.own() else {
            return self.fail(Reason::Ended.into());
        };
        let status = process.exit(Duration::from_secs(2));
        let mut errors = process.errors();
        if errors.is_empty() {
            // It is read beside the messages and may be a little behind.
            std::thread::sleep(Duration::from_millis(50));
            errors = process.errors();
        }
        let errors = errors.trim();
        let reason = if is_open {
            Reason::Ended
        } else if errors.contains("unrecognized subcommand") {
            too_old("")
        } else {
            Reason::NotStarted
        };
        let well = status.is_some_and(|status| status.success());
        self.fail(if errors.is_empty() || well {
            reason.into()
        } else {
            ChatError::with_detail(reason, errors)
        });
    }

    /// The list of a conversation, when it belongs to this one.
    pub(super) fn place(&self, thread: &str) -> Option<Place> {
        if thread == self.thread {
            return Some(Place {
                task: None,
                thread: None,
            });
        }
        let agent = self.agents.get(thread)?;
        Some(Place {
            task: Some(agent.task.id.clone()),
            thread: Some(thread.to_owned()),
        })
    }

    pub(super) fn number(&mut self) -> u64 {
        self.count += 1;
        self.count
    }
}

fn too_old(installed: &str) -> Reason {
    Reason::TooOld {
        needed: NEEDED,
        installed: installed.into(),
    }
}

/// The reason in the words with which Codex refuses to open a conversation.
fn refusal(error: &Value) -> ChatError {
    let words = string(error, "message").unwrap_or_default();
    let reason = if words.contains("already has an active writer") {
        Reason::InUse
    } else if words.contains("no rollout found")
        || words.contains("invalid session id")
        || words.contains("invalid thread id")
        || words.contains("thread not found")
    {
        Reason::NotFound
    } else {
        Reason::NotStarted
    };
    ChatError::with_detail(reason, words)
}

pub(super) fn refused(error: &Value) -> ChatError {
    ChatError::with_detail(Reason::Refused, error_text(error))
}

/// The opening.
impl Session {
    fn greeted(&mut self, answer: Result<Value, Value>) {
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                let error = ChatError::with_detail(Reason::Protocol, error_text(&error));
                return self.fail(error);
            }
        };
        let version = version_in(string(&answer, "userAgent").unwrap_or_default());
        if !is_supported(version) {
            return self.fail(too_old(version).into());
        }
        self.version = version.to_owned();
        self.link.write(&json!({ "method": "initialized" }));
        self.ask("account/read", json!({}), Ours::Account);
    }

    /// Read the sign-in mode and plan without retaining account identity.
    fn account(&mut self, answer: &Value) {
        let is_out =
            answer.get("account").is_some_and(Value::is_null) && flag(answer, "requiresOpenaiAuth");
        if is_out {
            return self.fail(Reason::SignedOut.into());
        }
        let account = &answer["account"];
        self.provider_usage.account(string(account, "type"));
        self.set_usage_plan(account);
        // Off unless asked for: the tool with which Codex keeps a task list.
        let config = json!({ "tools.update_plan.enabled": true });
        let mut params = json!({ "cwd": self.start.folder, "config": config });
        for (option, value) in &self.start.options {
            if *option == OptionKind::Model {
                params["model"] = value.as_str().into();
            }
        }
        if let Some(id) = &self.start.conversation {
            params["threadId"] = id.as_str().into();
            params["excludeTurns"] = true.into();
            self.ask("thread/resume", params, Ours::Thread);
        } else {
            params["threadSource"] = "user".into();
            self.ask("thread/start", params, Ours::Thread);
        }
    }

    /// The conversation is there, but not on screen.
    fn thread_opened(&mut self, answer: &Value) {
        let thread = answer.get("thread").unwrap_or(&Value::Null);
        let Some(id) = string(thread, "id") else {
            return self.fail(Reason::Protocol.into());
        };
        self.thread = id.to_owned();
        self.is_active = thread
            .get("status")
            .is_some_and(|status| string(status, "type") == Some("active"));
        self.usage_provider = string(answer, "modelProvider")
            .or_else(|| string(thread, "modelProvider"))
            .map(str::to_owned);
        self.settings.read(answer);
        self.emit(Event::Opened(Opened {
            conversation: self.is_named.then(|| ConversationId::from(id)),
            version: Some(self.version.as_str().into()),
            capabilities: Capabilities {
                images: Some(IMAGES),
                prompt_during_answer: true,
                own: own(thread),
            },
        }));
        if let Some(title) = string(thread, "name")
            .filter(|name| !name.is_empty())
            .or_else(|| string(thread, "preview").filter(|preview| !preview.is_empty()))
        {
            self.emit(Event::Title(title.into()));
        }
        if let Some(folder) = string(answer, "cwd") {
            self.directory = folder.into();
        }
        self.emit(Event::Directory(self.directory.clone().into()));
        self.ask("model/list", json!({ "limit": 100 }), Ours::Models);
        self.ask_skills();
        if self.is_named {
            self.emit(Event::Activity(Activity::Loading));
            let thread = self.thread.clone();
            self.ask_page(&thread, false);
        } else {
            self.prepare();
        }
    }

    /// Sets what was in use before a switch of modes. No message goes out
    /// before that.
    pub(super) fn prepare(&mut self) {
        let (change, refused) = self.settings.changes(&self.start.options);
        if change.is_empty() {
            return self.opened(refused, None);
        }
        let mut params = change.clone();
        params.insert("threadId".to_owned(), self.thread.as_str().into());
        self.ask(
            "thread/settings/update",
            params.into(),
            Ours::Prepared(change, refused),
        );
    }

    fn opened(&mut self, refused: Vec<OptionKind>, error: Option<ChatError>) {
        let Phase::Opening(early) = std::mem::replace(&mut self.phase, Phase::Open) else {
            return;
        };
        self.tell_options();
        self.tell_commands();
        self.tell_provider_usage();
        self.ask_provider_usage();
        for option in refused {
            let error = error.clone().unwrap_or_else(|| Reason::Refused.into());
            self.emit(Event::OptionRefused { option, error });
        }
        if self.is_active {
            self.work();
        }
        for message in early {
            self.say(message);
        }
        if self.is_named {
            let thread = self.thread.clone();
            self.ask_terminals(&thread);
        }
        if !self.working {
            let stopped = std::mem::take(&mut self.was_stopped);
            let last = if stopped {
                Outcome::Stopped
            } else {
                Outcome::None
            };
            self.emit(Event::Activity(Activity::Idle(last)));
        }
        self.servers.ask();
    }

    fn ask_skills(&mut self) {
        let params = json!({ "cwds": [self.directory] });
        self.ask("skills/list", params, Ours::Skills);
    }

    pub(super) fn tell_options(&mut self) {
        let options = self.settings.options();
        if matches!(self.phase, Phase::Open) && options != self.options {
            self.options = options.clone();
            self.emit(Event::Options(options));
        }
    }

    fn tell_commands(&mut self) {
        let commands = self.catalog.commands();
        if matches!(self.phase, Phase::Open) && commands != self.commands {
            self.commands = commands.clone();
            self.emit(Event::Commands(commands));
        }
    }
}

/// What Codex says.
impl Session {
    fn message(&mut self, message: Message) {
        let message = match message {
            Message::Whole(text) => match serde_json::from_slice::<Value>(&text) {
                Ok(message) => message,
                // Something a library printed.
                Err(_) => return,
            },
            Message::TooLong { start, end } => return self.too_long(&start, &end),
        };
        if message.get("method").is_none() {
            return self.response(message);
        }
        if let Phase::Opening(early) = &mut self.phase {
            early.push(message);
            return;
        }
        self.say(message);
    }

    /// Of a message over the limit only the ends are known. The method, the
    /// number and the identifiers are at the start; only an error has its
    /// number at the end.
    fn too_long(&mut self, start: &[u8], end: &[u8]) {
        let field = |name: &str| -> Option<Value> {
            let name = format!("\"{name}\":").into_bytes();
            let at = start.windows(name.len()).position(|part| part == name)?;
            let rest = &start[at + name.len()..];
            serde_json::Deserializer::from_slice(rest)
                .into_iter::<Value>()
                .next()?
                .ok()
        };
        let word = |name| field(name).and_then(|value| value.as_str().map(str::to_owned));
        let has_method = start
            .windows(10)
            .take(64)
            .any(|part| part == b"\"method\":\"");
        if !has_method {
            let place = |name: &[u8]| start.windows(name.len()).position(|part| part == name);
            let result = place(b"\"result\":");
            let is_error = place(b"\"error\":")
                .is_some_and(|error| result.is_none_or(|result| error < result));
            let last = || {
                let at = end.windows(5).rposition(|part| part == b"\"id\":")?;
                let digits = end[at + 5..]
                    .iter()
                    .take_while(|byte| byte.is_ascii_digit());
                String::from_utf8(digits.copied().collect())
                    .ok()?
                    .parse()
                    .ok()
            };
            let number = if start.starts_with(b"{\"error\":") {
                last()
            } else {
                field("id").and_then(|id| id.as_u64())
            };
            let Some(what) = number.and_then(|id| self.ours.remove(&id)) else {
                return;
            };
            return match what {
                Ours::Page {
                    thread,
                    older,
                    limit,
                } => self.page_too_large(&thread, older, limit),
                Ours::LookBack {
                    cursor,
                    limit,
                    finds,
                    left,
                } if limit > 1 => {
                    self.ask_look_back(cursor, limit / 4, finds, left);
                }
                Ours::LookBack { finds, .. } => self.emit(finds.event(false)),
                Ours::Turns {
                    look,
                    cursor,
                    limit,
                } => self.turns_too_large(look, cursor, limit),
                Ours::Initialize | Ours::Account | Ours::Thread => {
                    self.fail(Reason::Protocol.into());
                }
                // Without these the choices are shorter, or a list is older.
                Ours::Models
                | Ours::Skills
                | Ours::Terminals(_)
                | Ours::Agent(_)
                | Ours::Join(_)
                | Ours::Other => {}
                // Somebody waits. That it was done is known, but not what
                // came of it.
                what => {
                    let answer = if is_error {
                        Err(json!({ "message": "The error is over 8 MB." }))
                    } else {
                        Ok(Value::Null)
                    };
                    self.answered_by(what, answer);
                }
            };
        }
        let method = word("method").unwrap_or_default();
        let thread = word("threadId").unwrap_or_default();
        if let Some(id) = method
            .contains("request")
            .then(|| field("id"))
            .flatten()
            .filter(|id| id.is_u64())
        {
            if self.owns(&thread) {
                let read = requests::too_large(&method, &thread, word("itemId"));
                self.request(&id, read);
            }
            return;
        }
        match method.as_str() {
            "item/completed" => {
                let Some(raw) = word("id") else { return };
                let known = self
                    .items
                    .keys()
                    .find(|id| id.as_str() == raw || id.as_str().ends_with(&format!(":{raw}")))
                    .cloned();
                if let Some(mut running) = known.and_then(|id| self.items.remove(&id)) {
                    if let ItemKind::Tool(tool) = &mut running.item.kind {
                        tool.error = Some("The result is too large to show.".into());
                    }
                    running.item.state = ItemState::Done;
                    self.put(running.item);
                }
            }
            // The end counts, not what it repeats.
            "turn/completed" if self.place(&thread).is_some() => {
                self.turn_completed(&thread, &json!({ "status": "completed" }));
            }
            _ => {}
        }
    }

    fn response(&mut self, mut message: Value) {
        let Some(what) = message
            .get("id")
            .and_then(Value::as_u64)
            .and_then(|id| self.ours.remove(&id))
        else {
            return;
        };
        let answer = match message.get_mut("error") {
            Some(error) => Err(error.take()),
            None => Ok(message
                .get_mut("result")
                .map(Value::take)
                .unwrap_or_default()),
        };
        self.answered_by(what, answer);
    }

    fn answered_by(&mut self, what: Ours, answer: Result<Value, Value>) {
        match (what, answer) {
            (Ours::Initialize, answer) => self.greeted(answer),
            (Ours::Account, answer) => self.account(&answer.unwrap_or_default()),
            (Ours::AccountAgain, answer) => {
                let answer = answer.unwrap_or_default();
                self.account_changed(string(&answer["account"], "type"), &answer["account"]);
            }
            (Ours::Address, answer) => {
                self.provider_usage.address(&answer.unwrap_or_default());
                self.tell_provider_usage();
            }
            (Ours::ProviderUsage, answer) => match answer {
                Ok(answer) => {
                    self.provider_usage.read(&answer);
                    self.usage_ready = true;
                    self.usage_stale = false;
                    self.tell_provider_usage();
                }
                Err(_) => {
                    self.usage_ready = true;
                    self.usage_stale = true;
                    self.tell_provider_usage();
                }
            },
            (Ours::Thread, Ok(answer)) => self.thread_opened(&answer),
            (Ours::Thread, Err(error)) => self.fail(refusal(&error)),
            (Ours::Prepared(change, refused), Ok(_)) => {
                self.read_settings(&change.into());
                self.opened(refused, None);
            }
            (Ours::Prepared(..), Err(error)) => {
                let wanted: Vec<_> = self.start.options.iter().map(|(kind, _)| *kind).collect();
                self.opened(wanted, Some(refused(&error)));
            }
            (Ours::Models, Ok(answer)) => {
                self.settings.set_models(list(&answer, "data"));
                self.tell_options();
                self.name_models();
            }
            (Ours::Skills, Ok(answer)) => {
                self.catalog.set_skills(list(&answer, "data"));
                self.tell_commands();
            }
            (Ours::Servers(before), answer) => self.servers_told(before, answer),
            (Ours::Prompt { id, steers }, answer) => self.prompt_answered(&id, steers, answer),
            (Ours::Set { change, .. }, Ok(_)) => {
                self.read_settings(&change);
                // The value is confirmed, also when it was in use already.
                self.options.clear();
                self.tell_options();
            }
            (Ours::Set { option, .. }, Err(error)) => {
                let error = refused(&error);
                self.emit(Event::OptionRefused { option, error });
            }
            (Ours::Page { thread, older, .. }, answer) => self.page(&thread, older, answer),
            (
                Ours::LookBack {
                    finds, left, limit, ..
                },
                answer,
            ) => {
                self.looked_back(finds, left, limit, answer);
            }
            (Ours::Terminals(thread), Ok(answer)) => {
                self.terminals(&thread, list(&answer, "data"));
            }
            (Ours::Stopped(thread), _) => self.ask_terminals(&thread),
            (Ours::Turns { look, cursor, .. }, answer) => self.turns(look, cursor, answer),
            (Ours::Revert, answer) => self.revert_answered(answer),
            (Ours::Fork(name), answer) => self.forked(name, answer),
            (Ours::Named(thread), _) => self.let_go(&thread),
            (Ours::Agent(thread), Ok(answer)) => self.agent_read(&thread, &answer),
            (Ours::Join(thread), Ok(answer)) => self.agent_joined(&thread, &answer),
            _ => {}
        }
    }

    /// Whether a request of this conversation can only be answered here. A
    /// process of its own has no other conversations.
    fn owns(&self, thread: &str) -> bool {
        thread == self.thread || self.agents.contains_key(thread) || self.link.own().is_some()
    }

    fn say(&mut self, message: Value) {
        let method = string(&message, "method").unwrap_or_default();
        let null = Value::Null;
        let params = message.get("params").unwrap_or(&null);
        let thread = string(params, "threadId").or_else(|| string(params, "conversationId"));
        if let Some(id) = message.get("id") {
            return self.asked(id, method, params, thread);
        }
        let Some(thread) = thread else {
            return self.general(method, params);
        };
        if method == "thread/closed" && self.is_branch(thread) {
            return self.branch_is_free();
        }
        if thread != self.thread && !self.agents.contains_key(thread) {
            return;
        }
        let is_main = thread == self.thread;
        let turn = params.get("turn").unwrap_or(&null);
        match method {
            "turn/started" => self.turn_started(thread, string(turn, "id").unwrap_or_default()),
            "turn/completed" => self.turn_completed(thread, turn),
            "item/started" | "item/completed" => {
                if let Some(item) = params.get("item") {
                    self.item(thread, item, method == "item/completed");
                }
            }
            "item/agentMessage/delta"
            | "item/plan/delta"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/textDelta" => self.piece(thread, params, "delta"),
            "item/reasoning/summaryPartAdded" => {
                if params.get("summaryIndex").and_then(Value::as_u64) > Some(0) {
                    self.piece(thread, &with_text(params, "\n\n"), "delta");
                }
            }
            "item/commandExecution/outputDelta" => self.output(thread, params),
            "item/mcpToolCall/progress" => {
                let line = format!("{}\n", string(params, "message").unwrap_or_default());
                self.piece(thread, &with_text(params, &line), "delta");
            }
            "item/fileChange/patchUpdated" => self.patched(thread, params),
            "turn/plan/updated" => {
                let id = format!("steps-{}", string(params, "turnId").unwrap_or_default());
                if let Some(place) = self.place(thread) {
                    let plan = ItemKind::Plan(content::steps(params));
                    self.put(place.item(&id, plan, ItemState::Running));
                }
            }
            "error" => self.turn_error(thread, params),
            "serverRequest/resolved" => {
                if let Some(id) = params.get("requestId") {
                    self.request_ended(&request_id(id));
                }
            }
            "warning" | "guardianWarning" if is_main => {
                let text = string(params, "message").unwrap_or_default();
                self.notice_once(NoticeKind::Warning, text);
            }
            "item/autoApprovalReview/completed" => {
                let review = params.get("review").unwrap_or(&null);
                if matches!(string(review, "status"), Some("denied" | "timedOut")) {
                    let words = string(review, "rationale").unwrap_or_default();
                    let text = format!("The automatic review refused this. {words}");
                    let id = format!("review-{}", string(params, "reviewId").unwrap_or_default());
                    if let Some(place) = self.place(thread) {
                        let kind = notice(NoticeKind::Warning, text.trim_end());
                        self.put(place.item(&id, kind, ItemState::Done));
                    }
                }
            }
            "model/rerouted" if is_main => {
                let to = string(params, "toModel").unwrap_or_default();
                let from = string(params, "fromModel").unwrap_or_default();
                let text = format!("Codex answers with {to} instead of {from}.");
                let id = format!("model-{}", self.number());
                let kind = notice(NoticeKind::Information, text);
                self.put(Item::new(id, kind, ItemState::Done));
            }
            "model/rerouted" => {
                let mut facts = Facts::default();
                facts.model = string(params, "toModel").map(Text::from);
                self.agent_told(thread, facts);
            }
            "thread/name/updated" if is_main => {
                if let Some(name) = string(params, "threadName").filter(|name| !name.is_empty()) {
                    self.emit(Event::Title(name.into()));
                }
            }
            "thread/settings/updated" if is_main => {
                if let Some(settings) = params.get("threadSettings") {
                    self.read_settings(settings);
                    self.tell_options();
                    if let Some(folder) = string(settings, "cwd").map(PathBuf::from) {
                        if folder != self.directory {
                            self.directory = folder.clone();
                            self.emit(Event::Directory(folder.into()));
                            self.ask_skills();
                        }
                    }
                }
            }
            "thread/settings/updated" => {
                let settings = params.get("threadSettings").unwrap_or(&null);
                let facts = Facts::of(settings, None, "effort");
                self.agent_told(thread, facts);
            }
            "mcpServer/startupStatus/updated" if is_main => self.server_changed(params),
            "thread/reverted" if is_main => self.reverted(),
            "thread/tokenUsage/updated" if is_main => {
                self.usage(params);
                self.request_ended_with(params);
            }
            "thread/closed" | "thread/deleted" | "thread/archived" if is_main => {
                self.fail(Reason::Ended.into());
            }
            // The items say the same, or it is about counts, hooks and what
            // other windows show.
            _ => {}
        }
    }

    /// A request to the model ended. How long it took is known only when it
    /// wrote text: a tool alone may have ended before this is told.
    fn request_ended_with(&mut self, params: &Value) {
        let count = params["tokenUsage"]["last"]["outputTokens"].as_u64();
        let asked = self.asked.replace(Instant::now());
        let asked = asked.filter(|_| std::mem::take(&mut self.writes));
        let Some(id) = self.last.take().filter(|_| self.turn.is_some()) else {
            return;
        };
        let model = self.settings.model.as_deref();
        let made = Made {
            model: model.map(|model| self.settings.model_name(model)),
            effort: self.settings.effort.as_deref().map(Text::from),
            written: count
                .filter(|count| *count > 0)
                .zip(asked.map(|asked| asked.elapsed())),
        };
        self.emit(Event::Made { id, made });
    }

    fn set_usage_plan(&mut self, account: &Value) {
        self.usage_plan = string(account, "planType")
            .filter(|plan| plan.len() <= 40)
            .map(str::to_owned);
    }

    fn read_settings(&mut self, settings: &Value) {
        let before = self.settings.model.clone();
        let provider = string(settings, "modelProvider");
        let provider_changed =
            provider.is_some_and(|provider| self.usage_provider.as_deref() != Some(provider));
        self.settings.read(settings);
        if provider_changed {
            self.usage_provider = provider.map(str::to_owned);
            self.provider_usage.clear();
        }
        if self.settings.model != before || provider_changed {
            self.ours
                .retain(|_, what| !matches!(what, Ours::ProviderUsage));
            self.usage_due = None;
            self.tell_provider_usage();
            self.ask_provider_usage();
        }
    }

    fn tell_provider_usage(&mut self) {
        let usage = self.usage_provider.as_deref().and_then(|provider| {
            self.provider_usage.snapshot(
                provider,
                self.settings.model.as_deref(),
                self.usage_plan.as_deref(),
                self.usage_stale,
            )
        });
        self.emit(Event::ProviderUsage(usage));
    }

    fn account_changed(&mut self, kind: Option<&str>, account: &Value) {
        self.ours
            .retain(|_, what| !matches!(what, Ours::ProviderUsage | Ours::AccountAgain));
        self.provider_usage.account(kind);
        self.set_usage_plan(account);
        self.usage_ready = false;
        self.usage_stale = false;
        self.usage_read_at = None;
        self.usage_due = None;
        self.tell_provider_usage();
        self.ask_provider_usage();
    }

    fn ask_provider_usage(&mut self) {
        if matches!(self.phase, Phase::Open)
            && self.usage_provider.as_deref() == Some("openai")
            && self.provider_usage.needs_address()
            && !self.ours.values().any(|what| matches!(what, Ours::Address))
        {
            self.ask(
                "config/read",
                json!({ "cwd": self.directory, "excludeOrigins": true }),
                Ours::Address,
            );
        }
        if !matches!(self.phase, Phase::Open)
            || !self
                .usage_provider
                .as_deref()
                .is_some_and(|provider| provider != "openai" || self.provider_usage.has_limits())
            || self
                .ours
                .values()
                .any(|what| matches!(what, Ours::ProviderUsage))
        {
            return;
        }
        let now = Instant::now();
        self.usage_due = Some(
            self.usage_read_at
                .map_or(now, |asked| (asked + Duration::from_secs(30)).max(now)),
        );
    }

    fn look_at_provider_usage(&mut self) {
        let now = Instant::now();
        if self.usage_due.is_some_and(|due| due <= now) {
            self.usage_due = None;
            self.usage_read_at = Some(now);
            self.ask(
                "account/rateLimits/read",
                json!({ "threadId": self.thread, "excludeResetCreditDetails": true }),
                Ours::ProviderUsage,
            );
        }
    }

    /// What belongs to no conversation. On the shared server it may be about
    /// another one.
    fn general(&mut self, method: &str, params: &Value) {
        match method {
            "account/updated" => {
                let mode = string(params, "authMode");
                self.account_changed(mode, params);
                // The other modes sign in to one of the known accounts.
                if mode.is_some() && !self.provider_usage.has_account() {
                    self.ask("account/read", json!({}), Ours::AccountAgain);
                }
            }
            "account/rateLimits/updated"
                if self.usage_ready
                    && self.usage_provider.as_deref() == Some("openai")
                    && self.provider_usage.has_limits()
                    && params["rateLimits"].is_object() =>
            {
                let asked = self.ours.len();
                self.ours
                    .retain(|_, what| !matches!(what, Ours::ProviderUsage));
                self.provider_usage.update(&params["rateLimits"]);
                self.usage_stale = false;
                self.tell_provider_usage();
                // The update has only a part of what the dropped answer had.
                if self.ours.len() < asked {
                    self.ask_provider_usage();
                }
            }
            "skills/changed" => self.ask_skills(),
            "mcpServer/startupStatus/updated" => self.server_changed(params),
            "configWarning" | "deprecationNotice" | "warning" if self.link.own().is_some() => {
                let words: Vec<_> = ["summary", "message", "details"]
                    .iter()
                    .filter_map(|key| string(params, key))
                    .collect();
                self.notice_once(NoticeKind::Warning, &words.join("\n"));
            }
            _ => {}
        }
    }

    fn notice_once(&mut self, kind: NoticeKind, text: &str) {
        if is_about_our_hooks(text) {
            return;
        }
        if !text.is_empty() && self.notices.insert(text.to_owned()) {
            let id = format!("notice-{}", self.number());
            self.put(Item::new(id, notice(kind, text), ItemState::Done));
        }
    }

    pub(super) fn turn_started(&mut self, thread: &str, turn: &str) {
        if thread != self.thread {
            return self.agent_begins(thread, turn);
        }
        if self.turn.as_deref() == Some(turn) {
            return;
        }
        self.turn = Some(turn.to_owned());
        self.asked = Some(Instant::now());
        self.writes = false;
        self.last = None;
        self.name();
        // The conversation went on without an answer to these.
        self.end_optional();
        self.work();
        if self.stopping {
            self.interrupt();
        }
    }

    pub(super) fn is_named(&self) -> bool {
        self.is_named
    }

    /// Reports the identifier once the conversation can be opened with it.
    pub(super) fn name(&mut self) {
        if !self.is_named {
            self.is_named = true;
            self.emit(Event::Identity(self.thread.as_str().into()));
        }
    }

    pub(super) fn work(&mut self) {
        if !self.working {
            self.working = true;
            self.emit(Event::Activity(Activity::Working));
        }
    }

    fn turn_completed(&mut self, thread: &str, turn: &Value) {
        let status = string(turn, "status").unwrap_or_default();
        let error = turn.get("error").filter(|error| !error.is_null());
        let is_main = thread == self.thread;
        if let (Some(error), Some(place)) = (error, self.place(thread)) {
            if !is_main || !self.told {
                let id = format!("error-{}", string(turn, "id").unwrap_or_default());
                self.put(place.item(&id, failure(error), ItemState::Done));
            }
        }
        self.commands_go_on(thread, status == "completed");
        self.items.retain(|_, running| running.thread != thread);
        let ended: Vec<_> = self
            .requests
            .iter()
            .filter(|(_, asked)| asked.thread == thread && !asked.optional)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ended {
            self.request_ended(&id);
        }
        if !is_main {
            return self.agent_ends(thread, status);
        }
        let outcome = match status {
            "completed" => Outcome::Completed,
            "interrupted" => Outcome::Stopped,
            _ => Outcome::Failed,
        };
        self.turn = None;
        self.working = false;
        self.stopping = false;
        self.told = false;
        let plan = self.plan.take();
        if let (Some((item, text)), Outcome::Completed, Some("plan")) =
            (plan, outcome, self.settings.mode.as_deref())
        {
            let skips = self.skips_approvals();
            let asked = requests::plan(thread, &item, text, skips);
            self.show_request(format!("plan-{item}").into(), asked);
        }
        self.emit(Event::Activity(Activity::Idle(outcome)));
        self.ask_provider_usage();
    }

    fn skips_approvals(&self) -> bool {
        self.settings
            .options()
            .iter()
            .filter(|option| option.kind == OptionKind::Permission)
            .filter_map(AgentOption::current_value)
            .any(|value| value.skips_approvals)
    }

    fn turn_error(&mut self, thread: &str, params: &Value) {
        let Some(place) = self.place(thread) else {
            return;
        };
        let null = Value::Null;
        let error = params.get("error").unwrap_or(&null);
        let turn = string(params, "turnId").unwrap_or_default();
        if flag(params, "willRetry") {
            // One line per answer, which changes in its place.
            let kind = notice(NoticeKind::Warning, error_text(error));
            self.put(place.item(&format!("retry-{turn}"), kind, ItemState::Done));
        } else {
            self.told |= thread == self.thread;
            let id = format!("error-{turn}");
            self.put(place.item(&id, failure(error), ItemState::Done));
        }
    }

    /// More text, thinking, plan or output.
    fn piece(&mut self, thread: &str, params: &Value, key: &str) {
        let (Some(place), Some(raw)) = (self.place(thread), string(params, "itemId")) else {
            return;
        };
        let text = string(params, key).unwrap_or_default();
        if !text.is_empty() {
            self.emit(Event::Append {
                id: place.id(raw),
                text: text.into(),
            });
        }
    }

    fn patched(&mut self, thread: &str, params: &Value) {
        let (Some(place), Some(raw)) = (self.place(thread), string(params, "itemId")) else {
            return;
        };
        let Some(running) = self.items.get_mut(&place.id(raw)) else {
            return;
        };
        if let ItemKind::Tool(tool) = &mut running.item.kind {
            let changes = changes(params);
            let paths = changes.iter().map(|change| change.path.clone()).collect();
            tool.what = crate::ToolUse::Edit(paths);
            tool.changes = changes;
        }
        let item = running.item.clone();
        self.put(item);
    }

    /// An item that began or ended.
    fn item(&mut self, thread: &str, value: &Value, is_over: bool) {
        let Some(place) = self.place(thread) else {
            return;
        };
        let raw = string(value, "id").unwrap_or_default();
        let is_main = thread == self.thread;
        let kind = string(value, "type").unwrap_or_default();
        match kind {
            "subAgentActivity" | "collabAgentToolCall" => self.note_agents(thread, value),
            "userMessage" => {
                if !self.is_shown(thread, value) {
                    if let Some(item) = content::item(value, &place) {
                        self.put(item);
                    }
                }
                return;
            }
            _ => {}
        }
        let Some(mut item) = content::item(value, &place) else {
            return;
        };
        match &mut item.kind {
            ItemKind::Question(_) => {
                // It arrives complete, and its end is the user's answer.
                if !self.questions.contains_key(&item.id) {
                    item.state = ItemState::Running;
                    let id = item.id.clone();
                    self.questions.insert(id.clone(), item.clone());
                    self.put(item);
                    let asked = requests::message(thread, raw, value);
                    self.show_request(question_id(&id), asked);
                }
                return;
            }
            ItemKind::Answer(answer) if is_over && !is_main => {
                if string(value, "phase") != Some("commentary") {
                    if let Some(agent) = self.agents.get_mut(thread) {
                        agent.last = Some(answer.text.clone());
                    }
                }
            }
            ItemKind::Plan(plan) if is_over && is_main => {
                self.plan = Some((raw.to_owned(), plan.text.clone()));
            }
            ItemKind::Tool(tool) => {
                if let Some(id) = &tool.task {
                    // The task of a subagent that goes on has a new name.
                    if let Some(agent) = self.agents.get(id.as_str()) {
                        tool.task = Some(agent.task.id.clone());
                    }
                }
                if kind == "commandExecution" {
                    if let Some(process) = self.link.own() {
                        process.remember();
                    }
                    if is_over && self.command_ends(&item) {
                        return;
                    }
                }
            }
            _ => {}
        }
        if is_over {
            self.items.remove(&item.id);
        } else {
            item.state = ItemState::Running;
            let running = Running {
                thread: thread.to_owned(),
                item: item.clone(),
                process: (kind == "commandExecution")
                    .then(|| string(value, "processId").unwrap_or_default().to_owned()),
                started: Some(SystemTime::now()),
            };
            self.items.insert(item.id.clone(), running);
        }
        self.put(item);
    }

    /// Whether a message of the user was reported from here already, or is
    /// the answer to a question, which shows there.
    fn is_shown(&mut self, thread: &str, value: &Value) -> bool {
        let Some(id) = string(value, "clientId") else {
            return false;
        };
        if self.shown.contains(id) {
            return true;
        }
        if self.prompts.contains_key(id) {
            // Codex took it before it said so.
            self.accepted(id);
            return true;
        }
        let Some(raw) = id.strip_prefix(REPLY) else {
            return false;
        };
        let text = list(value, "content")
            .iter()
            .find_map(|part| string(part, "text"))
            .unwrap_or_default();
        let Some(item) = self.place(thread).map(|place| place.id(raw)) else {
            return false;
        };
        let Some(ItemKind::Question(record)) = self.questions.get(&item).map(|item| &item.kind)
        else {
            return false;
        };
        let replies = replies(&record.questions, text);
        self.question_ends(&item, replies);
        self.request_ended(&question_id(&item));
        true
    }
}

/// The request of a question in a message, by its item. The conversations of
/// subagents number theirs alike.
pub(super) fn question_id(item: &ItemId) -> RequestId {
    format!("question-{}", item.as_str()).into()
}

fn with_text(params: &Value, text: &str) -> Value {
    json!({ "itemId": params.get("itemId"), "delta": text })
}

/// Requests.
impl Session {
    fn asked(&mut self, id: &Value, method: &str, params: &Value, thread: Option<&str>) {
        let Some(thread) = thread.filter(|thread| self.owns(thread)) else {
            // It concerns the program or another conversation. The process of
            // this one has nobody else to ask.
            if self.link.own().is_some() {
                self.refuse(id, "Made does not support this request.");
            }
            return;
        };
        let place = self.place(thread);
        let changes = |raw: &str| {
            let running = place
                .as_ref()
                .and_then(|place| self.items.get(&place.id(raw)));
            match running.map(|running| &running.item.kind) {
                Some(ItemKind::Tool(tool)) => tool.changes.clone(),
                _ => Vec::new(),
            }
        };
        let arguments: Vec<_> = self
            .items
            .values()
            .filter(|running| running.thread == thread)
            .filter_map(|running| match &running.item.kind {
                ItemKind::Tool(tool) => server_call(tool),
                _ => None,
            })
            .collect();
        let calls: Vec<_> = arguments
            .iter()
            .map(|(server, tool, arguments)| Call {
                server,
                tool,
                arguments,
            })
            .collect();
        let read = requests::read(method, params, thread, changes, &calls);
        self.request(id, read);
    }

    fn refuse(&mut self, id: &Value, why: &str) {
        self.link.write(&json!({
            "id": id,
            "error": { "code": -32601, "message": why },
        }));
    }

    fn request(&mut self, id: &Value, (asked, kind): (Asked, RequestKind)) {
        let request = request_id(id);
        if self.requests.contains_key(&request) {
            return;
        }
        if let (Some(questions), Some(raw)) = (asked.questions(), &asked.item) {
            if let Some(place) = self.place(&asked.thread) {
                let record = crate::QuestionRecord {
                    questions: questions.to_vec(),
                    ..crate::QuestionRecord::default()
                };
                let item = place.item(raw, ItemKind::Question(record), ItemState::Running);
                self.questions.insert(item.id.clone(), item.clone());
                self.put(item);
            }
        }
        self.show_request(request, (asked, kind));
    }

    pub(super) fn show_request(&mut self, id: RequestId, (mut asked, kind): (Asked, RequestKind)) {
        let mut request = Request::new(id.clone(), kind);
        request.optional = asked.optional;
        if let Some(place) = self.place(&asked.thread) {
            request.task = place.task.clone();
            let item = asked.item.as_ref().map(|raw| place.id(raw));
            // A plan has ended and still is what the request is about.
            request.item = item.filter(|item| {
                self.items.contains_key(item)
                    || self.questions.contains_key(item)
                    || matches!(request.kind, RequestKind::Plan(_))
            });
        }
        asked.offer(&request);
        self.requests.insert(id, asked);
        self.emit(Event::Request(request));
    }

    pub(super) fn request_ended(&mut self, id: &RequestId) {
        let Some(asked) = self.requests.remove(id) else {
            return;
        };
        // Questions that nobody answered.
        if let (Some(_), Some(raw), Some(place)) =
            (asked.questions(), &asked.item, self.place(&asked.thread))
        {
            self.question_ends(&place.id(raw), Vec::new());
        }
        self.emit(Event::RequestEnded(id.clone()));
    }

    /// Ends the item of a question; without replies the user left it open.
    pub(super) fn question_ends(&mut self, id: &ItemId, mut replies: Vec<Reply>) {
        let Some(mut item) = self.questions.remove(id) else {
            return;
        };
        if let ItemKind::Question(record) = &mut item.kind {
            for question in &record.questions {
                if question.written == crate::Written::Secret {
                    for reply in &mut replies {
                        if reply.question == question.id {
                            reply.written = None;
                        }
                    }
                }
            }
            record.skipped = replies.is_empty();
            record.replies = replies;
        }
        item.state = ItemState::Done;
        self.put(item);
    }

    /// Ends the requests of the main conversation that nobody waits for.
    pub(super) fn end_optional(&mut self) {
        let ended: Vec<_> = self
            .requests
            .iter()
            .filter(|(id, asked)| {
                let is_answered = self.prompts.values().any(|sent| match &sent.purpose {
                    Purpose::Reply(request, _) | Purpose::Plan(request) => request == *id,
                    Purpose::Prompt(_) => false,
                });
                asked.optional && asked.thread == self.thread && !is_answered
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in ended {
            self.request_ended(&id);
        }
    }
}

/// Codex's requests have numbers or words, which are not the same.
pub(super) fn request_id(id: &Value) -> RequestId {
    id.to_string().into()
}

/// The server, tool and arguments of a server's tool, from its item.
fn server_call(tool: &Tool) -> Option<(String, String, Value)> {
    let crate::ToolUse::Other(name) = &tool.what else {
        return None;
    };
    let (server, called) = name.split_once(": ")?;
    let arguments = tool.input.as_ref().map(|text| {
        serde_json::from_str(text.as_str()).unwrap_or_else(|_| Value::from(text.as_str()))
    });
    Some((
        server.to_owned(),
        called.to_owned(),
        arguments.unwrap_or_else(|| json!({})),
    ))
}

/// Codex gives the hooks of Made's own package less time than they ask for.
/// They work all the same, and the user can do nothing about it.
fn is_about_our_hooks(warning: &str) -> bool {
    warning.starts_with("clamping ")
        && warning.contains(" hook timeout ")
        && warning.contains("made-codex")
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::sync::Arc;

    use super::*;

    #[test]
    fn an_update_that_drops_a_full_read_asks_for_it_again() {
        let (events, _told) = channel();
        let (frames, _written) = channel();
        let start = Start {
            conversation: None,
            folder: PathBuf::new(),
            options: Vec::new(),
        };
        let outlet = Outlet::new(events, Arc::new(|_| {}));
        let mut session = Session::new(start, outlet, Link::Shared(Some(frames)));
        session.phase = Phase::Open;
        session.usage_provider = Some("openai".to_owned());
        session.provider_usage.account(Some("chatgpt"));
        session.usage_ready = true;
        let update = json!({ "rateLimits": { "primary": { "usedPercent": 50 } } });

        session.general("account/rateLimits/updated", &update);
        assert_eq!(session.usage_due, None, "nothing was dropped");

        session.ask_provider_usage();
        session.look_at_provider_usage();
        let is_asked = |session: &Session| {
            let mut asked = session.ours.values();
            asked.any(|what| matches!(what, Ours::ProviderUsage))
        };
        assert!(is_asked(&session) && session.usage_due.is_none());
        session.general("account/rateLimits/updated", &update);
        assert!(!is_asked(&session));
        assert!(session.usage_due > session.usage_read_at, "not at once");
    }
}
