//! What the user asks for, handed to the service.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde_json::{json, Value};

use super::ask::{self, Send as Reply};
use super::content::{self, str_of};
use super::http::{escape, HttpError};
use super::settings::{self, Chosen};
use super::worker::{Halt, Input, Step, Worker};
use crate::{
    Action, Activity, Answer, ChatError, Effect, Event, ImageSource, Item, ItemKind, ItemState,
    OptionKind, Outcome, Permission, Preview, Prompt, PromptId, Reason, Request, RequestId,
    RequestKind, TaskId, TaskKind, TaskState, UserMessage, ValueId,
};

/// How long after it ran a command's message may appear.
const COMMAND: Duration = Duration::from_secs(2);
/// How long after it one with the typed words may still come, when another
/// message is there.
const BETTER: Duration = Duration::from_secs(1);

/// A message or command that the agent has not taken yet.
pub(super) struct Sent {
    prompt: PromptId,
    /// The session of the subagent that it is for.
    to: Option<String>,
    /// The service's identifier of the message. A command's is known once its
    /// message appears.
    message: Option<String>,
    how: How,
}

enum How {
    /// With what is sent again when the connection was lost before the service
    /// said that it has it. The identifier makes sure it arrives once.
    Message { body: Value, arrived: bool },
    /// The service turns it into a message with other words, or into none.
    Command(UserMessage),
    /// A skill without further words.
    Skill(UserMessage),
}

impl Worker {
    pub(super) fn act(&mut self, action: Action) -> Step {
        match action {
            Action::Prompt { id, prompt } => self.prompt(id, prompt, None),
            Action::PromptTask { task, id, prompt } => self.prompt(id, prompt, Some(task)),
            Action::Answer { request, answer } => self.answer(request, &answer),
            Action::Stop => self.stop(),
            Action::SetOption { option, value } => self.set_option(option, &value),
            Action::StopTask(task) => self.stop_task(&task),
            Action::LookBack => {
                self.look_back();
                Ok(())
            }
            Action::LoadOlder { parent } => self.load_older(parent),
            Action::Follow { task, open } => self.follow(task, open),
            Action::ListPoints => self.list_points(),
            // It says which files only once it has done it.
            Action::Preview { point } => {
                let preview = Ok(Preview::default());
                self.emit(Event::Preview { point, preview });
                Ok(())
            }
            Action::TakeBack { point, .. } => self.take_back(point),
            Action::Restore => self.restore(),
            Action::Branch { before, .. } => self.branch(before),
            Action::ListServers => {
                self.servers.ask();
                Ok(())
            }
            Action::SwitchServer { server, on } => self.connect_server(server, on),
            Action::ReconnectServer(server) => self.connect_server(server, true),
        }
    }

    /// Asks the service for something in the conversation.
    pub(super) fn post(
        &self,
        method: &str,
        rest: &str,
        body: Option<&Value>,
    ) -> Result<Value, HttpError> {
        let (Some(client), Some(session)) = (&self.client, &self.session) else {
            return Err(HttpError::Lost);
        };
        client.request(method, &Self::session_path(session, rest), body)
    }

    // Messages.

