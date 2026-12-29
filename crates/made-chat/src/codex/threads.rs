//! Stored conversations, subagents, which have conversations of their own,
//! and commands that go on after an answer.

use std::time::{Duration, SystemTime};

use serde_json::{json, Value};

use super::content::{self, agent_name, error_text, failure, list, notice, replies, string, REPLY};
use super::requests;
use super::server::Server;
use super::session::{question_id, Ours, Phase, Session};
use crate::look::{Finds, Found};
use crate::{
    Event, Item, ItemKind, ItemState, NoticeKind, Task, TaskId, TaskKind, TaskState, Text, ToolUse,
};

/// How many answers one page of a stored conversation has.
const PAGE: u32 = 20;
/// How many pages are looked through for files and images.
const LOOK_BACK: u32 = 200;
const MS: fn(u64) -> Duration = Duration::from_millis;

pub(super) struct Agent {
    /// A subagent that goes on after its end is another task. Its model has
    /// the identifier here, and gets its name when it is told.
    pub task: Task,
    /// Its answer in progress.
    pub turn: Option<String>,
    pub last: Option<Text>,
    /// Its messages arrive. Otherwise it is read when it is opened.
    pub is_live: bool,
    /// Codex takes messages of the user for it, as it said when it was opened.
    pub takes_messages: bool,
}

/// A command that went on after the answer that started it.
pub(super) struct Background {
    thread: String,
    process: String,
    /// `None` when it is not among the items on screen.
    item: Option<Item>,
    task: Task,
    /// Codex confirmed that it goes on.
    is_shown: bool,
    is_stopping: bool,
}

pub(super) struct Pages {
    cursor: Option<String>,
}

pub(super) fn time(value: &Value, key: &str, unit: fn(u64) -> Duration) -> Option<SystemTime> {
    let time = value.get(key)?.as_u64()?;
    SystemTime::UNIX_EPOCH.checked_add(unit(time))
}

/// Stored conversations.
impl Session {
    pub(super) fn ask_page(&mut self, thread: &str, older: bool) {
        self.request_page(thread, older, PAGE);
    }

    /// Without a limit it is one answer with its images left out.
    fn request_page(&mut self, thread: &str, older: bool, limit: u32) {
        let mut params = json!({
            "threadId": thread,
            "limit": limit.max(1),
            "sortDirection": "desc",
            "itemsView": "full",
        });
        if limit == 0 {
            params["deferImages"] = true.into();
        }
        if older {
            let cursor = self.pages.get(thread).and_then(|page| page.cursor.clone());
            let Some(cursor) = cursor else {
                return self.show_page(thread, older, Vec::new(), None);
            };
            params["cursor"] = cursor.into();
        }
        let thread = thread.to_owned();
        self.ask(
            "thread/turns/list",
            params,
            Ours::Page {
                thread,
                older,
                limit,
            },
        );
    }

    pub(super) fn page_too_large(&mut self, thread: &str, older: bool, limit: u32) {
        if limit > 0 {
            return self.request_page(thread, older, if limit == 1 { 0 } else { limit / 4 });
        }
        let text = "The earlier messages are too large to show.";
        self.page_missing(thread, older, text);
    }

    fn page_missing(&mut self, thread: &str, older: bool, text: &str) {
        let id = format!("page-{}", self.number());
        let place = self.place(thread);
        let kind = notice(NoticeKind::Warning, text);
        let items = place.map(|place| place.item(&id, kind, ItemState::Done));
        self.show_page(thread, older, items.into_iter().collect(), None);
        if thread == self.thread && !older {
            self.read_done(Err(()));
        }
        self.after_page(thread);
    }

