//! The thread that owns a conversation: finding the service, reading the
//! state, and doing so again after the connection was lost.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::actions::Sent;
use super::content::{self, str_of};
use super::events::{LiveCall, LiveText, Waiting};
use super::http::{escape, Client, HttpError, Sockets};
use super::rewind::{own, Rewinding};
use super::service::Finder;
use super::settings::{InUse, Offer};
use super::{stream, usage, Instruction, Pending};
use crate::look::{Finds, Found};
use crate::process::start;
use crate::watch::Watch;
use crate::{
    Action, Activity, AnswerText, Capabilities, ChatError, ContextUse, Event, FilePath,
    ImageLimits, Item, ItemId, ItemKind, ItemState, Open, Opened, OptionKind, Outcome, Outlet,
    PromptId, Reason, RequestId, ServerId, Servers, Task, TaskId, TaskKind, TaskState, Text,
    Thinking, UserMessage, ValueId,
};

/// What is kept of a model.
const MODEL_PARTS: [&str; 11] = [
    "id",
    "modelID",
    "providerID",
    "canonical",
    "family",
    "name",
    "enabled",
    "status",
    "variants",
    "limit",
    "cost",
];

/// Messages of a page. A page that is too large is asked for again with fewer.
const PAGE: [usize; 3] = [50, 10, 1];
/// Pages that are looked through for files and images.
const LOOK_BACK: usize = 400;
/// Pages that are read to find where a lost connection left off. After more,
/// the conversation is loaded anew.
const GAP: usize = 4;
/// Pages that are read to find where a conversation was taken back to.
const REVERTED: usize = 40;

/// How long an agent that reports no model gets to load its settings.
const SETTLE: Duration = Duration::from_secs(8);
/// How long a model or mode that is to be kept gets to appear.
const SETTLE_CHOICE: Duration = Duration::from_secs(2);
const SETTLE_LOOK: Duration = Duration::from_millis(250);

const FIRST_PAUSE: Duration = Duration::from_millis(250);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
const ATTEMPTS: u32 = 12;
/// A lost service that does not come back by then is started, as the
/// interface does.
const RESPAWN: Duration = Duration::from_secs(5);
/// A connection that lasted this long is a good one.
const LASTED: Duration = Duration::from_secs(10);

const MIB: usize = 1024 * 1024;
const IMAGES: ImageLimits = ImageLimits {
    // It makes images smaller for the model itself.
    bytes: 20 * MIB,
    per_prompt: 20,
    media_types: &["image/png", "image/jpeg", "image/gif", "image/webp"],
};

pub(super) enum Input {
    Action(Action),
    /// With the number of the stream it came from.
    Event(u64, Value),
    Lost(u64),
    /// A command was run, or could not be.
    CommandRan(PromptId, Result<Value, HttpError>),
    /// The MCP servers; `None` when the service told none.
    Servers(Option<Servers>),
    ProviderUsage(u64, Option<crate::ProviderUsage>),
    /// A server was turned on or off, or could not be.
    ServerChanged(ServerId, Result<(), HttpError>),
    Close,
}

/// Why the thread cannot go on as it is.
pub(super) enum Halt {
    /// Connect again and read the state afresh.
    Lost,
    End(ChatError),
    /// The owner is gone or has closed the connection.
    Closed,
}

impl From<ChatError> for Halt {
    fn from(error: ChatError) -> Self {
        Self::End(error)
    }
}

/// What a failed reading of the state means.
impl From<HttpError> for Halt {
    fn from(error: HttpError) -> Self {
        match error {
            HttpError::Lost => Self::Lost,
            HttpError::TooLarge => Self::End(Reason::Protocol.into()),
            // Another service has another password, and one that ends or
            // starts is busy.
            HttpError::Status {
                status: 401 | 500..,
                ..
            } => Self::Lost,
            HttpError::Status { message, .. } => {
                Self::End(ChatError::with_detail(Reason::Protocol, message))
            }
        }
    }
}

pub(super) type Step<T = ()> = Result<T, Halt>;

/// One session of the service: the conversation or a subagent.
#[derive(Default)]
pub(super) struct Talk {
    /// `None` for the conversation itself.
    pub(super) task: Option<TaskId>,
    /// Its items are reported. Those of a subagent only while the user looks.
    pub(super) shown: bool,
    pub(super) running: bool,
    /// The agent and the model of a subagent, as the service last told them.
    pub(super) agent: Option<String>,
    pub(super) model: Value,
    /// The service was asked for them.
    pub(super) asked: bool,
    /// Messages whose items were reported.
    pub(super) seen: HashSet<String>,
    /// The newest message that an error can belong to.
    pub(super) last: String,
    /// Where the older messages begin; `None` when there are none.
    pub(super) older: Option<String>,
    /// The message of a compaction that is running.
    pub(super) compaction: Option<String>,
}

pub(super) struct Known {
    pub(super) task: Task,
    /// Bytes of a command's output that were read.
    pub(super) read: u64,
}

pub(super) struct Page {
    /// Oldest first.
    pub(super) messages: Vec<Value>,
    pub(super) older: Option<String>,
}

pub(super) struct Worker {
    outlet: Outlet,
    pub(super) sockets: Sockets,
    pub(super) pending: Pending,
    pub(super) sender: Sender<Input>,
    inputs: Receiver<Input>,
    finder: Finder,
    pub(super) client: Option<Client>,
    generation: u64,
    pub(super) opened: bool,
    /// The conversation's history was reported.
    pub(super) loaded: bool,
    /// The owner no longer takes events.
    gone: bool,