    fn prompt(&mut self, id: PromptId, prompt: Prompt, task: Option<TaskId>) -> Step {
        if let Some(task) = &task {
            let known = self.tasks.get(task).map(|known| known.task.takes_messages);
            if known != Some(true) || prompt.command.is_some() {
                let error = Reason::Refused.into();
                self.emit(Event::PromptRefused { prompt: id, error });
                return Ok(());
            }
        }
        let mut files = Vec::new();
        for mention in &prompt.mentions {
            let path = mention.path.as_path();
            let Ok(uri) = url::Url::from_file_path(path) else {
                continue;
            };
            let name = path.file_name().unwrap_or(path.as_os_str());
            let mut file = json!({ "uri": uri.as_str(), "name": name.to_string_lossy() });
            if let Some(at) = content::mention(&prompt.text, mention.at.clone()) {
                file["mention"] = at;
            }
            files.push(file);
        }
        for image in &prompt.images {
            let Some(uri) = address(&image.source) else {
                // Without it the message says something else.
                let error = Reason::Refused.into();
                self.emit(Event::PromptRefused { prompt: id, error });
                return Ok(());
            };
            let mut file = json!({ "uri": uri });
            if let Some(name) = &image.name {
                file["name"] = name.as_str().into();
            }
            files.push(file);
        }
        if let Err(error) = self.begin_session()? {
            self.emit(Event::PromptRefused { prompt: id, error });
            return Ok(());
        }

        let mut body = json!({ "text": prompt.text.as_str(), "delivery": "steer" });
        if !files.is_empty() {
            body["files"] = files.into();
        }
        let typed = UserMessage {
            text: prompt.text.clone(),
            command: prompt.command.clone(),
            mentions: prompt.mentions,
            images: prompt.images,
        };
        match prompt.command.as_ref().map(settings::chosen) {
            None => {}
            Some(None) => {
                let error = Reason::Refused.into();
                self.emit(Event::PromptRefused { prompt: id, error });
                return Ok(());
            }
            Some(Some(Chosen::Builtin(builtin))) => {
                return self.use_builtin(id, typed, builtin);
            }
            Some(Some(Chosen::Command(name))) => {
                body["name"] = name.into();
                return self.run_command(id, typed, body);
            }
            Some(Some(Chosen::Skill(skill))) => {
                let words = !prompt.text.trim().is_empty() || !body["files"].is_null();
                if !words {
                    return self.use_skill(id, typed, skill);
                }
                body["skills"] = json!([{ "id": skill }]);
            }
        }
        let message = message_id();
        body["id"] = message.as_str().into();
        self.sent.push(Sent {
            prompt: id,
            to: task.map(|task| task.as_str().to_owned()),
            message: Some(message),
            how: How::Message {
                body,
                arrived: false,
            },
        });
        self.resend()
    }

    /// Runs one of OpenCode's own commands that its service does not list.
    fn use_builtin(
        &mut self,
        id: PromptId,
        typed: UserMessage,
        builtin: settings::Builtin,
    ) -> Step {
        let Some(session) = self.session.clone() else {
            self.refuse_prompt(id, Reason::NotStarted.into());
            return Ok(());
        };
        if !typed.mentions.is_empty() || !typed.images.is_empty() {
            let error =
                ChatError::with_detail(Reason::Refused, "This command takes no attachments.");
            self.refuse_prompt(id, error);
            return Ok(());
        }
        let (method, path, body, answers_at_once) = match builtin {
            settings::Builtin::Compact => {
                if !typed.text.trim().is_empty() {
                    let error = ChatError::with_detail(
                        Reason::Refused,
                        "This command takes no words after it.",
                    );
                    self.refuse_prompt(id, error);
                    return Ok(());
                }
                (
                    "POST",
                    Self::session_path(&session, "/compact"),
                    json!({ "id": message_id(), "delivery": "steer" }),
                    false,
                )
            }
            settings::Builtin::Rename => {
                let title = typed.text.trim();
                if title.is_empty() {
                    let error =
                        ChatError::with_detail(Reason::Refused, "Write a name after /rename.");
                    self.refuse_prompt(id, error);
                    return Ok(());
                }
                (
                    "PATCH",
                    Self::session_path(&session, ""),
                    json!({ "title": title }),
                    true,
                )
            }
        };
        match self.client()?.request(method, &path, Some(&body)) {
            Ok(_) => {
                let item = format!("command/{}", id.number());
                let item = Item::new(item, ItemKind::User(typed), ItemState::Done);
                self.show(&session, item);
                self.emit(Event::PromptAccepted(id));
                if answers_at_once && !self.is_running(&session) {
                    self.outcome = Outcome::Completed;
                    self.activity(Activity::Idle(Outcome::Completed));
                }
                Ok(())
            }
            Err(HttpError::Lost) => {
                self.refuse_prompt(id, Reason::Ended.into());
                Err(Halt::Lost)
            }
            Err(error) => {
                self.refuse_prompt(id, Self::refused(&error));
                Ok(())
            }
        }
    }

    /// Sends the messages that the service may not have.
    pub(super) fn resend(&mut self) -> Step {
        for index in 0..self.sent.len() {
            let Some(sent) = self.sent.get(index) else {
                break;
            };
            let How::Message { body, arrived } = &sent.how else {
                continue;
            };
            let id = sent.message.clone().unwrap_or_default();
            if *arrived {
                continue;
            }
            let taken = match &sent.to {
                None => self.post("POST", "/prompt", Some(body)),
                Some(to) => self.client.as_ref().ok_or(HttpError::Lost).and_then(|it| {
                    it.request("POST", &Self::session_path(to, "/prompt"), Some(body))
                }),
            };
            match taken {
                Ok(mut taken) => {
                    self.inbox.insert(id, taken["data"].take());
                    if let Some(sent) = self.sent.get_mut(index) {
                        if let How::Message { arrived, .. } = &mut sent.how {
                            *arrived = true;
                        }
                    }
                }
                // It is sent again when the service is back.
                Err(HttpError::Lost) => return Err(Halt::Lost),
                Err(error) => {
                    self.refuse_sent(&id, Self::refused(&error));
                    return self.resend();
                }
            }
        }
        Ok(())
    }