    pub(super) fn page(&mut self, thread: &str, older: bool, answer: Result<Value, Value>) {
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => return self.page_missing(thread, older, &error_text(&error)),
        };
        let Some(place) = self.place(thread) else {
            return;
        };
        let is_main = thread == self.thread;
        if is_main && older && self.rewind.reads {
            // It belongs to what is being replaced.
            return;
        }
        let mut items = Vec::new();
        let mut open = None;
        let mut told = Vec::new();
        if is_main && !older {
            let last = list(&answer, "data").first();
            self.was_stopped =
                last.is_some_and(|turn| string(turn, "status") == Some("interrupted"));
        }
        for turn in list(&answer, "data").iter().rev() {
            let runs = !older && string(turn, "status") == Some("inProgress");
            let turn_id = string(turn, "id").unwrap_or_default();
            let began = time(turn, "startedAt", Duration::from_secs);
            let ended = time(turn, "completedAt", Duration::from_secs);
            if runs {
                self.goes_on(thread, turn_id);
            }
            open = None;
            for value in list(turn, "items") {
                let kind = string(value, "type").unwrap_or_default();
                if matches!(kind, "subAgentActivity" | "collabAgentToolCall") {
                    told.push(value);
                }
                if kind == "userMessage" {
                    open = None;
                    if is_reply(value, &place, &mut items) {
                        continue;
                    }
                }
                let Some(mut item) = content::item(value, &place) else {
                    continue;
                };
                match &item.kind {
                    ItemKind::Answer(answer) if answer.text.is_empty() => continue,
                    ItemKind::Thinking(thinking) if thinking.text.is_empty() => continue,
                    ItemKind::Question(_) if runs => open = Some(value),
                    _ => {}
                }
                let own = |key| time(value, key, MS);
                item.at = match &item.kind {
                    ItemKind::User(_) => own("startedAtMs").or(own("completedAtMs")).or(began),
                    _ if item.state == ItemState::Running => None,
                    _ => own("completedAtMs").or(ended),
                };
                if item.state == ItemState::Running && !runs {
                    item.state = ItemState::Interrupted;
                    let process = string(value, "processId");
                    if let (Some(process), "commandExecution") = (process, kind) {
                        self.note_command(thread, &item, process, time(value, "startedAtMs", MS));
                    }
                }
                items.push(item);
            }
            if let Some(error) = turn.get("error").filter(|error| !error.is_null()) {
                let id = format!("error-{turn_id}");
                let item = place.item(&id, failure(error), ItemState::Done);
                items.push(item.at(ended));
            }
        }
        let told: Vec<Value> = told.into_iter().cloned().collect();
        // One that nothing followed can still be answered.
        let open = open.filter(|_| is_main).cloned();
        if let Some(asked) = &open {
            let id = place.id(string(asked, "id").unwrap_or_default());
            if let Some(item) = items.iter_mut().find(|item| item.id == id) {
                item.state = ItemState::Running;
                item.at = None;
                self.questions.insert(id, item.clone());
            }
        }
        let cursor = string(&answer, "nextCursor").map(str::to_owned);
        self.show_page(thread, older, items, cursor);
        self.stored_agents(thread, &told);
        if let Some(asked) = open {
            let raw = string(&asked, "id").unwrap_or_default();
            let request = requests::message(thread, raw, &asked);
            self.show_request(question_id(&place.id(raw)), request);
        }
        if is_main && !older {
            let latest = list(&answer, "data").first();
            self.read_done(Ok(latest.and_then(|turn| string(turn, "id"))));
        }
        self.after_page(thread);
    }

    fn show_page(&mut self, thread: &str, older: bool, items: Vec<Item>, cursor: Option<String>) {
        let parent = self.place(thread).and_then(|place| place.task);
        let more = cursor.is_some();
        self.pages.insert(thread.to_owned(), Pages { cursor });
        self.emit(if older {
            Event::Older {
                parent,
                items,
                more,
            }
        } else {
            Event::History {
                parent,
                items,
                more,
            }
        });
    }

    /// The first page of the main conversation ends its loading.
    fn after_page(&mut self, thread: &str) {
        if thread == self.thread && matches!(self.phase, Phase::Opening(_)) {
            self.prepare();
        }
    }

    /// An answer that was in progress before this connection.
    fn goes_on(&mut self, thread: &str, turn: &str) {
        if thread == self.thread {
            self.turn = Some(turn.to_owned());
            self.is_active = true;
        } else {
            self.agent_begins(thread, turn);
        }
    }

    /// Looks for files and images before the loaded items, page by page.
    pub(super) fn look_back(&mut self) {
        let page = self.pages.get(&self.thread);
        match page.and_then(|page| page.cursor.clone()) {
            Some(cursor) => self.ask_look_back(cursor, PAGE, Finds::default(), LOOK_BACK),
            None => self.emit(Finds::default().event(false)),
        }
    }

    pub(super) fn ask_look_back(&mut self, cursor: String, limit: u32, finds: Finds, left: u32) {
        let params = json!({
            "threadId": self.thread,
            "limit": limit.max(1),
            "sortDirection": "desc",
            "itemsView": "full",
            "cursor": cursor,
        });
        let what = Ours::LookBack {
            cursor,
            limit: limit.max(1),
            finds,
            left,
        };
        self.ask("thread/turns/list", params, what);
    }

    pub(super) fn looked_back(
        &mut self,
        mut finds: Finds,
        left: u32,
        limit: u32,
        answer: Result<Value, Value>,
    ) {
        let place = self.place(&self.thread);
        let (Ok(answer), Some(place)) = (answer, place) else {
            return self.emit(finds.event(false));
        };
        let turns = list(&answer, "data").iter().rev();
        let items = turns.flat_map(|turn| list(turn, "items"));
        let items = items.filter_map(|value| content::item(value, &place));
        let within = finds.take(items.collect());
        match string(&answer, "nextCursor") {
            Some(cursor) if within && left > 0 => {
                self.ask_look_back(cursor.to_owned(), limit, finds, left - 1);
            }
            next => self.emit(finds.event(within && next.is_none())),
        }
    }

    pub(super) fn older(&mut self, parent: Option<&TaskId>) {
        let thread = match parent {
            None => Some(self.thread.clone()),
            Some(task) => self.thread_of(task),
        };
        match thread {
            Some(thread) => self.ask_page(&thread, true),
            None => self.emit(Event::Older {
                parent: parent.cloned(),
                items: Vec::new(),
                more: false,
            }),
        }
    }
}

