//! What the service reports, turned into events of the chat.

use std::collections::{hash_map::Entry, HashSet};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::ask::{self, Call};
use super::content::{self, str_of};
use super::http::escape;
use super::worker::{Halt, Step, Worker};
use crate::{
    Activity, AnswerText, ChatError, Event, Incomplete, Item, ItemId, ItemKind, ItemState,
    NoticeKind, Outcome, QuestionRecord, Reason, Request, RequestId, RequestKind, Task, TaskId,
    TaskKind, TaskState, Text, Thinking,
};

/// Settings change in bursts, such as when a folder is loaded.
const SETTINGS: Duration = Duration::from_millis(300);
/// How often a text is read again whose beginning was missed.
const REREAD: Duration = Duration::from_millis(500);
/// How often the output of a running command is read.
const OUTPUT: Duration = Duration::from_secs(1);

/// A text that is being written.
pub(super) struct LiveText {
    pub(super) session: String,
    pub(super) message: String,
    /// Every piece since its beginning was received. Otherwise pieces are only
    /// a sign to read the message again.
    pub(super) whole: bool,
}

/// A tool call that has not ended.
pub(super) struct LiveCall {
    pub(super) session: String,
    /// The call as a stored message has it.
    pub(super) part: Value,
}

/// A request that waits for an answer.
pub(super) struct Waiting {
    pub(super) session: String,
    /// As the service sent it.
    pub(super) asked: Value,
    pub(super) request: Request,
    pub(super) form: bool,
}

