//! What the user does.

use std::fmt::Write as _;

use serde_json::{json, Value};

use super::content::{encoded, reply_text, string, REPLY};
use super::requests::Response;
use super::session::{refused, Ours, Phase, Purpose, Sent, Session};
use super::settings::{COMPACT, REVIEW};
use crate::watch;
use crate::{
    Action, Answer, ChatError, Event, Function, Item, ItemKind, ItemState, OptionKind, Prompt,
    PromptId, Reason, Reply, RequestId, Rewound, Scope, TaskId, UserMessage, ValueId,
};

/// What Codex's own interface sends when the user accepts a plan.
const IMPLEMENT: &str = "Implement the plan.";

impl Session {
    pub(super) fn action(&mut self, action: Action) {
        match action {
            Action::ListServers => {
                if matches!(self.phase, Phase::Open) {
                    self.servers.ask();
                }
            }
            // Codex has no function for either.
            Action::SwitchServer { server, .. } | Action::ReconnectServer(server) => {
                self.emit(watch::refused(server, &Reason::Refused.into()));
            }
            Action::Prompt { id, prompt } => {
                if let Err(error) = self.prompt(id, prompt, None) {
                    self.emit(Event::PromptRefused { prompt: id, error });
                }
            }
            Action::PromptTask { task, id, prompt } => {
                if let Err(error) = self.prompt(id, prompt, Some(&task)) {
                    self.emit(Event::PromptRefused { prompt: id, error });
                }
            }
            Action::Answer { request, answer } => self.answered(request, &answer),
            Action::Stop => {
                let is_sending = self.prompts.values().any(|sent| sent.thread == self.thread);
                if self.working || is_sending {
                    self.stopping = true;
                    self.interrupt();
                }
            }
            Action::SetOption { option, value } => self.set_option(option, value),
            Action::StopTask(task) => self.stop_task(&task),
            Action::LookBack => self.look_back(),
            Action::LoadOlder { parent } => self.older(parent.as_ref()),
            Action::Follow { task, open } => {
                if open {
                    self.follow(&task);
                }
            }
            Action::ListPoints => self.list_points(),
            Action::Preview { point } => self.preview(point),
            Action::TakeBack { point, .. } => self.take_back(point),
            Action::Restore => {
                let error = Reason::Refused.into();
                let scope = Scope::Conversation;
                self.emit(Event::Rewound(Rewound::refused(
                    Function::Restore,
                    scope,
                    error,
                )));
            }
            Action::Branch { name, .. } => self.branch(name),
        }
    }

    /// Sends a message to the main agent, or to the subagent of a task.
    fn prompt(
        &mut self,
        id: PromptId,
        prompt: Prompt,
        task: Option<&TaskId>,
    ) -> Result<(), ChatError> {
        if !matches!(self.phase, Phase::Open) {
            return Err(Reason::NotStarted.into());
        }
        let thread = match task {
            None => self.thread.clone(),
            Some(task) => {
                let thread = self.thread_of(task);
                let takes = |thread: &String| {
                    let agent = self.agents.get(thread);
                    agent.is_some_and(|agent| agent.takes_messages && agent.turn.is_some())
                };
                let thread = thread.filter(takes).filter(|_| prompt.command.is_none());
                thread.ok_or_else(|| ChatError::from(Reason::Refused))?
            }
        };
        let command = prompt.command.as_ref().map(|id| id.as_str().to_owned());
        let name = new_id()?;
        let text = named_paths(&prompt);
        let mut input = Vec::new();
        for image in &prompt.images {
            input.push(encoded(&image.source)?);
        }
        let own = match command.as_deref() {
            Some(COMPACT) => Some(("thread/compact/start", json!({}))),
            Some(REVIEW) => {
                let target = match text.trim() {
                    "" => json!({ "type": "uncommittedChanges" }),
                    wanted => json!({ "type": "custom", "instructions": wanted }),
                };
                Some(("review/start", json!({ "target": target })))
            }
            Some(skill) => {
                let skill = self
                    .catalog
                    .skill(skill)
                    .ok_or_else(|| ChatError::from(Reason::Refused))?;
                let called = format!("${} {text}", string(&skill, "name").unwrap_or_default());
                input.push(json!({ "type": "text", "text": called.trim_end() }));
                input.push(skill);
                None
            }
            None => {
                if !text.is_empty() {
                    input.push(json!({ "type": "text", "text": text }));
                }
                None
            }
        };
        if own.is_none() && input.is_empty() || own.is_some() && self.turn.is_some() {
            return Err(Reason::Refused.into());
        }
        let sent = Sent {
            purpose: Purpose::Prompt(id),
            message: UserMessage {
                text: prompt.text,
                command: prompt.command,
                mentions: prompt.mentions,
                images: prompt.images,
            },
            thread,
            input: input.into(),
            change: None,
        };
        if let Some((method, mut params)) = own {
            params["threadId"] = self.thread.as_str().into();
            self.prompts.insert(name.clone(), sent);
            let what = Ours::Prompt {
                id: name,
                steers: false,
            };
            self.ask(method, params, what);
        } else {
            self.deliver(name, sent, true);
        }
        Ok(())
    }