    pub(super) session: Option<String>,
    pub(super) folder: PathBuf,
    /// The folder as the service names it in events.
    pub(super) place: String,
    title: String,
    /// The user took the conversation back to before this message.
    pub(super) revert: Option<String>,
    /// The files that were changed back with it.
    pub(super) reverted_files: Vec<FilePath>,
    /// What was taken back or restored from here, until its event comes too.
    pub(super) echoes: Vec<Option<String>>,
    pub(super) rewinding: Option<Rewinding>,
    /// The model and the tokens of the last answer.
    pub(super) usage: Option<(Value, Value)>,
    pub(super) context: Option<ContextUse>,
    options: Vec<(OptionKind, ValueId)>,
    instructions: Vec<Instruction>,
    pub(super) offer: Offer,
    pub(super) used: InUse,
    pub(super) outcome: Outcome,

    pub(super) talks: HashMap<String, Talk>,
    pub(super) texts: HashMap<ItemId, LiveText>,
    pub(super) calls: HashMap<ItemId, LiveCall>,
    /// Bytes of a running command's output that were reported, and its session.
    pub(super) outputs: HashMap<ItemId, (String, u64)>,
    pub(super) requests: HashMap<RequestId, Waiting>,
    pub(super) settled: HashSet<RequestId>,
    pub(super) tasks: HashMap<TaskId, Known>,
    pub(super) results: HashMap<TaskId, (TaskState, Text)>,
    pub(super) followed: HashSet<TaskId>,
    /// Messages on their way to the agent, by identifier.
    pub(super) inbox: HashMap<String, Value>,
    pub(super) sent: Vec<Sent>,
    /// What the user wrote, for messages that the agent has in other words.
    pub(super) typed: HashMap<String, UserMessage>,

    pub(super) settings_due: Option<Instant>,
    pub(super) texts_due: Option<Instant>,
    pub(super) output_due: Option<Instant>,
    /// Commands that ran and have no message yet.
    pub(super) commands_due: Vec<(Instant, PromptId)>,
    /// Messages of the user that came while a command had none yet, and that
    /// do not have its words.
    pub(super) strange: Vec<String>,
    pub(super) servers: Watch,
    pub(super) provider_usage: usage::Watch,
}

impl Worker {
    pub(super) fn new(
        open: Open,
        instructions: Vec<Instruction>,
        outlet: Outlet,
        sockets: Sockets,
        pending: Pending,
        sender: Sender<Input>,
        inputs: Receiver<Input>,
    ) -> Self {
        Self {
            outlet,
            sockets,
            pending,
            sender,
            inputs,
            finder: Finder::new(&open),
            client: None,
            generation: 0,
            opened: false,
            loaded: false,
            gone: false,
            session: open.conversation.map(|id| id.as_str().to_owned()),
            folder: open.folder,
            place: String::new(),
            title: String::new(),
            revert: None,
            reverted_files: Vec::new(),
            echoes: Vec::new(),
            rewinding: None,
            usage: None,
            context: None,
            options: open.options,
            instructions,
            offer: Offer::default(),
            used: InUse::default(),
            outcome: Outcome::None,
            talks: HashMap::new(),
            texts: HashMap::new(),
            calls: HashMap::new(),
            outputs: HashMap::new(),
            requests: HashMap::new(),
            settled: HashSet::new(),
            tasks: HashMap::new(),
            results: HashMap::new(),
            followed: HashSet::new(),
            inbox: HashMap::new(),
            sent: Vec::new(),
            typed: HashMap::new(),
            settings_due: None,
            texts_due: None,
            output_due: None,
            commands_due: Vec::new(),
            strange: Vec::new(),
            servers: Watch::default(),
            provider_usage: usage::Watch::default(),
        }
    }

    pub(super) fn with_usage_plugin(mut self, path: Option<PathBuf>) -> Self {
        self.finder = self.finder.with_usage_plugin(path);
        self
    }

    pub(super) fn emit(&mut self, event: Event) {
        self.gone = self.gone || self.sockets.is_closed() || !self.outlet.send(event);
    }

    pub(super) fn activity(&mut self, activity: Activity) {
        self.emit(Event::Activity(activity));
    }

    pub(super) fn run(mut self) {
        self.activity(Activity::Connecting);
        let end = self.live();
        *self.pending.lock() = None;
        if let Some(reason) = end {
            self.activity(Activity::Ended(reason));
        }
        self.sockets.close();
    }

    /// Connects and serves until the end; `None` when the owner wanted it.
    fn live(&mut self) -> Option<ChatError> {
        let mut attempt = 0;
        let mut lost: Option<Instant> = None;
        loop {
            let mut since = None;
            let start = lost.is_none_or(|lost| lost.elapsed() >= RESPAWN);
            let Err(halt) = self.connect(start).and_then(|()| {
                since = Some(Instant::now());
                self.serve()
            });
            if self.gone || self.sockets.is_closed() {
                return None;
            }
            match halt {
                Halt::Closed => return None,
                Halt::End(reason) => return Some(reason),
                Halt::Lost => {}
            }
            if since.is_some_and(|since| since.elapsed() >= LASTED) {
                attempt = 0;
            }
            if since.is_some() || lost.is_none() {
                lost = Some(Instant::now());
            }
            if since.is_some() {
                self.activity(Activity::Connecting);
            }
            if attempt == ATTEMPTS {
                return Some(Reason::Ended.into());
            }
            self.generation += 1;
            self.clear_provider_usage();
            self.sockets.interrupt();
            let pause = (FIRST_PAUSE * (1 << attempt.min(10))).min(LONGEST_PAUSE);
            attempt += 1;
            let until = Instant::now() + pause;
            while Instant::now() < until {
                if self.sockets.is_closed() {
                    return None;
                }
                std::thread::sleep(pause.min(Duration::from_millis(50)));
            }
        }
    }