/// Looks through a conversation that is not open here.
pub(super) fn found(server: &mut Server, thread: &str) -> Option<Found> {
    let place = content::Place {
        task: None,
        thread: None,
    };
    let mut finds = Finds::default();
    let mut cursor = Value::Null;
    for page in 0..LOOK_BACK {
        let params = json!({
            "threadId": thread,
            "limit": PAGE,
            "sortDirection": "desc",
            "itemsView": "full",
            "cursor": cursor,
        });
        let answer = match server.ask_more("thread/turns/list", params) {
            Ok(Some(answer)) => answer,
            // It does not have the conversation.
            _ if page == 0 => return None,
            _ => break,
        };
        let turns = list(&answer, "data").iter().rev();
        let items = turns.flat_map(|turn| list(turn, "items"));
        let items = items.filter_map(|value| content::item(value, &place));
        if !finds.take(items.collect()) {
            break;
        }
        cursor = answer["nextCursor"].clone();
        if cursor.is_null() {
            return Some(finds.found(true));
        }
    }
    Some(finds.found(false))
}

/// Whether the message is the answer to a question of the same page, which
/// then has it.
fn is_reply(value: &Value, place: &content::Place, items: &mut [Item]) -> bool {
    let Some(raw) = string(value, "clientId").and_then(|id| id.strip_prefix(REPLY)) else {
        return false;
    };
    let id = place.id(raw);
    let Some(ItemKind::Question(record)) = items
        .iter_mut()
        .find(|item| item.id == id)
        .map(|item| &mut item.kind)
    else {
        return false;
    };
    let text = list(value, "content")
        .iter()
        .find_map(|part| string(part, "text"))
        .unwrap_or_default();
    record.replies = replies(&record.questions, text);
    true
}

/// Subagents.
impl Session {
    pub(super) fn thread_of(&self, task: &TaskId) -> Option<String> {
        self.agents
            .iter()
            .find(|(_, agent)| agent.task.id == *task)
            .map(|(thread, _)| thread.clone())
    }

    fn new_agent(&self, parent: &str, thread: &str, name: &str, is_live: bool) -> Agent {
        let mut task = Task::new(thread, TaskKind::Subagent, name);
        task.parent = self.place(parent).and_then(|place| place.task);
        // The call that starts one ends at once: waiting is another call.
        task.background = true;
        Agent {
            task,
            turn: None,
            last: None,
            is_live,
            takes_messages: false,
        }
    }