impl Worker {
    pub(super) fn take(&mut self, event: &Value) -> Step {
        let kind = str_of(event, "type").unwrap_or_default();
        let data = &event["data"];
        if kind == "mcp.status.changed" {
            self.server_changed(event);
            return Ok(());
        }
        if matches!(
            kind,
            "integration.updated"
                | "credential.updated"
                | "credential.switched"
                | "provider.updated"
                | "model.updated"
                | "config.updated"
        ) && str_of(&event["location"], "directory").is_none_or(|place| place == self.place)
        {
            self.clear_provider_usage();
            self.refresh_provider_usage();
        }
        if kind.ends_with(".updated") && !kind.starts_with("session.") {
            return self.take_update(kind, event);
        }
        if kind == "form.created" {
            return self.ask(&data["form"], true);
        }
        let Some(session) = str_of(data, "sessionID") else {
            return Ok(());
        };
        if kind == "session.created" {
            self.found_session(session, data);
            return Ok(());
        }
        if !self.talks.contains_key(session) {
            return Ok(());
        }
        let main = self.session.as_deref() == Some(session);
        match kind {
            "session.inbox.enqueued" => self.enqueued(session, data),
            "session.inbox.delivered" => self.delivered(session, data)?,
            "session.inbox.cancelled" => {
                let id = str_of(data, "inboxID").unwrap_or_default();
                self.inbox.remove(id);
                self.strange.retain(|message| message != id);
                self.refuse_sent(id, Reason::Refused.into());
            }
            "session.execution.started" => {
                self.set_running(session, true);
                if main {
                    self.activity(Activity::Working);
                }
            }
            "session.execution.succeeded" => {
                self.end_run(session, Outcome::Completed, &Value::Null)?;
            }
            "session.execution.failed" => {
                self.end_run(session, Outcome::Failed, &data["error"])?;
            }
            "session.execution.interrupted" => match str_of(data, "reason") {
                Some("user") => self.end_run(session, Outcome::Stopped, &Value::Null)?,
                // Another run takes its place.
                Some("superseded") => self.end_run(session, Outcome::Completed, &Value::Null)?,
                other => {
                    let why = match other {
                        Some("inactivity") => {
                            "OpenCode stopped after a long time without progress."
                        }
                        _ => "OpenCode's service stopped the answer.",
                    };
                    let error = json!({ "type": "stopped", "message": why });
                    self.end_run(session, Outcome::Failed, &error)?;
                }
            },
            "session.usage.updated" if main => self.tell_cost(&data["cost"]),
            "session.renamed" if main => {
                self.tell_title(str_of(data, "title").unwrap_or_default());
            }
            "session.moved" if main => {
                if let Some(folder) = str_of(&data["location"], "directory") {
                    self.folder = folder.into();
                    self.emit(Event::Directory(folder.into()));
                    self.settings_due = Some(Instant::now());
                    self.servers.ask();
                }
            }
            "session.agent.selected" if main => {
                self.used.agent = str_of(data, "agent").map(str::to_owned);
                self.tell_settings(false);
            }
            "session.model.selected" if main => {
                self.used.model = data["model"].clone();
                self.tell_settings(false);
            }
            "session.agent.selected" | "session.model.selected" => self.learn(session, data),
            "session.deleted" if main => return Err(Halt::End(Reason::NotFound.into())),
            "session.revert.staged" | "session.revert.cleared" | "session.revert.committed"
                if main =>
            {
                self.reverted(session, &data["revert"])?;
            }
            "session.compaction.started"
            | "session.compaction.ended"
            | "session.compaction.failed" => {
                if kind == "session.compaction.started" {
                    let id = str_of(data, "inputID")
                        .map(str::to_owned)
                        .or_else(|| message_from_event(event));
                    if let Some(talk) = self.talks.get_mut(session) {
                        talk.compaction = id;
                    }
                }
                let (expected, known) = if kind == "session.compaction.failed" {
                    let input = str_of(data, "inputID").map(str::to_owned);
                    let running = self
                        .talks
                        .get(session)
                        .and_then(|talk| talk.compaction.clone());
                    let known = input.is_some() || running.is_some();
                    let expected = input.or(running).or_else(|| message_from_event(event));
                    (expected, known)
                } else {
                    (None, false)
                };
                let seen_before = if kind == "session.compaction.failed" {
                    self.talks
                        .get(session)
                        .map(|talk| talk.seen.clone())
                        .unwrap_or_default()
                } else {
                    HashSet::new()
                };
                if main {
                    match kind {
                        "session.compaction.started" => self.emit(Event::Compacting(true)),
                        "session.compaction.ended" => {
                            self.emit(Event::Compacting(false));
                            self.find_usage(&[]);
                        }
                        "session.compaction.failed" => self.emit(Event::Compacting(false)),
                        _ => {}
                    }
                }
                let reported = self.catch_up_messages(session, Some("compaction"))?;
                if kind == "session.compaction.failed" {
                    if let Some(talk) = self.talks.get_mut(session) {
                        talk.compaction = None;
                    }
                    if !compaction_failure_reported(
                        &reported,
                        data,
                        expected.as_deref(),
                        known,
                        &seen_before,
                    ) {
                        let message = str_of(&data["error"], "message")
                            .filter(|message| !message.is_empty())
                            .unwrap_or("Compaction failed");
                        let id = expected.unwrap_or_else(|| {
                            format!("compaction/{}", str_of(event, "id").unwrap_or_default())
                        });
                        let item = Item::new(
                            id,
                            content::notice(NoticeKind::Error, message),
                            ItemState::Failed,
                        );
                        self.show(session, item);
                    }
                } else if kind == "session.compaction.ended" {
                    if let Some(talk) = self.talks.get_mut(session) {
                        talk.compaction = None;
                    }
                }
                if main && kind != "session.compaction.started" && !self.is_running(session) {
                    self.outcome = if kind == "session.compaction.failed" {
                        Outcome::Failed
                    } else {
                        Outcome::Completed
                    };
                    self.activity(Activity::Idle(self.outcome));
                }
            }
            "session.skill.activated" => self.catch_up(session, Some("skill"))?,
            "session.shell.started" | "session.shell.ended" => {
                self.catch_up(session, Some("shell"))?;
            }
            "session.synthetic" => self.catch_up(session, Some("synthetic"))?,
            "session.message.content.updated" => {
                let message = str_of(data, "messageID").unwrap_or_default();
                self.reread(session, message)?;
            }
            "permission.asked" => self.ask(data, false)?,
            "permission.replied" => self.end_request(str_of(data, "requestID")),
            "form.replied" => {
                self.show_answer(str_of(data, "id"), &data["answer"]);
                self.end_request(str_of(data, "id"));
            }
            "form.cancelled" => {
                self.show_answer(str_of(data, "id"), &Value::Null);
                self.end_request(str_of(data, "id"));
            }
            _ => self.take_step(kind, session, data)?,
        }
        Ok(())
    }