    /// The service makes a session only for a conversation that has begun, so
    /// that opening a tab leaves no empty one behind.
    fn begin_session(&mut self) -> Step<Result<(), ChatError>> {
        if self.session.is_some() {
            return Ok(Ok(()));
        }
        let mut body = json!({ "location": { "directory": self.folder.to_string_lossy() } });
        if let Some(agent) = &self.used.agent {
            body["agent"] = agent.as_str().into();
        }
        if !self.used.model.is_null() {
            body["model"] = self.used.model.clone();
        }
        let made = self.client()?.request("POST", "/api/session", Some(&body));
        let session = match &made {
            Ok(made) => str_of(&made["data"], "id"),
            Err(HttpError::Lost) => {
                // Whether it was made is not known. An empty one does no harm.
                return Ok(Err(Reason::Ended.into()));
            }
            Err(error) => return Ok(Err(Self::refused(error))),
        };
        let Some(session) = session.map(str::to_owned) else {
            return Ok(Err(Reason::Protocol.into()));
        };
        let talk = self.talks.entry(session.clone()).or_default();
        talk.shown = true;
        self.session = Some(session.clone());
        self.loaded = true;
        self.emit(Event::Identity(session.into()));
        self.instruct();
        Ok(Ok(()))
    }

    /// Runs a command on a thread of its own: one may take long before it
    /// makes its message.
    fn run_command(&mut self, id: PromptId, typed: UserMessage, body: Value) -> Step {
        let path = Self::session_path(self.session.as_deref().unwrap_or_default(), "/command");
        let client = self.client()?.clone();
        let inputs = self.sender.clone();
        let waits = |sent: &Sent| matches!(sent.how, How::Command(_)) && sent.message.is_none();
        if !self.sent.iter().any(waits) {
            self.strange.clear();
        }
        self.sent.push(Sent {
            prompt: id,
            to: None,
            message: None,
            how: How::Command(typed),
        });
        let run = std::thread::Builder::new()
            .name("opencode-command".into())
            .spawn(move || {
                let limit = Duration::from_secs(600);
                let ran = client.request_within(limit, "POST", &path, Some(&body));
                let _ = inputs.send(Input::CommandRan(id, ran));
            });
        if run.is_err() {
            self.refuse_prompt(id, Reason::Refused.into());
        }
        Ok(())
    }

    /// A command has run. The service may take a moment to put its message in
    /// line.
    pub(super) fn command_ran(&mut self, id: PromptId, result: Result<Value, HttpError>) {
        let waits = |sent: &Sent| sent.prompt == id && sent.message.is_none();
        if !self.sent.iter().any(waits) {
            return;
        }
        match result {
            Ok(_) => {
                let rest = if self.strange.is_empty() {
                    COMMAND
                } else {
                    BETTER
                };
                self.commands_due.push((Instant::now() + rest, id));
            }
            Err(error) => self.refuse_prompt(id, Self::refused(&error)),
        }
    }

    /// Ends a command that has run. It became the oldest message that nobody
    /// here sent: its template may leave the typed words out. Without one it
    /// made none, as one that only shows something in OpenCode's own interface.
    pub(super) fn end_command(&mut self, id: PromptId) -> Step {
        let waits = |sent: &Sent| sent.prompt == id && sent.message.is_none();
        let Some(index) = self.sent.iter().position(waits) else {
            return Ok(());
        };
        let session = self.session.clone().unwrap_or_default();
        if !self.strange.is_empty() {
            let message = self.strange.remove(0);
            self.is_command(index, &message);
            if self.inbox.contains_key(&message) {
                return Ok(());
            }
            // It was shown already, in the words of the template.
            self.reread(&session, &message)?;
            if self.sent.iter().any(|sent| sent.prompt == id) {
                self.sent.retain(|sent| sent.prompt != id);
                self.emit(Event::PromptAccepted(id));
            }
            // Its answer may have ended before this, as one that failed.
            if !self.is_running(&session) {
                self.activity(Activity::Idle(self.outcome));
            }
            return Ok(());
        }
        if let How::Command(typed) = self.sent.remove(index).how {
            let item = format!("command/{}", id.number());
            let item = Item::new(item, ItemKind::User(typed), ItemState::Done);
            self.show(&session, item);
            self.emit(Event::PromptAccepted(id));
            if !self.is_running(&session) {
                self.outcome = Outcome::Completed;
                self.activity(Activity::Idle(Outcome::Completed));
            }
        }
        Ok(())
    }