    pub(super) fn tell_agent(&mut self, thread: &str) {
        if let Some(agent) = self.agents.get_mut(thread) {
            let works = agent.turn.is_some() && agent.task.state == TaskState::Running;
            agent.task.can_stop = works;
            // One that has ended would go on as another task.
            agent.task.takes_messages = works && agent.takes_messages;
            let mut task = agent.task.clone();
            let model = task.model.take();
            task.model = model.map(|model| self.settings.model_name(model.as_str()));
            self.emit(Event::Task(task));
        }
    }

    /// The list of models came after subagents were told.
    pub(super) fn name_models(&mut self) {
        let named: Vec<_> = self
            .agents
            .iter()
            .filter(|(_, agent)| {
                let model = agent.task.model.as_ref();
                model.is_some_and(|model| self.settings.model_name(model.as_str()) != *model)
            })
            .map(|(thread, _)| thread.clone())
            .collect();
        for thread in named {
            self.tell_agent(&thread);
        }
    }

    /// Takes over what a message about a subagent has, and reports it when it
    /// is new.
    pub(super) fn agent_told(&mut self, thread: &str, facts: Facts) {
        let is_new = self
            .agents
            .get_mut(thread)
            .is_some_and(|agent| facts.add_to(&mut agent.task));
        if is_new {
            self.tell_agent(thread);
        }
    }

    /// The conversation of a subagent has what its calls do not say.
    fn ask_agent(&mut self, thread: &str) {
        let params = json!({ "threadId": thread, "includeTurns": false });
        self.ask("thread/read", params, Ours::Agent(thread.to_owned()));
    }

    /// Reads what an item says about subagents.
    pub(super) fn note_agents(&mut self, parent: &str, value: &Value) {
        for (thread, news) in news(value) {
            if thread == self.thread {
                continue;
            }
            let is_known = self.agents.get(&thread).is_some_and(|agent| agent.is_live);
            if !is_known {
                if news.state.is_some() {
                    continue;
                }
                let mut agent = self.new_agent(parent, &thread, &news.name, true);
                news.facts.add_to(&mut agent.task);
                let is_complete = is_complete(&agent.task);
                agent.task.prompt = news.prompt.map(Text::from);
                agent.task.started = Some(SystemTime::now());
                self.agents.insert(thread.clone(), agent);
                self.tell_agent(&thread);
                if !is_complete {
                    self.ask_agent(&thread);
                }
                continue;
            }
            self.agent_told(&thread, news.facts);
            if let Some(state) = news.state {
                self.end_agent(&thread, state, news.report);
            }
        }
    }

    pub(super) fn agent_begins(&mut self, thread: &str, turn: &str) {
        let Some(agent) = self.agents.get_mut(thread) else {
            return;
        };
        if agent.turn.as_deref() == Some(turn) {
            return;
        }
        agent.turn = Some(turn.to_owned());
        agent.is_live = true;
        if agent.task.state.is_settled() {
            // What ended has ended.
            agent.task.id = format!("{thread}/{turn}").into();
            agent.task.started = Some(SystemTime::now());
            agent.task.ended = None;
            agent.task.result = None;
            agent.last = None;
        }
        agent.task.state = TaskState::Running;
        self.tell_agent(thread);
    }

    pub(super) fn agent_ends(&mut self, thread: &str, status: &str) {
        let state = match status {
            "completed" => TaskState::Done,
            "interrupted" => TaskState::Stopped,
            _ => TaskState::Failed,
        };
        self.end_agent(thread, state, None);
        if let Some(agent) = self.agents.get_mut(thread) {
            agent.turn = None;
        }
    }

    fn end_agent(&mut self, thread: &str, state: TaskState, report: Option<String>) {
        let Some(agent) = self.agents.get_mut(thread) else {
            return;
        };
        if agent.task.state.is_settled() {
            return;
        }
        agent.task.state = state;
        agent.task.ended = Some(SystemTime::now());
        agent.task.result = report.map(Text::from).or_else(|| agent.last.clone());
        self.tell_agent(thread);
        let ended: Vec<_> = self
            .requests
            .iter()
            .filter(|(_, asked)| asked.thread == thread)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ended {
            self.request_ended(&id);
        }
    }