    fn connect(&mut self, start: bool) -> Step {
        let service = if start {
            self.finder.find_or_start(&self.sockets)?
        } else {
            self.finder.running(&self.sockets)?.ok_or(Halt::Lost)?
        };
        stream::begin(&service.client, self.generation, self.sender.clone())?;
        self.client = Some(service.client);
        if self.opened {
            self.resume()?;
            self.load_settings(true)?;
        } else {
            self.begin(service.version)?;
            self.resume()?;
        }
        self.instruct();
        for (option, value) in std::mem::take(&mut self.options) {
            self.keep_option(option, value)?;
        }
        self.servers.ask();
        self.refresh_provider_usage();
        Ok(())
    }

    /// Gives the conversation its instructions, once per start of the service.
    /// Without them the agent only knows less.
    pub(super) fn instruct(&self) {
        let (Some(session), Ok(client)) = (&self.session, self.client()) else {
            return;
        };
        for instruction in &self.instructions {
            let path = format!(
                "/api/experimental/session/{}/instructions/entries/{}",
                escape(session),
                escape(instruction.key)
            );
            let body = json!({ "value": instruction.text });
            let _ = client.request("PUT", &path, Some(&body));
        }
    }

    fn begin(&mut self, version: String) -> Step {
        if let Some(session) = self.session.clone() {
            self.read_session(&session)?;
        }
        self.settle()?;
        if !self.offer.has_models() {
            return Err(Halt::End(Reason::SignedOut.into()));
        }
        self.opened = true;
        self.emit(Event::Opened(Opened {
            conversation: self.session.as_deref().map(Into::into),
            version: Some(version.into()),
            capabilities: Capabilities {
                images: Some(IMAGES),
                prompt_during_answer: true,
                own: own(),
            },
        }));
        if self.revert.is_some() {
            self.emit(Event::Restorable(true));
        }
        self.tell_settings(true);
        Ok(())
    }

    fn serve(&mut self) -> Step<std::convert::Infallible> {
        loop {
            if self.gone {
                return Err(Halt::Closed);
            }
            self.look_at_servers()?;
            self.look_at_provider_usage();
            let servers = self.servers.wait();
            let due = [
                self.settings_due,
                self.texts_due,
                self.output_due,
                servers,
                self.provider_usage.wait(),
            ];
            let commands = self.commands_due.iter().map(|(due, _)| *due);
            let input = match due.into_iter().flatten().chain(commands).min() {
                None => self.inputs.recv().map_err(|_| Halt::Closed)?,
                Some(due) => {
                    let left = due.saturating_duration_since(Instant::now());
                    let input = self.inputs.recv_timeout(left);
                    if due <= Instant::now() {
                        self.catch_up_due()?;
                    }
                    match input {
                        Ok(input) => input,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => return Err(Halt::Closed),
                    }
                }
            };
            match input {
                Input::Action(action) => self.act(action)?,
                Input::Event(generation, event) if generation == self.generation => {
                    self.take(&event)?;
                }
                Input::Lost(generation) if generation == self.generation => {
                    return Err(Halt::Lost);
                }
                Input::CommandRan(prompt, result) => self.command_ran(prompt, result),
                Input::Servers(servers) => self.servers_told(servers),
                Input::ProviderUsage(scope, usage) => self.provider_usage_told(scope, usage),
                Input::ServerChanged(server, answer) => self.server_answered(server, answer),
                Input::Close => return Err(Halt::Closed),
                Input::Event(..) | Input::Lost(_) => {}
            }
        }
    }

    pub(super) fn client(&self) -> Step<&Client> {
        self.client.as_ref().ok_or(Halt::Lost)
    }