    /// The command at `index` has become this message.
    fn is_command(&mut self, index: usize, message: &str) {
        if let Some(sent) = self.sent.get_mut(index) {
            sent.message = Some(message.to_owned());
            if let How::Command(typed) = &sent.how {
                self.typed.insert(message.to_owned(), typed.clone());
            }
        }
        let waits = |sent: &Sent| matches!(sent.how, How::Command(_)) && sent.message.is_none();
        if !self.sent.iter().any(waits) {
            self.strange.clear();
        }
    }

    fn use_skill(&mut self, id: PromptId, typed: UserMessage, skill: &str) -> Step {
        let session = self.session.clone().unwrap_or_default();
        let path = format!("/api/experimental/session/{}/skill", escape(&session));
        self.sent.push(Sent {
            prompt: id,
            to: None,
            message: None,
            how: How::Skill(typed),
        });
        let body = json!({ "id": skill });
        match self.client()?.request("POST", &path, Some(&body)) {
            Ok(_) => Ok(()),
            Err(error) => {
                self.refuse_prompt(id, Self::refused(&error));
                match error {
                    HttpError::Lost => Err(Halt::Lost),
                    _ => Ok(()),
                }
            }
        }
    }

    /// A message of the user appeared. When it is not one that was sent from
    /// here, it is what the oldest command has become that it can be of.
    /// Others come from other windows. Most commands put the words after them
    /// into their message, see [`Self::end_command`] for the rest; of one
    /// without any, nothing tells it apart.
    pub(super) fn found_message(&mut self, id: &str, text: &str) {
        if self
            .sent
            .iter()
            .any(|sent| sent.message.as_deref() == Some(id))
        {
            return;
        }
        let fits = |sent: &Sent, has_words: bool| match &sent.how {
            How::Command(typed) if sent.message.is_none() => {
                let mut words = typed.text.split_whitespace().peekable();
                words.peek().is_some() == has_words
                    && words.all(|word| text.contains(word.trim_matches(['"', '\''])))
            }
            _ => false,
        };
        let command = [true, false]
            .into_iter()
            .find_map(|has_words| self.sent.iter().position(|sent| fits(sent, has_words)));
        if let Some(index) = command {
            self.is_command(index, id);
            return;
        }
        let waits = |sent: &Sent| matches!(sent.how, How::Command(_)) && sent.message.is_none();
        if self.sent.iter().any(waits) {
            self.strange.push(id.to_owned());
            let soon = Instant::now() + BETTER;
            for (due, _) in &mut self.commands_due {
                *due = soon.min(*due);
            }
        } else {
            self.strange.clear();
        }
    }

    /// Says that the agent has taken a message that was just reported, if it
    /// was sent from here.
    pub(super) fn accept_known(&mut self, message: &Value) -> bool {
        let id = str_of(message, "id");
        let skill = message["type"] == "skill";
        let index = self.sent.iter().position(|sent| match &sent.how {
            How::Skill(typed) => {
                skill && typed.command == str_of(message, "skill").map(settings::skill_id)
            }
            _ => sent.message.is_some() && sent.message.as_deref() == id,
        });
        let Some(index) = index else {
            return false;
        };
        let sent = self.sent.remove(index);
        self.emit(Event::PromptAccepted(sent.prompt));
        true
    }

    pub(super) fn refuse_sent(&mut self, message: &str, error: ChatError) {
        let sent = self
            .sent
            .iter()
            .find(|sent| sent.message.as_deref() == Some(message));
        if let Some(prompt) = sent.map(|sent| sent.prompt) {
            self.refuse_prompt(prompt, error);
        }
    }

    fn refuse_prompt(&mut self, prompt: PromptId, error: ChatError) {
        self.sent.retain(|sent| sent.prompt != prompt);
        self.emit(Event::PromptRefused { prompt, error });
    }