    /// The subagents that a page of the stored conversation names.
    fn stored_agents(&mut self, parent: &str, told: &[Value]) {
        let mut found: Vec<String> = Vec::new();
        for value in told {
            for (thread, news) in news(value) {
                let is_new = found.contains(&thread);
                if thread == self.thread || (self.agents.contains_key(&thread) && !is_new) {
                    continue;
                }
                if !is_new {
                    let mut agent = self.new_agent(parent, &thread, &news.name, false);
                    agent.task.state = TaskState::Lost;
                    agent.task.started = time(value, "startedAtMs", MS);
                    self.agents.insert(thread.clone(), agent);
                    found.push(thread.clone());
                }
                if let Some(agent) = self.agents.get_mut(&thread) {
                    news.facts.add_to(&mut agent.task);
                    agent.task.prompt = news.prompt.map(Text::from).or(agent.task.prompt.take());
                    if let Some(state) = news.state {
                        agent.task.state = state;
                        agent.task.ended = time(value, "completedAtMs", MS)
                            .or_else(|| time(value, "startedAtMs", MS));
                    }
                    agent.task.result = news.report.map(Text::from).or(agent.task.result.take());
                }
            }
        }
        for thread in found {
            self.tell_agent(&thread);
            let is_complete = self
                .agents
                .get(&thread)
                .is_some_and(|agent| is_complete(&agent.task));
            if self.may_work(&thread) || !is_complete {
                self.ask_agent(&thread);
            }
        }
    }

    /// Whether a stored subagent may still work on the shared server.
    fn may_work(&self, thread: &str) -> bool {
        let agent = self.agents.get(thread);
        agent.is_some_and(|agent| agent.task.state == TaskState::Lost) && self.link.own().is_none()
    }

    pub(super) fn agent_read(&mut self, thread: &str, answer: &Value) {
        let read = answer.get("thread").unwrap_or(&Value::Null);
        let status = read.get("status").and_then(|status| string(status, "type"));
        let takes = read.get("canAcceptDirectInput") == Some(&Value::Bool(true));
        if let Some(agent) = self.agents.get_mut(thread) {
            if std::mem::replace(&mut agent.takes_messages, takes) != takes {
                self.tell_agent(thread);
            }
        }
        self.agent_told(thread, Facts::of_thread(read));
        if status == Some("active") && self.may_work(thread) {
            let params = json!({ "threadId": thread, "excludeTurns": true });
            self.ask("thread/resume", params, Ours::Join(thread.to_owned()));
        }
    }

    pub(super) fn agent_joined(&mut self, thread: &str, answer: &Value) {
        let is_active = answer
            .get("thread")
            .and_then(|thread| thread.get("status"))
            .is_some_and(|status| string(status, "type") == Some("active"));
        if let Some(agent) = self.agents.get_mut(thread).filter(|_| is_active) {
            agent.is_live = true;
            agent.task.state = TaskState::Running;
            self.tell_agent(thread);
            self.ask_page(thread, false);
        }
    }

    pub(super) fn follow(&mut self, task: &TaskId) {
        let Some(thread) = self.thread_of(task) else {
            return;
        };
        let is_live = self.agents.get(&thread).is_some_and(|agent| agent.is_live);
        if is_live {
            // Whether it takes messages.
            self.ask_agent(&thread);
        }
        if !is_live && !self.pages.contains_key(&thread) {
            self.pages.insert(thread.clone(), Pages { cursor: None });
            self.ask_page(&thread, false);
        }
    }
}

const EFFORT: &str = "reasoningEffort";

/// What Codex says about a subagent itself. What is missing is not known.
#[derive(Default)]
pub(super) struct Facts {
    name: Option<Text>,
    /// The identifier.
    pub model: Option<Text>,
    effort: Option<Text>,
}

impl Facts {
    pub(super) fn of(value: &Value, name: Option<&str>, effort: &str) -> Self {
        let own = |key| string(value, key).map(Text::from);
        Self {
            name: name.map(Text::from),
            model: own("model"),
            effort: own(effort),
        }
    }

    fn of_thread(thread: &Value) -> Self {
        let name = string(thread, "agentNickname").or_else(|| string(thread, "agentRole"));
        Self::of(thread, name, EFFORT)
    }

    /// Whether something was new. The first name stays: the one in the path of
    /// a subagent is the one that the main agent uses.
    fn add_to(self, task: &mut Task) -> bool {
        let before = (task.name.clone(), task.model.clone(), task.effort.clone());
        task.name = task.name.take().or(self.name);
        task.model = self.model.or(task.model.take());
        task.effort = self.effort.or(task.effort.take());
        before != (task.name.clone(), task.model.clone(), task.effort.clone())
    }
}