    fn take_update(&mut self, kind: &str, event: &Value) -> Step {
        let data = &event["data"];
        match kind {
            "experimental.job.updated" => {
                self.note_job(&data["info"]);
            }
            "agent.updated" | "model.updated" | "provider.updated" | "command.updated"
            | "skill.updated" | "config.updated" | "plugin.updated" => {
                let place = str_of(&event["location"], "directory");
                if place.is_none_or(|place| place == self.place) {
                    self.settings_due
                        .get_or_insert_with(|| Instant::now() + SETTINGS);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn set_running(&mut self, session: &str, running: bool) {
        if let Some(talk) = self.talks.get_mut(session) {
            talk.running = running;
        }
    }

    /// A subagent of the conversation, or of one of its subagents.
    fn found_session(&mut self, session: &str, data: &Value) {
        let Some(parent) = str_of(data, "parentID") else {
            return;
        };
        if self.talks.contains_key(parent) && !self.talks.contains_key(session) {
            let title = str_of(data, "title").unwrap_or_default();
            let mut task = Task::new(session, TaskKind::Subagent, title);
            task.background = true;
            self.tell_task(parent, task);
        }
        self.learn(session, data);
    }

    // Parts of an answer.

    fn take_step(&mut self, kind: &str, session: &str, data: &Value) -> Step {
        let Some(message) = str_of(data, "assistantMessageID") else {
            return Ok(());
        };
        let id = str_of(data, "id").unwrap_or_default();
        match kind {
            "session.step.started" => {
                self.learn(session, data);
                if let Some(talk) = self.talks.get_mut(session) {
                    talk.seen.insert(message.to_owned());
                    talk.last = message.to_owned();
                }
            }
            "session.step.ended" if self.session.as_deref() == Some(session) => {
                let model = self.talks.get(session).map(|talk| talk.model.clone());
                self.usage = Some((model.unwrap_or_default(), data["tokens"].clone()));
                self.tell_context();
                self.tell_made(session, message)?;
            }
            "session.step.failed" => {
                if let Some(item) = content::failure(message, &data["error"]) {
                    self.show(session, item);
                }
            }
            "session.retry.scheduled" => {
                let error = &data["error"];
                let kind = match content::error_kind(error) {
                    NoticeKind::Limit => NoticeKind::Limit,
                    _ => NoticeKind::Warning,
                };
                let text = str_of(error, "message").unwrap_or_default();
                let notice = content::notice(kind, text);
                let id = format!("{message}/retry");
                self.show(session, Item::new(id, notice, ItemState::Done));
            }
            "session.text.started" | "session.reasoning.started" => {
                let (id, item) = text_item(kind, message, data, ItemState::Running);
                // One that was read already is followed from there.
                if let Entry::Vacant(unknown) = self.texts.entry(id) {
                    unknown.insert(LiveText {
                        session: session.to_owned(),
                        message: message.to_owned(),
                        whole: true,
                    });
                    self.show(session, item);
                }
            }
            "session.text.delta" | "session.reasoning.delta" => {
                let (id, _) = text_item(kind, message, data, ItemState::Running);
                let shown = self.talks.get(session).is_some_and(|talk| talk.shown);
                match self.texts.get(&id) {
                    Some(live) if live.whole && shown => {
                        let text = str_of(data, "delta").unwrap_or_default().into();
                        self.emit(Event::Append { id, text });
                    }
                    Some(live) if !live.whole && shown => {
                        self.texts_due
                            .get_or_insert_with(|| Instant::now() + REREAD);
                    }
                    _ => {}
                }
            }
            "session.text.ended" | "session.reasoning.ended" => {
                let (id, item) = text_item(kind, message, data, ItemState::Done);
                self.texts.remove(&id);
                self.show(session, item);
            }
            "session.tool.input.started" => {
                let part = json!({
                    "type": "tool", "id": id, "name": data["name"],
                    "state": { "status": "streaming", "input": {} },
                });
                self.tell_call(session, message, part);
            }
            "session.tool.called" => {
                let mut part = self.known_call(session, message, id)?;
                part["state"]["status"] = "running".into();
                part["state"]["input"] = data["input"].clone();
                self.tell_call(session, message, part);
            }
            "session.tool.progress" => {
                let mut part = self.known_call(session, message, id)?;
                merge(&mut part["state"]["metadata"], &data["metadata"]);
                self.tell_call(session, message, part);
            }
            "session.tool.success" | "session.tool.failed" => {
                let mut part = self.known_call(session, message, id)?;
                let state = &mut part["state"];
                merge(&mut state["metadata"], &data["metadata"]);
                if !data["content"].is_null() {
                    state["content"] = data["content"].clone();
                }
                state["status"] = if kind == "session.tool.failed" {
                    state["error"] = data["error"].clone();
                    "error".into()
                } else {
                    "completed".into()
                };
                self.tell_call(session, message, part);
            }
            _ => {}
        }
        Ok(())
    }

    /// Reports what answered, once a step is over.
    fn tell_made(&mut self, session: &str, message: &str) -> Step {
        let path = Self::session_path(session, &format!("/message/{}", escape(message)));
        let stored = self.read(&path)?.unwrap_or_default();
        if let Some(item) = content::items(&stored, &self.folder).pop() {
            let made = content::made(&stored, self.offer.told(&stored["model"]));
            self.emit(Event::Made { id: item.id, made });
        }
        Ok(())
    }

    /// The call as it is known, or as the message has it when its beginning
    /// was missed.
    fn known_call(&self, session: &str, message: &str, call: &str) -> Step<Value> {
        if let Some(live) = self.calls.get(&content::call_id(message, call)) {
            return Ok(live.part.clone());
        }
        let stored = self.stored_call(session, message, call)?;
        Ok(stored.unwrap_or_else(
            || json!({ "type": "tool", "id": call, "name": "tool", "state": { "input": {} } }),
        ))
    }

    fn stored_call(&self, session: &str, message: &str, call: &str) -> Step<Option<Value>> {
        let path = Self::session_path(session, &format!("/message/{}", escape(message)));
        let stored = self.read(&path)?.unwrap_or_default();
        let mut parts = stored["content"].as_array().into_iter().flatten();
        Ok(parts.find(|part| part["id"] == call).cloned())
    }

    /// Reports a tool call and what follows from its state.
    fn tell_call(&mut self, session: &str, message: &str, part: Value) {
        let item = content::call(message, &part, &self.folder);
        let id = item.id.clone();
        let ended = item.state != ItemState::Running;
        // A question and a task list show once they can be read.
        let empty = match &item.kind {
            ItemKind::Question(record) => record.questions.is_empty(),
            ItemKind::Plan(plan) => plan.steps.is_empty(),
            _ => false,
        };
        if !empty || ended {
            self.show(session, item);
        }
        self.note_task(session, &part);
        if ended {
            self.calls.remove(&id);
            self.outputs.remove(&id);
            // An answer that was stopped takes them back without a word.
            let over: Vec<RequestId> = self
                .requests
                .iter()
                .filter(|(_, waiting)| waiting.request.item.as_ref() == Some(&id))
                .map(|(id, _)| id.clone())
                .collect();
            for request in over {
                self.end_request(Some(request.as_str()));
            }
        } else {
            self.follow_call(session, id, part);
        }
    }

    pub(super) fn follow_call(&mut self, session: &str, id: ItemId, part: Value) {
        if part["name"] == "shell" && part["state"]["metadata"]["shellID"].is_string() {
            self.output_due
                .get_or_insert_with(|| Instant::now() + OUTPUT);
        }
        let call = LiveCall {
            session: session.to_owned(),
            part,
        };
        self.calls.insert(id, call);
    }

    // Messages.

    fn enqueued(&mut self, session: &str, data: &Value) {
        let Some(id) = str_of(data, "inboxID") else {
            return;
        };
        if self.session.as_deref() == Some(session) && data["item"]["type"] == "user" {
            let text = str_of(&data["item"]["payload"], "text").unwrap_or_default();
            self.found_message(id, text);
        }
        self.inbox.insert(id.to_owned(), data["item"].clone());
    }

    /// A message goes to the agent now.
    fn delivered(&mut self, session: &str, data: &Value) -> Step {
        let id = str_of(data, "inboxID").unwrap_or_default();
        let waiting = self.inbox.remove(id);
        let talk = self.talks.get(session);
        if talk.is_some_and(|talk| talk.seen.contains(id)) {
            return Ok(());
        }
        let Some(waiting) = waiting else {
            return self.reread(session, id);
        };
        let mut message = waiting["payload"].clone();
        if !message.is_object() {
            message = json!({});
        }
        message["id"] = id.into();
        message["type"] = waiting["type"].clone();
        if ["user", "synthetic"].contains(&str_of(&message, "type").unwrap_or_default()) {
            self.report(session, &[message]);
        }
        Ok(())
    }

    /// Reads one message and reports it.
    pub(super) fn reread(&mut self, session: &str, message: &str) -> Step {
        let path = Self::session_path(session, &format!("/message/{}", escape(message)));
        if let Some(message) = self.read(&path)?.filter(Value::is_object) {
            self.report(session, &[message]);
        }
        Ok(())
    }

    /// Reports the newest messages that were not reported, and again those of
    /// `kind`, whose events do not say which they are.
    fn catch_up(&mut self, session: &str, kind: Option<&str>) -> Step {
        self.catch_up_messages(session, kind).map(|_| ())
    }

    fn catch_up_messages(&mut self, session: &str, kind: Option<&str>) -> Step<Vec<Value>> {
        let path = Self::session_path(session, "/message?limit=10&order=desc");
        let mut messages = self.list(&path)?;
        messages.reverse();
        messages.retain(|message| {
            let id = str_of(message, "id").unwrap_or_default();
            let seen = self.talks.get(session).map(|talk| &talk.seen);
            message["type"] != "idle"
                && (kind.is_some_and(|kind| message["type"] == kind)
                    || seen.is_some_and(|seen| !seen.is_empty() && !seen.contains(id)))
        });
        self.report(session, &messages);
        Ok(messages)
    }

    fn reverted(&mut self, session: &str, revert: &Value) -> Step {
        let to = str_of(revert, "messageID").map(str::to_owned);
        if self.echoes.first() == Some(&to) {
            self.echoes.remove(0);
            return Ok(());
        }
        self.set_revert(revert);
        self.reload(session)
    }

    /// Everything that a run left open has ended with it.
    fn end_run(&mut self, session: &str, outcome: Outcome, error: &Value) -> Step {
        self.catch_up(session, None)?;
        self.set_running(session, false);
        let texts = self.texts.iter();
        let texts: Vec<ItemId> = texts
            .filter(|(_, text)| text.session == session)
            .map(|(id, _)| id.clone())
            .collect();
        let calls = self.calls.iter();
        let calls: Vec<ItemId> = calls
            .filter(|(_, call)| call.session == session)
            .map(|(id, _)| id.clone())
            .collect();
        let shown = self.talks.get(session).is_some_and(|talk| talk.shown);
        for (ids, state) in [(texts, ItemState::Done), (calls, ItemState::Interrupted)] {
            for id in ids {
                self.texts.remove(&id);
                self.calls.remove(&id);
                self.outputs.remove(&id);
                if shown {
                    self.emit(Event::ItemState { id, state });
                }
            }
        }
        let last = self.talks.get(session).map(|talk| talk.last.clone());
        if let Some(item) = content::failure(&last.unwrap_or_default(), error) {
            self.show(session, item);
        }
        self.compare_requests(Some(session))?;
        if self.session.as_deref() == Some(session) {
            self.outcome = outcome;
            self.activity(Activity::Idle(outcome));
            self.refresh_provider_usage();
        }
        Ok(())
    }

    // Requests.

    /// Reports a request of the conversation or of one of its subagents.
    fn ask(&mut self, asked: &Value, form: bool) -> Step {
        let (Some(id), Some(session)) = (str_of(asked, "id"), str_of(asked, "sessionID")) else {
            return Ok(());
        };
        let id = RequestId::from(id);
        let Some(talk) = self.talks.get(session) else {
            return Ok(());
        };
        if self.requests.contains_key(&id) || self.settled.contains(&id) {
            return Ok(());
        }
        let task = talk.task.clone();
        let source = if form {
            &asked["metadata"]["tool"]
        } else {
            &asked["source"]
        };
        let source = match (str_of(source, "messageID"), str_of(source, "id")) {
            (Some(message), Some(call)) => Some((message, call)),
            _ => None,
        };
        let mut item = source.map(|(message, call)| content::call_id(message, call));
        let kind = if form {
            let kind = ask::form(asked);
            if let (RequestKind::Questions(questions), None) = (&kind, &item) {
                let record = ItemKind::Question(QuestionRecord {
                    questions: questions.questions.clone(),
                    ..QuestionRecord::default()
                });
                let own = form_item(id.as_str());
                self.show(session, Item::new(own.clone(), record, ItemState::Running));
                item = Some(own);
            }
            kind
        } else {
            let known = item.as_ref().and_then(|item| self.calls.get(item));
            let mut part = known
                .map(|call| call.part.clone())
                .filter(|part| part["state"]["status"] == "running");
            if let (None, Some((message, call))) = (&part, source) {
                part = self.stored_call(session, message, call)?;
            }
            let call = match (&part, source) {
                (Some(part), _) => Call::Known(part),
                (None, Some(_)) => Call::Unreadable(Incomplete::Missing),
                (None, None) => Call::None,
            };
            ask::permission(asked, &call, &self.folder)
        };
        let mut request = Request::new(id.clone(), kind);
        request.task = task;
        request.item = item;
        self.pending.add(&id);
        let waiting = Waiting {
            session: session.to_owned(),
            asked: asked.clone(),
            request: request.clone(),
            form,
        };
        self.requests.insert(id, waiting);
        self.emit(Event::Request(request));
        Ok(())
    }

    pub(super) fn end_request(&mut self, id: Option<&str>) {
        let Some(id) = id.map(RequestId::from) else {
            return;
        };
        self.settled.insert(id.clone());
        if self.requests.remove(&id).is_some() {
            self.pending.remove(&id);
            self.emit(Event::RequestEnded(id));
        }
    }

    /// Puts the answer into the item of a form that is no tool call.
    pub(super) fn show_answer(&mut self, id: Option<&str>, answer: &Value) {
        let Some(waiting) = id.and_then(|id| self.requests.get(&RequestId::from(id))) else {
            return;
        };
        let own = form_item(waiting.request.id.as_str());
        let (RequestKind::Questions(asked), true) = (
            &waiting.request.kind,
            waiting.request.item.as_ref() == Some(&own),
        ) else {
            return;
        };
        let replies = asked
            .questions
            .iter()
            .filter_map(|question| {
                let given = match &answer[question.id.as_str()] {
                    Value::Null => return None,
                    Value::String(text) => vec![text.clone()],
                    Value::Array(list) => list
                        .iter()
                        .filter_map(|value| value.as_str().map(str::to_owned))
                        .collect(),
                    other => vec![other.to_string()],
                };
                Some(content::reply(question, given.iter().map(String::as_str)))
            })
            .collect();
        let record = QuestionRecord {
            questions: asked.questions.clone(),
            replies,
            skipped: answer.is_null(),
        };
        let session = waiting.session.clone();
        let item = Item::new(own, ItemKind::Question(record), ItemState::Done);
        self.show(&session, item);
    }

    /// Compares the requests of one session, or of all, with those that the
    /// service still has.
    pub(super) fn compare_requests(&mut self, only: Option<&str>) -> Step {
        let sessions: Vec<String> = match only {
            Some(session) => vec![session.to_owned()],
            None => self.talks.keys().cloned().collect(),
        };
        for session in sessions {
            let mut waiting = Vec::new();
            for (path, form) in [("/permission", false), ("/form", true)] {
                for asked in self.list(&Self::session_path(&session, path))? {
                    waiting.push((asked, form));
                }
            }
            let gone: Vec<RequestId> = self
                .requests
                .iter()
                .filter(|(_, known)| known.session == session)
                .filter(|(id, _)| !waiting.iter().any(|(asked, _)| asked["id"] == id.as_str()))
                .map(|(id, _)| id.clone())
                .collect();
            for id in gone {
                self.show_answer(Some(id.as_str()), &Value::Null);
                self.end_request(Some(id.as_str()));
            }
            for (asked, form) in waiting {
                self.ask(&asked, form)?;
            }
        }
        Ok(())
    }

    // What has to be looked at from time to time.

    pub(super) fn catch_up_due(&mut self) -> Step {
        let now = Instant::now();
        let is_due = |due: &mut Option<Instant>| due.take_if(|due| *due <= now).is_some();
        if is_due(&mut self.settings_due) {
            self.load_settings(false)?;
        }
        if is_due(&mut self.texts_due) {
            let mut messages: Vec<(String, String)> = self
                .texts
                .values()
                .filter(|text| !text.whole)
                .map(|text| (text.session.clone(), text.message.clone()))
                .collect();
            messages.sort();
            messages.dedup();
            for (session, message) in messages {
                self.reread(&session, &message)?;
            }
        }
        if is_due(&mut self.output_due) {
            self.read_outputs()?;
        }
        // One at a time: the service may be lost at any of them.
        while let Some(at) = self.commands_due.iter().position(|(due, _)| *due <= now) {
            let (_, prompt) = self.commands_due.remove(at);
            self.end_command(prompt)?;
        }
        Ok(())
    }

    /// Reads what running commands wrote; the service does not send it. Only
    /// for commands that the user sees.
    fn read_outputs(&mut self) -> Step {
        let calls: Vec<(ItemId, String, String)> = self
            .calls
            .iter()
            .filter(|(_, call)| self.talks.get(&call.session).is_some_and(|talk| talk.shown))
            .filter(|(_, call)| call.part["name"] == "shell")
            .filter_map(|(id, call)| {
                let shell = str_of(&call.part["state"]["metadata"], "shellID")?;
                Some((id.clone(), shell.to_owned(), call.session.clone()))
            })
            .collect();
        for (id, shell, session) in &calls {
            let read = self.outputs.get(id).map_or(0, |(_, read)| *read);
            if let Some((text, read)) = self.read_output(shell, read)? {
                self.outputs.insert(id.clone(), (session.clone(), read));
                let id = id.clone();
                self.emit(Event::Append { id, text });
            }
        }
        let tasks: Vec<TaskId> = self
            .tasks
            .iter()
            .filter(|(id, known)| {
                known.task.state == TaskState::Running && self.followed.contains(*id)
            })
            .filter(|(_, known)| known.task.kind != TaskKind::Subagent)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &tasks {
            self.read_task_output(id)?;
        }
        if !calls.is_empty() || !tasks.is_empty() {
            self.output_due = Some(Instant::now() + OUTPUT);
        }
        Ok(())
    }

    pub(super) fn read_task_output(&mut self, id: &TaskId) -> Step {
        let Some(known) = self.tasks.get(id) else {
            return Ok(());
        };
        if let Some((text, read)) = self.read_output(id.as_str(), known.read)? {
            if let Some(known) = self.tasks.get_mut(id) {
                known.read = read;
            }
            let id = id.clone();
            self.emit(Event::TaskOutput { id, text });
        }
        Ok(())
    }

    fn read_output(&self, shell: &str, read: u64) -> Step<Option<(Text, u64)>> {
        let path = self.at_folder(&format!("/api/shell/{}/output", escape(shell)));
        let output = self
            .read(&format!("{path}&cursor={read}"))?
            .unwrap_or_default();
        let text = str_of(&output, "output").unwrap_or_default();
        let end = output["cursor"].as_u64().unwrap_or(read);
        Ok((!text.is_empty() && end > read).then(|| (text.into(), end)))
    }

    /// Reports the steps of a subagent, or the output of a command, that the
    /// user looks at.
    pub(super) fn show_task(&mut self, id: &TaskId) -> Step {
        let Some(known) = self.tasks.get(id) else {
            return Ok(());
        };
        if known.task.kind == TaskKind::Subagent {
            let session = id.as_str().to_owned();
            self.texts.retain(|_, text| text.session != session);
            if let Some(talk) = self.talks.get_mut(&session) {
                talk.shown = true;
            }
            return self.load(&session);
        }
        self.read_task_output(id)?;
        self.output_due
            .get_or_insert_with(|| Instant::now() + OUTPUT);
        Ok(())
    }

    pub(super) fn refused(error: &super::http::HttpError) -> ChatError {
        match error {
            super::http::HttpError::Status { message, .. } if !message.is_empty() => {
                ChatError::with_detail(Reason::Refused, message.as_str())
            }
            super::http::HttpError::Lost => Reason::Ended.into(),
            _ => Reason::Refused.into(),
        }
    }
}

fn form_item(form: &str) -> ItemId {
    format!("form/{form}").into()
}

/// The message id that OpenCode stores for the event.
fn message_from_event(event: &Value) -> Option<String> {
    let id = str_of(event, "id")?;
    Some(match id.strip_prefix("evt_") {
        Some(rest) => format!("msg_{rest}"),
        None => id.to_owned(),
    })
}

/// Whether the failed compaction that the service reported is already among
/// the messages the chat fetched.
fn compaction_failure_reported(
    messages: &[Value],
    data: &Value,
    expected: Option<&str>,
    known: bool,
    seen_before: &HashSet<String>,
) -> bool {
    let failed = |message: &Value| message["type"] == "compaction" && message["status"] == "failed";
    if let Some(expected) = expected {
        if messages
            .iter()
            .any(|message| failed(message) && str_of(message, "id") == Some(expected))
        {
            return true;
        }
    }
    if known {
        return false;
    }
    // Without a known running compaction, the stored message may keep the id
    // of its started event. Accept a newly reported failure with its error.
    messages.iter().any(|message| {
        failed(message)
            && str_of(message, "id").is_some_and(|id| !seen_before.contains(id))
            && message["reason"] == data["reason"]
            && message["error"] == data["error"]
    })
}

fn merge(known: &mut Value, new: &Value) {
    let Some(new) = new.as_object() else {
        return;
    };
    if !known.is_object() {
        *known = json!({});
    }
    for (key, value) in new {
        known[key] = value.clone();
    }
}

fn text_item(kind: &str, message: &str, data: &Value, state: ItemState) -> (ItemId, Item) {
    let ordinal = data["ordinal"].as_u64().unwrap_or_default();
    let text: Text = str_of(data, "text").unwrap_or_default().into();
    let (id, kind) = if kind.starts_with("session.text.") {
        let images = Vec::new();
        (
            content::answer_id(message, ordinal),
            ItemKind::Answer(AnswerText { text, images }),
        )
    } else {
        (
            content::thinking_id(message, ordinal),
            ItemKind::Thinking(Thinking { text }),
        )
    };
    (id.clone(), Item::new(id, kind, state))
}