    /// Gives a message to the answer in progress, else begins one.
    fn deliver(&mut self, id: String, sent: Sent, may_steer: bool) {
        let mut params = json!({
            "threadId": sent.thread,
            "clientUserMessageId": id,
            "input": sent.input,
        });
        let turn = if sent.thread == self.thread {
            self.turn.clone()
        } else {
            self.agents
                .get(&sent.thread)
                .and_then(|agent| agent.turn.clone())
        };
        let turn = turn.filter(|_| may_steer);
        let steers = turn.is_some();
        if let Some(turn) = turn {
            params["expectedTurnId"] = turn.into();
        } else if let Some(Value::Object(change)) = &sent.change {
            for (key, value) in change {
                params[key] = value.clone();
            }
        }
        self.prompts.insert(id.clone(), sent);
        let method = if steers { "turn/steer" } else { "turn/start" };
        self.ask(method, params, Ours::Prompt { id, steers });
    }

    pub(super) fn prompt_answered(&mut self, id: &str, steers: bool, answer: Result<Value, Value>) {
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                let Some(sent) = self.prompts.remove(id) else {
                    return;
                };
                let words = string(&error, "message").unwrap_or_default();
                if steers && sent.thread == self.thread && words.contains("no active turn") {
                    // The answer ended while the message was on its way.
                    return self.deliver(id.to_owned(), sent, false);
                }
                if !self.working {
                    self.stopping = false;
                }
                let error = refused(&error);
                return match sent.purpose {
                    Purpose::Prompt(prompt) => self.emit(Event::PromptRefused { prompt, error }),
                    Purpose::Reply(request, _) | Purpose::Plan(request) => {
                        self.emit(Event::AnswerRefused { request, error });
                    }
                };
            }
        };
        let thread = self.prompts.get(id).map(|sent| sent.thread.clone());
        self.accepted(id);
        if thread.is_some_and(|thread| thread != self.thread) {
            return;
        }
        let turn = answer.get("turn").and_then(|turn| string(turn, "id"));
        match turn {
            Some(turn) if !steers => self.turn_started(&self.thread.clone(), turn),
            _ => {
                self.name();
                self.work();
            }
        }
    }

    /// Codex has the message.
    pub(super) fn accepted(&mut self, id: &str) {
        let Some(sent) = self.prompts.remove(id) else {
            return;
        };
        self.shown.insert(id.to_owned());
        let user = |message| Item::new(id, ItemKind::User(message), ItemState::Done);
        let place = self.place(&sent.thread);
        match sent.purpose {
            Purpose::Prompt(prompt) => {
                let item = place.map_or_else(
                    || user(sent.message.clone()),
                    |place| place.item(id, ItemKind::User(sent.message.clone()), ItemState::Done),
                );
                self.put(item);
                self.emit(Event::PromptAccepted(prompt));
            }
            Purpose::Reply(request, replies) => {
                let item = self.requests.get(&request).and_then(|asked| {
                    let place = self.place(&asked.thread)?;
                    Some(place.id(asked.item.as_ref()?))
                });
                if let Some(item) = item {
                    self.question_ends(&item, replies);
                }
                self.request_ended(&request);
            }
            Purpose::Plan(request) => {
                self.put(user(sent.message));
                self.request_ended(&request);
            }
        }
    }

    fn answered(&mut self, request: RequestId, answer: &Answer) {
        let refuse = |request, reason: Reason| Event::AnswerRefused {
            request,
            error: reason.into(),
        };
        let Some(asked) = self.requests.get(&request) else {
            return self.emit(refuse(request, Reason::Withdrawn));
        };
        let Some(response) = asked.respond(answer) else {
            return self.emit(refuse(request, Reason::Refused));
        };
        let thread = asked.thread.clone();
        let raw = asked.item.clone().unwrap_or_default();
        // A request of Codex has its number as the identifier.
        let number = || serde_json::from_str::<Value>(request.as_str()).unwrap_or_default();
        let message = match response {
            Response::Result(result) => json!({ "id": number(), "result": result }),
            Response::Error(why) => {
                json!({ "id": number(), "error": { "code": -32601, "message": why } })
            }
            Response::Nothing | Response::Plan(None) => return self.request_ended(&request),
            Response::Replies(replies) => {
                let text = asked
                    .questions()
                    .and_then(|questions| reply_text(questions, &replies));
                return match text {
                    Some(text) => {
                        let name = format!("{REPLY}{raw}");
                        if self.prompts.contains_key(&name) {
                            // One to another subagent, whose question has the
                            // same name.
                            return self.emit(refuse(request, Reason::Refused));
                        }
                        let purpose = Purpose::Reply(request, replies);
                        self.tell(name, thread, purpose, &text, None);
                    }
                    None => self.request_ended(&request),
                };
            }
            Response::Implement => {
                let change = self.settings.mode_change("default");
                return match new_id() {
                    Ok(id) => self.tell(id, thread, Purpose::Plan(request), IMPLEMENT, change),
                    Err(error) => self.emit(Event::AnswerRefused { request, error }),
                };
            }
            Response::Plan(Some(words)) => {
                return match new_id() {
                    Ok(id) => self.tell(id, thread, Purpose::Plan(request), &words, None),
                    Err(error) => self.emit(Event::AnswerRefused { request, error }),
                };
            }
        };
        if !self.link.write(&message) {
            return self.emit(refuse(request, Reason::Ended));
        }
        if let (Answer::Replies(replies), Some(place)) = (answer, self.place(&thread)) {
            let replies: Vec<Reply> = replies.clone();
            self.question_ends(&place.id(&raw), replies);
        }
        self.request_ended(&request);
    }

    /// Sends words of the user that are no message from the field.
    fn tell(
        &mut self,
        id: String,
        thread: String,
        purpose: Purpose,
        text: &str,
        change: Option<Value>,
    ) {
        let sent = Sent {
            purpose,
            message: UserMessage {
                text: text.into(),
                ..UserMessage::default()
            },
            thread,
            input: json!([{ "type": "text", "text": text }]),
            change,
        };
        self.deliver(id, sent, true);
    }

    fn set_option(&mut self, option: OptionKind, value: ValueId) {
        let (change, refused) = self.settings.changes(&[(option, value)]);
        if !refused.is_empty() || !matches!(self.phase, Phase::Open) {
            let error = Reason::Refused.into();
            return self.emit(Event::OptionRefused { option, error });
        }
        let mut params = change.clone();
        params.insert("threadId".to_owned(), self.thread.as_str().into());
        self.ask(
            "thread/settings/update",
            params.into(),
            Ours::Set {
                option,
                change: change.into(),
            },
        );
    }
}

/// The text with the paths that it refers to in place of their short names,
/// as Codex's own interface writes them.
fn named_paths(prompt: &Prompt) -> String {
    let mut text = prompt.text.as_str().to_owned();
    let mut mentions: Vec<_> = prompt.mentions.iter().collect();
    mentions.sort_by_key(|mention| std::cmp::Reverse(mention.at.start));
    for mention in mentions {
        if text.get(mention.at.clone()).is_none() {
            continue;
        }
        let path = mention.path.to_string_lossy();
        let path = if path.contains(char::is_whitespace) {
            format!("\"{path}\"")
        } else {
            path.into_owned()
        };
        text.replace_range(mention.at.clone(), &path);
    }
    text
}

/// A random name for a message, by which Codex's echo of it is known.
fn new_id() -> Result<String, ChatError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| ChatError::from(Reason::Refused))?;
    let mut id = "made-".to_owned();
    for byte in bytes {
        let _ = write!(id, "{byte:02x}");
    }
    Ok(id)
}