fn is_complete(task: &Task) -> bool {
    task.name.is_some() && task.model.is_some() && task.effort.is_some()
}

/// What an item says about one subagent.
struct News {
    name: String,
    facts: Facts,
    prompt: Option<String>,
    /// How it ended; `None` while it works.
    state: Option<TaskState>,
    report: Option<String>,
}

fn news(value: &Value) -> Vec<(String, News)> {
    let own = |key| string(value, key).map(str::to_owned);
    if string(value, "type") == Some("subAgentActivity") {
        let Some(thread) = own("agentThreadId") else {
            return Vec::new();
        };
        let name = agent_name(string(value, "agentPath").unwrap_or_default());
        let news = News {
            facts: Facts::of(value, Some(name).filter(|name| !name.is_empty()), EFFORT),
            name: name.to_owned(),
            prompt: None,
            state: match string(value, "kind") {
                Some("completed") => Some(TaskState::Done),
                Some("interrupted") => Some(TaskState::Stopped),
                _ => None,
            },
            report: None,
        };
        return vec![(thread, news)];
    }
    let states = value.get("agentsStates").unwrap_or(&Value::Null);
    let spawns = string(value, "tool") == Some("spawnAgent");
    list(value, "receiverThreadIds")
        .iter()
        .filter_map(Value::as_str)
        .map(|thread| {
            let about = states.get(thread).unwrap_or(&Value::Null);
            let news = News {
                name: "Subagent".to_owned(),
                facts: if spawns {
                    Facts::of(value, None, EFFORT)
                } else {
                    Facts::default()
                },
                prompt: own("prompt").filter(|_| spawns),
                state: match string(about, "status").unwrap_or_default() {
                    "completed" => Some(TaskState::Done),
                    "errored" => Some(TaskState::Failed),
                    "interrupted" | "shutdown" => Some(TaskState::Stopped),
                    _ => None,
                },
                report: string(about, "message").map(str::to_owned),
            };
            (thread.to_owned(), news)
        })
        .collect()
}

/// Background commands.
impl Session {
    pub(super) fn ask_terminals(&mut self, thread: &str) {
        let params = json!({ "threadId": thread, "limit": 100 });
        self.ask(
            "thread/backgroundTerminals/list",
            params,
            Ours::Terminals(thread.to_owned()),
        );
    }

    fn note_command(
        &mut self,
        thread: &str,
        item: &Item,
        process: &str,
        started: Option<SystemTime>,
    ) {
        let ItemKind::Tool(tool) = &item.kind else {
            return;
        };
        let command = match &tool.what {
            ToolUse::Command { command, .. } => command.clone(),
            _ => tool.input.clone().unwrap_or_default(),
        };
        let mut task = command_task(item.id.as_str(), command);
        task.parent = item.parent.clone();
        task.started = started;
        let background = Background {
            thread: thread.to_owned(),
            process: process.to_owned(),
            item: Some(item.clone()),
            task,
            is_shown: false,
            is_stopping: false,
        };
        self.background
            .insert(TaskId::from(item.id.as_str()), background);
    }

    /// The answer of `thread` ended. What it started and did not see the end
    /// of goes on in the background; after a stop, or without a process to
    /// name, only what Codex confirms.
    pub(super) fn commands_go_on(&mut self, thread: &str, completed: bool) {
        let left: Vec<_> = self
            .items
            .values()
            .filter(|running| running.thread == thread)
            .filter_map(|running| {
                let process = running.process.clone()?;
                Some((running.item.clone(), process, running.started))
            })
            .collect();
        if left.is_empty() {
            return;
        }
        for (item, process, started) in left {
            self.note_command(thread, &item, &process, started);
            if completed && !process.is_empty() {
                self.show_command(&TaskId::from(item.id.as_str()));
            }
        }
        self.ask_terminals(thread);
    }