    /// Reads something that may be gone by now.
    pub(super) fn read(&self, path: &str) -> Step<Option<Value>> {
        match self.client()?.get(path) {
            Ok(mut value) => Ok(Some(value["data"].take())),
            Err(HttpError::Status {
                status: 400 | 404 | 409,
                ..
            }) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn list(&self, path: &str) -> Step<Vec<Value>> {
        Ok(match self.read(path)? {
            Some(Value::Array(list)) => list,
            _ => Vec::new(),
        })
    }

    pub(super) fn session_path(session: &str, rest: &str) -> String {
        format!("/api/session/{}{rest}", escape(session))
    }

    pub(super) fn at_folder(&self, path: &str) -> String {
        let folder = escape(&self.folder.to_string_lossy());
        format!("{path}?location%5Bdirectory%5D={folder}")
    }

    // Settings.

    fn read_settings(&mut self) -> Step<Offer> {
        let first = self.client()?.get(&self.at_folder("/api/model"));
        let mut models = match first {
            Ok(models) => models,
            Err(HttpError::Status {
                status: 404,
                message,
            }) => {
                let error = ChatError::with_detail(Reason::NotStarted, message);
                return Err(Halt::End(error));
            }
            Err(error) => return Err(error.into()),
        };
        if let Some(place) = str_of(&models["location"], "directory") {
            self.place = place.to_owned();
        }
        let mut models = match models["data"].take() {
            Value::Array(models) => models,
            _ => Vec::new(),
        };
        // There are hundreds, each with more than the chat needs.
        for model in models.iter_mut().filter_map(Value::as_object_mut) {
            let route = usage::route(model, "providerID");
            model.retain(|key, _| MODEL_PARTS.contains(&key.as_str()));
            model.extend(route);
        }
        // Their settings may hold keys.
        let mut providers = self.list(&self.at_folder("/api/provider"))?;
        for provider in providers.iter_mut().filter_map(Value::as_object_mut) {
            let route = usage::route(provider, "id");
            provider.retain(|key, _| ["id", "name", "canonical"].contains(&key.as_str()));
            provider.extend(route);
        }
        Ok(Offer {
            models,
            providers,
            agents: self.list(&self.at_folder("/api/agent"))?,
            commands: super::settings::trim_commands(self.list(&self.at_folder("/api/command"))?),
            skills: super::settings::trim_skills(self.list(&self.at_folder("/api/skill"))?),
            model: self
                .read(&self.at_folder("/api/model/default"))?
                .unwrap_or_default(),
        })
    }

    /// Reads the settings until they are there. The service answers before it
    /// has loaded those of a folder that it was not used in.
    fn settle(&mut self) -> Step {
        let began = Instant::now();
        loop {
            self.offer = self.read_settings()?;
            let models = self.offer.has_models();
            let kept = self.options.iter().all(|(kind, value)| {
                self.offer
                    .change(&self.used, *kind, value.as_str())
                    .is_some()
            });
            let limit = if models { SETTLE_CHOICE } else { SETTLE };
            if models && kept || began.elapsed() >= limit {
                return Ok(());
            }
            if self.sockets.is_closed() {
                return Err(Halt::Closed);
            }
            std::thread::sleep(SETTLE_LOOK);
        }
    }

    pub(super) fn load_settings(&mut self, always: bool) -> Step {
        let offer = self.read_settings()?;
        // One that is loading again says nothing yet.
        if offer.has_models() && (always || offer != self.offer) {
            let commands = offer.commands() != self.offer.commands();
            self.offer = offer;
            self.tell_settings(commands);
            // The names of models may be others now.
            let tasks: Vec<_> = self.tasks.values().map(|one| one.task.clone()).collect();
            for task in tasks {
                self.tell_task(&self.owner(&task.id), task);
            }
        }
        Ok(())
    }

    pub(super) fn tell_settings(&mut self, commands: bool) {
        self.emit(Event::Options(self.offer.options(&self.used)));
        self.tell_context();
        self.refresh_provider_usage();
        if commands {
            self.emit(Event::Commands(self.offer.commands()));
        }
    }

    // The state of the conversation.

    /// Reads what the conversation is and uses.
    pub(super) fn read_session(&mut self, session: &str) -> Step {
        let info = self
            .read(&Self::session_path(session, ""))?
            .ok_or(Halt::End(Reason::NotFound.into()))?;
        self.set_revert(&info["revert"]);
        self.used = InUse {
            agent: str_of(&info, "agent").map(str::to_owned),
            model: info["model"].clone(),
        };
        if let Some(folder) = str_of(&info["location"], "directory") {
            self.folder = folder.into();
        }
        self.tell_cost(&info["cost"]);
        if self.opened {
            self.tell_title(str_of(&info, "title").unwrap_or_default());
            self.emit(Event::Directory(self.folder.clone().into()));
        }
        self.outcome = match str_of(&info, "outcome") {
            Some("succeeded") => Outcome::Completed,
            Some("failed") => Outcome::Failed,
            Some("interrupted") => Outcome::Stopped,
            _ => Outcome::None,
        };
        Ok(())
    }

    pub(super) fn tell_title(&mut self, title: &str) {
        if !title.is_empty() && title != self.title {
            self.title = title.to_owned();
            self.emit(Event::Title(title.into()));
        }
    }

    /// Reads the state of a conversation that exists, the first time or after
    /// the connection was lost, and reports what is new.
    fn resume(&mut self) -> Step {
        let Some(session) = self.session.clone() else {
            // Nothing was said yet.
            self.activity(Activity::Idle(Outcome::None));
            return Ok(());
        };
        let first = !self.loaded;
        if first {
            self.activity(Activity::Loading);
        }
        let earlier = self.outcome;
        let revert = self.revert.clone();
        self.echoes.clear();
        self.read_session(&session)?;
        let active = self.active()?;
        let worked = self.talks.get(&session).is_some_and(|talk| talk.running);
        let talk = self.talks.entry(session.clone()).or_default();
        talk.shown = true;
        for (id, talk) in &mut self.talks {
            talk.running = active.contains(id);
        }
        // Texts whose pieces were missed; the messages say how far they are.
        self.texts.clear();
        self.calls.clear();
        self.inbox.clear();
        for waiting in self.list(&Self::session_path(&session, "/inbox"))? {
            if let Some(id) = str_of(&waiting, "id") {
                self.inbox.insert(id.to_owned(), waiting);
            }
        }

        let answered = if first || self.rewinding.is_some() || revert != self.revert {
            let waited = self.sent.len();
            self.load(&session)?;
            self.loaded = true;
            self.sent.len() < waited
        } else {
            self.close_gap(&session)?
        };
        self.find_tasks(&session, &active)?;
        self.compare_requests(None)?;
        self.drop_lost();
        self.resend()?;

        if self.is_running(&session) {
            self.activity(Activity::Working);
        } else {
            let outcome = match (first, worked || answered) {
                (true, _) => Outcome::None,
                (false, true) => self.outcome,
                (false, false) => earlier,
            };
            self.outcome = outcome;
            self.activity(Activity::Idle(outcome));
        }
        self.settle_rewinding();
        Ok(())
    }

    pub(super) fn active(&self) -> Step<HashSet<String>> {
        let active = self.read("/api/session/active")?.unwrap_or_default();
        let sessions = active.as_object().into_iter().flatten();
        Ok(sessions.map(|(id, _)| id.clone()).collect())
    }

    pub(super) fn is_running(&self, session: &str) -> bool {
        self.talks.get(session).is_some_and(|talk| talk.running)
    }

    /// One page, oldest message first.
    pub(super) fn page(&self, session: &str, cursor: Option<&str>) -> Step<Page> {
        page_of(self.client()?, session, cursor)
    }

    /// Looks for files and images before the loaded messages, on a thread of
    /// its own: there may be many.
    pub(super) fn look_back(&mut self) {
        let session = self.session.clone().unwrap_or_default();
        let cursor = self.talks.get(&session).and_then(|talk| talk.older.clone());
        let (Some(client), Some(cursor)) = (self.client.clone(), cursor) else {
            return self.emit(Finds::default().event(false));
        };
        let (folder, outlet) = (self.folder.clone(), self.outlet.clone());
        let started = start("made-chat", move || {
            let found = found_from(&client, &session, Some(cursor), None, &folder);
            outlet.send(found.event());
        });
        if started.is_err() {
            self.emit(Finds::default().event(false));
        }
    }

    /// The newest page that the user has not taken back.
    pub(super) fn newest(&self, session: &str) -> Step<Page> {
        let mut page = self.page(session, None)?;
        let revert = self.revert.as_deref();
        let Some(revert) = revert.filter(|_| self.session.as_deref() == Some(session)) else {
            return Ok(page);
        };
        for _ in 0..REVERTED {
            let at = page
                .messages
                .iter()
                .position(|message| message["id"] == revert);
            page.messages.truncate(at.unwrap_or(0));
            let Some(older) = page.older.clone().filter(|_| page.messages.is_empty()) else {
                break;
            };
            let next = self.page(session, Some(&older))?;
            if at.is_some() {
                return Ok(next);
            }
            page = next;
        }
        Ok(page)
    }

    /// Reports the newest page in place of all that was reported.
    pub(super) fn load(&mut self, session: &str) -> Step {
        let page = self.newest(session)?;
        let parent = self.talks.get(session).and_then(|talk| talk.task.clone());
        if parent.is_none() {
            self.tasks.clear();
        }
        self.outputs.retain(|_, (of, _)| of != session);
        let talk = self.talks.entry(session.to_owned()).or_default();
        talk.seen.clear();
        talk.last.clear();
        talk.older = page.older.clone();
        let more = page.older.is_some();
        let items = self.items(session, &page.messages);
        self.emit(Event::History {
            parent,
            items,
            more,
        });
        self.note_tasks(session, &page.messages);
        for message in &page.messages {
            self.accept_known(message);
        }
        if self.session.as_deref() == Some(session) {
            self.find_usage(&page.messages);
        }
        Ok(())
    }

    pub(super) fn load_older(&mut self, parent: Option<TaskId>) -> Step {
        let session = match &parent {
            Some(task) => Some(task.as_str().to_owned()),
            None => self.session.clone(),
        };
        let talk = session.as_ref().and_then(|id| self.talks.get(id));
        let cursor = talk.and_then(|talk| talk.older.clone());
        let page = match (&session, cursor) {
            (Some(session), Some(cursor)) => self.page(session, Some(&cursor))?,
            _ => Page {
                messages: Vec::new(),
                older: None,
            },
        };
        let mut items = Vec::new();
        if let Some(session) = &session {
            let last = self.talks.get(session).map(|talk| talk.last.clone());
            items = self.items(session, &page.messages);
            if let Some(talk) = self.talks.get_mut(session) {
                talk.older = page.older.clone();
                talk.last = last.unwrap_or_default();
            }
        }
        self.emit(Event::Older {
            parent,
            items,
            more: page.older.is_some(),
        });
        if let Some(session) = &session {
            self.note_tasks(session, &page.messages);
        }
        self.ask_subagents()
    }

    /// Reports what happened while the connection was lost, from the first
    /// message that may have changed. True when a message of the user was among
    /// it. Too much of it is loaded anew.
    fn close_gap(&mut self, session: &str) -> Step<bool> {
        let mut page = self.newest(session)?;
        self.find_usage(&page.messages);
        let mut messages = std::mem::take(&mut page.messages);
        for _ in 1..GAP {
            let seen = |message: &Value| {
                let seen = self.talks.get(session).map(|talk| &talk.seen);
                seen.is_some_and(|seen| str_of(message, "id").is_some_and(|id| seen.contains(id)))
            };
            // The one before it had ended.
            if messages.iter().filter(|message| seen(message)).count() > 1 {
                break;
            }
            let Some(older) = page.older.take() else {
                break;
            };
            page = self.page(session, Some(&older))?;
            page.messages.append(&mut messages);
            messages = std::mem::take(&mut page.messages);
        }
        let seen = self.talks.get(session).map(|talk| &talk.seen);
        let known = seen.and_then(|seen| {
            messages
                .iter()
                .position(|message| str_of(message, "id").is_some_and(|id| seen.contains(id)))
        });
        match known {
            Some(known) => Ok(self.report(session, &messages[known..])),
            None if page.older.is_none() && seen.is_none_or(HashSet::is_empty) => {
                Ok(self.report(session, &messages))
            }
            None => {
                let waited = self.sent.len();
                self.load(session)?;
                Ok(self.sent.len() < waited)
            }
        }
    }

    /// Reports messages at the end of the list, or again where they are. True
    /// when one of them is a message that was sent from here.
    pub(super) fn report(&mut self, session: &str, messages: &[Value]) -> bool {
        let mut answered = false;
        for message in messages {
            let message = std::slice::from_ref(message);
            for item in self.items(session, message) {
                self.show(session, item);
            }
            self.note_tasks(session, message);
            answered |= self.accept_known(&message[0]);
        }
        answered
    }

    pub(super) fn show(&mut self, session: &str, item: Item) {
        let Some(talk) = self.talks.get(session).filter(|talk| talk.shown) else {
            return;
        };
        let item = match &talk.task {
            Some(task) => item.of(task.clone()),
            None => item,
        };
        self.emit(Event::Item(item));
    }

    /// The items of messages, in order. What is unfinished is followed from
    /// here on, or has ended when nothing runs.
    fn items(&mut self, session: &str, messages: &[Value]) -> Vec<Item> {
        let running = self.is_running(session);
        let mut all = Vec::new();
        for message in messages {
            let Some(id) = str_of(message, "id") else {
                continue;
            };
            let talk = self.talks.entry(session.to_owned()).or_default();
            talk.seen.insert(id.to_owned());
            let kind = str_of(message, "type").unwrap_or_default();
            if kind == "compaction" {
                match str_of(message, "status") {
                    Some("running") => talk.compaction = Some(id.to_owned()),
                    Some("failed" | "completed") if talk.compaction.as_deref() == Some(id) => {
                        talk.compaction = None;
                    }
                    _ => {}
                }
            }
            if kind == "idle" {
                // An answer that failed before it had a message.
                let failure = content::failure(&talk.last, &message["error"]);
                all.extend(failure.map(|item| item.at(content::ended(message))));
                continue;
            }
            if ["user", "assistant", "skill"].contains(&kind) {
                talk.last = id.to_owned();
            }
            let task = talk.task.clone();
            let mut items = content::items(message, &self.folder);
            if kind == "assistant" && task.is_none() && !message["time"]["completed"].is_null() {
                let made = content::made(message, self.offer.told(&message["model"]));
                if let Some(item) = items.last_mut() {
                    item.made = Some(made);
                }
            }
            if let (Some(typed), Some(item)) = (self.typed.get(id), items.first_mut()) {
                item.kind = ItemKind::User(typed.clone());
            }
            for item in &mut items {
                if let Some(task) = &task {
                    item.parent = Some(task.clone());
                }
                if item.state != ItemState::Running {
                    continue;
                }
                match &mut item.kind {
                    _ if !running => {
                        item.state = match item.kind {
                            ItemKind::Tool(_) | ItemKind::Question(_) => ItemState::Interrupted,
                            _ => ItemState::Done,
                        };
                    }
                    // Its pieces are still among the events that wait.
                    ItemKind::Answer(AnswerText { text, .. })
                    | ItemKind::Thinking(Thinking { text })
                        if self.texts.get(&item.id).is_some_and(|text| text.whole) =>
                    {
                        *text = Text::default();
                    }
                    ItemKind::Answer(_) | ItemKind::Thinking(_) => {
                        let live = LiveText {
                            session: session.to_owned(),
                            message: id.to_owned(),
                            whole: false,
                        };
                        self.texts.entry(item.id.clone()).or_insert(live);
                    }
                    ItemKind::Tool(_) | ItemKind::Question(_) => {
                        let parts = message["content"].as_array().into_iter().flatten();
                        let part = parts.into_iter().find(|part| {
                            str_of(part, "id")
                                .is_some_and(|call| content::call_id(id, call) == item.id)
                        });
                        if let Some(part) = part {
                            self.follow_call(session, item.id.clone(), part.clone());
                        }
                    }
                    _ => {}
                }
            }
            all.extend(items);
        }
        all
    }

    // Tasks.

    /// Reports the tasks that messages tell of, and how they ended.
    fn note_tasks(&mut self, session: &str, messages: &[Value]) {
        for message in messages {
            if let Some(result) = content::background_result(message) {
                self.end_task(&result.task, state_of(&result.state), Some(result.text));
            }
            let parts = message["content"].as_array().into_iter().flatten();
            for part in parts.filter(|part| part["type"] == "tool") {
                self.note_task(session, part);
            }
        }
    }

    /// Reports the task that a tool call started, if it did.
    pub(super) fn note_task(&mut self, session: &str, part: &Value) {
        let Some((id, kind)) = content::task_of(part) else {
            return;
        };
        let input = &part["state"]["input"];
        let metadata = &part["state"]["metadata"];
        let mut task = Task::new(
            id.clone(),
            kind,
            str_of(input, "description").unwrap_or_default(),
        );
        if let (true, TaskKind::Command(command)) = (task.description.is_empty(), &task.kind) {
            task.description = command.clone();
        }
        task.prompt = str_of(input, "prompt").map(Text::from);
        // A subagent always works in the background, unless a service that
        // could wait for one says so.
        task.background =
            part["state"]["status"] != "completed" || metadata["status"] != "completed";
        if task.kind == TaskKind::Subagent {
            let talk = self.talks.entry(id.as_str().to_owned()).or_default();
            if talk.agent.is_none() {
                talk.agent = str_of(input, "agent").map(str::to_owned);
            }
        }
        let background = metadata["status"] == "running";
        task.state = match str_of(&part["state"], "status") {
            Some("completed") if !background => TaskState::Done,
            Some("error") if metadata["interrupted"] == true => TaskState::Stopped,
            Some("error") => match str_of(&part["state"]["error"], "type") {
                Some("aborted") => TaskState::Stopped,
                _ => TaskState::Failed,
            },
            _ => TaskState::Running,
        };
        if task.state == TaskState::Done {
            let texts = part["state"]["content"].as_array().into_iter().flatten();
            let texts: Vec<&str> = texts.filter_map(|part| str_of(part, "text")).collect();
            task.result = Some(texts.join("\n").into()).filter(|text: &Text| !text.is_empty());
        }
        self.tell_task(session, task);
    }

    /// Reports a task of a session unless it says nothing new.
    pub(super) fn tell_task(&mut self, session: &str, mut task: Task) {
        task.parent = self.talks.get(session).and_then(|talk| talk.task.clone());
        if task.kind == TaskKind::Subagent {
            let talk = self.talks.entry(task.id.as_str().to_owned()).or_default();
            talk.task = Some(task.id.clone());
            task.name = talk.agent.as_deref().map(Text::from);
            (task.model, task.effort) = self.offer.told(&talk.model);
        }
        let known = self.tasks.get(&task.id);
        if let Some((state, text)) = self.results.get(&task.id) {
            task.state = *state;
            if known.is_none_or(|known| known.read == 0) {
                put_result(&mut task, text);
            }
        }
        if let Some(Known { task: known, .. }) = known {
            // Known ends stay: a call that began it in the background ended.
            if known.state.is_settled() && !task.state.is_settled() {
                task.state = known.state;
            }
            if task.description.is_empty() {
                task.description = known.description.clone();
            }
            task.prompt = task.prompt.or_else(|| known.prompt.clone());
            task.result = task.result.or_else(|| known.result.clone());
            task.started = task.started.or(known.started);
            task.ended = task.ended.or(known.ended);
        }
        task.can_stop = task.state == TaskState::Running;
        // A subagent has a session of its own, which goes on with a message.
        task.takes_messages = task.kind == TaskKind::Subagent;
        if known.is_none_or(|known| known.task != task) {
            let read = known.map_or(0, |known| known.read);
            self.emit(Event::Task(task.clone()));
            self.tasks.insert(task.id.clone(), Known { task, read });
        }
    }

    /// Takes over the agent and the model that `data` has for the session of
    /// a subagent.
    pub(super) fn learn(&mut self, session: &str, data: &Value) {
        let Some(talk) = self.talks.get_mut(session) else {
            return;
        };
        if let Some(agent) = str_of(data, "agent") {
            talk.agent = Some(agent.to_owned());
        }
        if data["model"].is_object() {
            talk.model = data["model"].clone();
        }
        let id = TaskId::from(session);
        if let Some(known) = self.tasks.get(&id) {
            let task = known.task.clone();
            self.tell_task(&self.owner(&id), task);
        }
    }

    /// Asks once for each subagent whose model no message told.
    fn ask_subagents(&mut self) -> Step {
        let unknown: Vec<String> = self
            .tasks
            .keys()
            .map(|id| id.as_str().to_owned())
            .filter(|id| {
                let talk = self.talks.get(id);
                talk.is_some_and(|talk| talk.task.is_some() && talk.model.is_null() && !talk.asked)
            })
            .collect();
        for session in unknown {
            if let Some(talk) = self.talks.get_mut(&session) {
                talk.asked = true;
            }
            if let Some(info) = self.read(&Self::session_path(&session, ""))? {
                self.learn(&session, &info);
            }
        }
        Ok(())
    }

    pub(super) fn end_task(&mut self, id: &TaskId, state: TaskState, text: Option<Text>) {
        if state == TaskState::Running {
            return;
        }
        let known = self.results.remove(id).map(|(_, text)| text);
        let text = text.or(known).unwrap_or_default();
        self.results.insert(id.clone(), (state, text));
        let session = self.owner(id);
        if let Some(known) = self.tasks.get(id) {
            let task = known.task.clone();
            self.tell_task(&session, task);
        }
    }

    /// The session that a task belongs to.
    fn owner(&self, id: &TaskId) -> String {
        let parent = self
            .tasks
            .get(id)
            .and_then(|known| known.task.parent.as_ref());
        match parent {
            Some(parent) => parent.as_str().to_owned(),
            None => self.session.clone().unwrap_or_default(),
        }
    }

    /// Compares the tasks with what the service runs, after the messages were
    /// read.
    pub(super) fn find_tasks(&mut self, session: &str, active: &HashSet<String>) -> Step {
        let path = format!(
            "/api/experimental/job?sessionID={}&descendants=true",
            escape(session)
        );
        let mut jobs = self.list(&path)?;
        let named: HashSet<String> = jobs
            .iter()
            .filter_map(|job| str_of(job, "id").map(str::to_owned))
            .collect();
        // One that ended belongs to a message, which may have been taken back.
        jobs.retain(|job| {
            let known = str_of(job, "id").is_some_and(|id| self.tasks.contains_key(&id.into()));
            known || state_of(str_of(job, "status").unwrap_or_default()) == TaskState::Running
        });
        // Those of a subagent after the subagent.
        loop {
            let before = jobs.len();
            jobs.retain(|job| !self.note_job(job));
            if jobs.is_empty() || jobs.len() == before {
                break;
            }
        }
        let calls: HashSet<TaskId> = self
            .calls
            .values()
            .filter_map(|call| content::task_of(&call.part))
            .map(|(task, _)| task)
            .collect();
        for (id, talk) in &mut self.talks {
            talk.running = active.contains(id);
        }
        let lost: Vec<Task> = self
            .tasks
            .values()
            .map(|known| &known.task)
            .filter(|task| task.state == TaskState::Running)
            .filter(|task| {
                let id = task.id.as_str();
                !calls.contains(&task.id) && !active.contains(id) && !named.contains(id)
            })
            .cloned()
            .collect();
        for mut task in lost {
            task.state = TaskState::Lost;
            let session = self.owner(&task.id);
            self.tell_task(&session, task);
        }
        for task in self.followed.clone() {
            self.show_task(&task)?;
        }
        self.ask_subagents()
    }

    /// Takes what the service says about a task; false when it belongs to a
    /// session that is not known.
    pub(super) fn note_job(&mut self, job: &Value) -> bool {
        let (Some(id), Some(session)) = (str_of(job, "id"), str_of(job, "sessionID")) else {
            return true;
        };
        if !self.talks.contains_key(session) {
            return false;
        }
        let id = TaskId::from(id);
        let mut task = match (self.tasks.get(&id), str_of(job, "kind")) {
            (Some(known), _) => known.task.clone(),
            (None, Some("subagent")) => {
                let named = str_of(job, "description").or(str_of(job, "title"));
                let mut task = Task::new(id.clone(), TaskKind::Subagent, named.unwrap_or_default());
                task.background = true;
                let talk = self.talks.entry(id.as_str().to_owned()).or_default();
                talk.agent = talk
                    .agent
                    .take()
                    .or(str_of(job, "agent").map(str::to_owned));
                task
            }
            // One that the agent waits for is a tool call and no task.
            (None, _) => return true,
        };
        let state = state_of(str_of(job, "status").unwrap_or_default());
        let time = |key: &str| {
            let at = Duration::from_millis(job["time"][key].as_u64()?);
            std::time::UNIX_EPOCH.checked_add(at)
        };
        task.started = time("started").or(task.started);
        task.ended = time("completed").or(task.ended);
        task.state = state;
        if state != TaskState::Running {
            let text = self.results.get(&id).map(|(_, text)| text.clone());
            self.results.insert(id, (state, text.unwrap_or_default()));
        }
        self.tell_task(session, task);
        true
    }
}

fn state_of(status: &str) -> TaskState {
    match status {
        "completed" => TaskState::Done,
        "cancelled" | "interrupted" | "killed" => TaskState::Stopped,
        "error" | "failed" | "timeout" => TaskState::Failed,
        _ => TaskState::Running,
    }
}

fn put_result(task: &mut Task, text: &Text) {
    if text.is_empty() {
        return;
    }
    match task.kind {
        TaskKind::Subagent => task.result = Some(text.clone()),
        TaskKind::Command(_) => {
            // The end of the output, for one whose output was not followed.
            task.output = text.as_str().into();
        }
    }
}

fn page_of(client: &Client, session: &str, cursor: Option<&str>) -> Step<Page> {
    let mut sizes = PAGE.iter();
    let mut size = sizes.next().copied().unwrap_or(1);
    loop {
        let mut path = Worker::session_path(session, &format!("/message?limit={size}"));
        match cursor {
            Some(cursor) => path.push_str(&format!("&cursor={}", escape(cursor))),
            None => path.push_str("&order=desc"),
        }
        let mut answer = match (client.get(&path), sizes.next()) {
            (Err(HttpError::TooLarge), Some(fewer)) => {
                size = *fewer;
                continue;
            }
            (answer, _) => answer?,
        };
        let mut messages = match answer["data"].take() {
            Value::Array(messages) => messages,
            _ => return Err(Halt::End(Reason::Protocol.into())),
        };
        let older = str_of(&answer["cursor"], "next")
            .filter(|_| messages.len() >= size)
            .map(str::to_owned);
        messages.reverse();
        return Ok(Page { messages, older });
    }
}

/// The files and images in the messages before `cursor`, or in all of them.
/// What comes from the message `reverted` on was taken back.
pub(super) fn found_from(
    client: &Client,
    session: &str,
    mut cursor: Option<String>,
    mut reverted: Option<&str>,
    folder: &Path,
) -> Found {
    let mut finds = Finds::default();
    for _ in 0..LOOK_BACK {
        let Ok(mut page) = page_of(client, session, cursor.as_deref()) else {
            break;
        };
        if let Some(first) = reverted {
            let at = page.messages.iter().position(|one| one["id"] == first);
            page.messages.truncate(at.unwrap_or(0));
            reverted = reverted.filter(|_| at.is_none());
        }
        let items = page.messages.iter();
        let items = items.flat_map(|message| content::items(message, folder));
        if !finds.take(items.collect()) {
            break;
        }
        cursor = page.older;
        if cursor.is_none() {
            return finds.found(true);
        }
    }
    finds.found(false)
}