    /// Takes messages for lost that the service neither has waiting nor had
    /// among those that were read.
    pub(super) fn drop_lost(&mut self) {
        // What a subagent has waiting was not asked for: it has the message.
        let (told, sent): (Vec<Sent>, _) =
            std::mem::take(&mut self.sent)
                .into_iter()
                .partition(|sent| {
                    sent.to.is_some() && matches!(sent.how, How::Message { arrived: true, .. })
                });
        self.sent = sent;
        for sent in told {
            self.emit(Event::PromptAccepted(sent.prompt));
        }
        let lost: Vec<PromptId> = self
            .sent
            .iter()
            .filter(|sent| match (&sent.how, &sent.message) {
                (How::Message { arrived, .. }, Some(id)) => {
                    *arrived && !self.inbox.contains_key(id)
                }
                (How::Command(_), Some(id)) => !self.inbox.contains_key(id),
                // Its own thread says how it went.
                (How::Command(_), None) => false,
                _ => true,
            })
            .map(|sent| sent.prompt)
            .collect();
        for prompt in lost {
            self.refuse_prompt(prompt, Reason::Ended.into());
        }
    }

    /// Stops the answer, and takes back the messages that wait for its next
    /// step: the service would begin another answer for them.
    fn stop(&mut self) -> Step {
        if self.session.is_none() {
            return Ok(());
        }
        if let Err(HttpError::Lost) = self.post("POST", "/interrupt", None) {
            return Err(Halt::Lost);
        }
        // A command that has run may have its message in line already. With
        // more messages than commands one is of another window, and stays.
        let without = |id: &PromptId| {
            let mut sent = self.sent.iter();
            sent.any(|sent| sent.prompt == *id && sent.message.is_none())
        };
        let commands: Vec<PromptId> = self
            .commands_due
            .iter()
            .map(|(_, id)| *id)
            .filter(without)
            .collect();
        if self.strange.len() <= commands.len() {
            for command in commands {
                if self.strange.is_empty() {
                    break;
                }
                self.commands_due.retain(|(_, id)| *id != command);
                self.end_command(command)?;
            }
        }
        let waiting: Vec<String> = self
            .sent
            .iter()
            .filter(|sent| sent.to.is_none())
            .filter_map(|sent| sent.message.clone())
            .collect();
        for message in waiting {
            // One that the agent has is not there any more, and the events say
            // what became of each.
            let path = format!("/inbox/{}", escape(&message));
            if let Err(HttpError::Lost) = self.post("DELETE", &path, None) {
                return Err(Halt::Lost);
            }
        }
        Ok(())
    }

    // Requests.

    fn answer(&mut self, id: RequestId, answer: &Answer) -> Step {
        let Some(waiting) = self.requests.get(&id) else {
            // It ended while the answer was on its way, and that was said.
            return Ok(());
        };
        let sent = offers(&waiting.request, answer)
            .then(|| ask::answer(&waiting.asked, answer))
            .flatten();
        let Some(sent) = sent else {
            return self.refuse_answer(id, Reason::Refused.into());
        };
        let kind = if waiting.form { "form" } else { "permission" };
        let path = Self::session_path(
            &waiting.session,
            &format!("/{kind}/{}", escape(id.as_str())),
        );
        let client = self.client()?;
        let result = match &sent {
            Reply::Post(body) => client.request("POST", &format!("{path}/reply"), Some(body)),
            Reply::Cancel(why) => {
                client.request("DELETE", &format!("{path}?message={}", escape(why)), None)
            }
        };
        match result {
            Ok(_) => {
                let given = match &sent {
                    Reply::Post(body) => &body["answer"],
                    Reply::Cancel(_) => &Value::Null,
                };
                self.show_answer(Some(id.as_str()), given);
                self.end_request(Some(id.as_str()));
                Ok(())
            }
            Err(error) if matches!(error.status(), Some(404 | 409)) => {
                self.end_request(Some(id.as_str()));
                Ok(())
            }
            Err(HttpError::Lost) => {
                self.refuse_answer(id, Reason::Ended.into())?;
                Err(Halt::Lost)
            }
            Err(error) => self.refuse_answer(id, Self::refused(&error)),
        }
    }

    fn refuse_answer(&mut self, request: RequestId, error: ChatError) -> Step {
        self.pending.add(&request);
        self.emit(Event::AnswerRefused { request, error });
        Ok(())
    }

    // Settings.