    fn show_command(&mut self, id: &TaskId) {
        let Some(command) = self.background.get_mut(id) else {
            return;
        };
        command.is_shown = true;
        let task = command.task.clone();
        let item = command.item.as_mut().map(|item| {
            if let ItemKind::Tool(tool) = &mut item.kind {
                tool.task = Some(id.clone());
            }
            item.state = ItemState::Running;
            item.clone()
        });
        self.emit(Event::Task(task));
        if let Some(item) = item {
            self.put(item);
        }
    }

    /// The commands of `thread` that run now.
    pub(super) fn terminals(&mut self, thread: &str, running: &[Value]) {
        let Some(place) = self.place(thread) else {
            return;
        };
        let mut listed = Vec::new();
        for terminal in running {
            let Some(raw) = string(terminal, "itemId") else {
                continue;
            };
            let item = place.id(raw);
            let id = TaskId::from(item.as_str());
            listed.push(id.clone());
            // The answer still waits for it.
            if self.items.contains_key(&item) {
                continue;
            }
            if !self.background.contains_key(&id) {
                let command = string(terminal, "command").unwrap_or_default();
                let mut task = command_task(id.as_str(), command.into());
                task.parent = place.task.clone();
                let background = Background {
                    thread: thread.to_owned(),
                    process: string(terminal, "processId").unwrap_or_default().to_owned(),
                    item: None,
                    task,
                    is_shown: false,
                    is_stopping: false,
                };
                self.background.insert(id.clone(), background);
            }
            let Some(known) = self.background.get_mut(&id) else {
                continue;
            };
            if let Some(process) = string(terminal, "processId") {
                known.process = process.to_owned();
            }
            if !known.is_shown {
                self.show_command(&id);
            }
        }
        let gone: Vec<_> = self
            .background
            .iter()
            .filter(|(id, known)| {
                known.thread == thread
                    && !listed.contains(id)
                    && (known.is_stopping || !known.is_shown)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            let Some(mut known) = self.background.remove(&id) else {
                continue;
            };
            if known.is_shown {
                known.task.state = TaskState::Stopped;
                known.task.ended = Some(SystemTime::now());
                known.task.can_stop = false;
                self.emit(Event::Task(known.task));
            }
        }
    }

    /// Whether the command was a background one, whose end is reported here.
    pub(super) fn command_ends(&mut self, item: &Item) -> bool {
        let id = TaskId::from(item.id.as_str());
        let Some(mut known) = self.background.remove(&id).filter(|known| known.is_shown) else {
            return false;
        };
        let mut item = item.clone();
        if let ItemKind::Tool(tool) = &mut item.kind {
            tool.task = Some(id);
            known.task.output = tool.output.clone();
        }
        known.task.state = match item.state {
            _ if known.is_stopping => TaskState::Stopped,
            ItemState::Done => TaskState::Done,
            _ => TaskState::Failed,
        };
        known.task.ended = Some(SystemTime::now());
        known.task.can_stop = false;
        if known.item.is_some() {
            self.put(item);
        }
        self.emit(Event::Task(known.task));
        true
    }

    pub(super) fn output(&mut self, thread: &str, params: &Value) {
        let (Some(place), Some(raw)) = (self.place(thread), string(params, "itemId")) else {
            return;
        };
        let text = Text::from(string(params, "delta").unwrap_or_default());
        let item = place.id(raw);
        let id = TaskId::from(item.as_str());
        self.emit(if self.background.contains_key(&id) {
            Event::TaskOutput { id, text }
        } else {
            Event::Append { id: item, text }
        });
    }

    pub(super) fn stop_task(&mut self, task: &TaskId) {
        if let Some(command) = self.background.get_mut(task) {
            command.is_stopping = true;
            let params = json!({ "threadId": command.thread, "processId": command.process });
            let thread = command.thread.clone();
            self.ask(
                "thread/backgroundTerminals/terminate",
                params,
                Ours::Stopped(thread),
            );
            return;
        }
        let Some(thread) = self.thread_of(task) else {
            return;
        };
        if let Some(turn) = self
            .agents
            .get(&thread)
            .and_then(|agent| agent.turn.clone())
        {
            let params = json!({ "threadId": thread, "turnId": turn });
            self.ask("turn/interrupt", params, Ours::Other);
        }
    }
}

fn command_task(id: &str, command: Text) -> Task {
    let mut task = Task::new(id, TaskKind::Command(command.clone()), command);
    task.can_stop = true;
    task
}