    fn set_option(&mut self, option: OptionKind, value: &ValueId) -> Step {
        let error = match self.offer.change(&self.used, option, value.as_str()) {
            None => Reason::Refused.into(),
            Some(used) => {
                let sent = match (self.session.is_some(), option) {
                    // The session is made with it.
                    (false, _) => Ok(Value::Null),
                    (true, OptionKind::Mode) => {
                        let body = json!({ "agent": used.agent });
                        self.post("POST", "/agent", Some(&body))
                    }
                    (true, _) => {
                        let body = json!({ "model": used.model });
                        self.post("POST", "/model", Some(&body))
                    }
                };
                match sent {
                    Ok(_) => {
                        self.used = used;
                        self.tell_settings(false);
                        return Ok(());
                    }
                    Err(HttpError::Lost) => {
                        let error = Reason::Ended.into();
                        self.emit(Event::OptionRefused { option, error });
                        return Err(Halt::Lost);
                    }
                    Err(error) => Self::refused(&error),
                }
            }
        };
        self.emit(Event::OptionRefused { option, error });
        Ok(())
    }

    /// Sets a value that was in use before, unless it is.
    pub(super) fn keep_option(&mut self, option: OptionKind, value: ValueId) -> Step {
        let options = self.offer.options(&self.used);
        let current = options.iter().find(|known| known.kind == option);
        if current.is_some_and(|known| known.current.as_ref() == Some(&value)) {
            return Ok(());
        }
        self.set_option(option, &value)
    }

    // Tasks.

    fn follow(&mut self, task: TaskId, open: bool) -> Step {
        if open {
            self.followed.insert(task.clone());
            return self.show_task(&task);
        }
        self.followed.remove(&task);
        if let Some(talk) = self.talks.get_mut(task.as_str()) {
            talk.shown = false;
        }
        Ok(())
    }

    fn stop_task(&mut self, task: &TaskId) -> Step {
        let Some(known) = self.tasks.get(task) else {
            return Ok(());
        };
        if known.task.state != TaskState::Running {
            return Ok(());
        }
        let subagent = known.task.kind == TaskKind::Subagent;
        let path = format!("/api/experimental/job/{}/cancel", escape(task.as_str()));
        let client = self.client()?;
        match client.request("POST", &path, None) {
            Err(HttpError::Lost) => Err(Halt::Lost),
            Err(_) if subagent => {
                let path = Self::session_path(task.as_str(), "/interrupt");
                match client.request("POST", &path, None) {
                    Err(HttpError::Lost) => Err(Halt::Lost),
                    _ => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }
}

/// Whether the request offers this answer. Content that is not complete or not
/// understood is never approved, whoever asks for it.
fn offers(request: &Request, answer: &Answer) -> bool {
    match (&request.kind, answer) {
        (RequestKind::Questions(_), Answer::Replies(_) | Answer::Skip) => true,
        (RequestKind::Permission(Permission { incomplete, .. }), Answer::Choice { choice, .. }) => {
            let offered = request.choices().find(|offered| offered.id == *choice);
            offered.is_some_and(|offered| incomplete.is_none() || offered.effect != Effect::Allow)
        }
        (RequestKind::Unknown { choices, .. }, Answer::Choice { choice, .. }) => choices
            .iter()
            .any(|offered| offered.id == *choice && offered.effect != Effect::Allow),
        _ => false,
    }
}

/// Where the service finds an image. `None` for one that is not there.
fn address(image: &ImageSource) -> Option<String> {
    match image {
        ImageSource::Data { media_type, bytes } => {
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            Some(format!("data:{};base64,{data}", media_type.as_str()))
        }
        ImageSource::File(path) => {
            made_platform::open_regular_nonblocking(path).ok()?;
            url::Url::from_file_path(path.as_path())
                .ok()
                .map(Into::into)
        }
        ImageSource::Remote(_) | ImageSource::Missing => None,
    }
}

/// An identifier as OpenCode makes them: it sorts by time.
fn message_id() -> String {
    const LETTERS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_millis() as u64);
    let mut random = [0; 14];
    // Without it the time still tells messages apart.
    let _ = getrandom::fill(&mut random);
    let end: String = random
        .iter()
        .map(|byte| char::from(LETTERS[usize::from(*byte) % LETTERS.len()]))
        .collect();
    format!("msg_{:012x}{end}", (now << 12) & 0xffff_ffff_ffff)
}
