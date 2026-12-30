//! A scripted service of OpenCode on this computer, and the user in front of
//! the conversation with it.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use made_chat::opencode::{open_instructed, Instruction};
use made_chat::*;
use serde_json::{json, Value};

pub const PASSWORD: &str = "MARKER-password-51c2";
pub const SESSION: &str = "ses_1";
pub const FOLDER: &str = if cfg!(windows) { "C:\\work" } else { "/work" };
/// The top of the Git project around it.
pub const TOP: &str = if cfg!(windows) { "C:\\" } else { "/" };

#[derive(Debug, Clone)]
pub struct Asked {
    pub method: String,
    /// Without the query.
    pub path: String,
    pub query: String,
    pub body: Value,
}

#[derive(Default)]
pub struct State {
    pub asked: Vec<Asked>,
    /// Answers for one address, before the usual ones.
    pub answers: HashMap<String, (u16, Value)>,
    /// Messages of each session, oldest first.
    pub messages: HashMap<String, Vec<Value>>,
    pub session: Value,
    /// The files that change back when messages are taken back.
    pub changes: Vec<Value>,
    pub active: Vec<String>,
    pub models: Vec<Value>,
    pub providers: Vec<Value>,
    pub commands: Vec<Value>,
    pub skills: Vec<Value>,
    pub permissions: Vec<Value>,
    pub forms: Vec<Value>,
    pub inbox: Vec<Value>,
    pub jobs: Vec<Value>,
    pub version: String,
    pub pid: u32,
    streams: Vec<TcpStream>,
    /// No stream is given until this is over.
    pub refuse_streams: usize,
    pub streams_begun: usize,
    /// Addresses whose next request gets no answer.
    pub hang_up: Vec<String>,
    /// Addresses that get no answer as long as they are here.
    pub held: Vec<String>,
    /// Requests of any kind, with or without the password.
    pub connections: usize,
}

#[derive(Clone)]
pub struct Server {
    state: Arc<Mutex<State>>,
    pub url: String,
}

pub fn model(id: &str, variants: &[&str]) -> Value {
    let variants: Vec<Value> = variants.iter().map(|id| json!({ "id": id })).collect();
    json!({ "id": id, "providerID": "acme", "name": id.to_uppercase(), "variants": variants })
}

impl Server {
    pub fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = State {
            session: json!({
                "id": SESSION, "title": "Rain", "location": { "directory": FOLDER },
            }),
            models: vec![model("big/one", &["low", "high"]), model("small", &[])],
            commands: vec![
                json!({ "name": "init", "description": "guided AGENTS.md setup" }),
                json!({
                    "name": "review",
                    "description": "review changes [commit|branch|pr], defaults to uncommitted",
                }),
                json!({
                    "name": "goal",
                    "description": "keep working until an objective is met [pause|resume|clear]",
                }),
                json!({
                    "name": "automation",
                    "description": "create an automation, or list, update, pause, resume and delete this project's automations",
                }),
            ],
            skills: vec![
                json!({
                    "id": "review", "name": "review", "description": "Review the result",
                    "path": "skill://review/SKILL.md", "content": "Review carefully.",
                }),
                json!({
                    "id": "pdf", "name": "pdf", "description": "PDF",
                    "path": "skill://pdf/SKILL.md", "content": "Read PDFs.",
                }),
            ],
            version: "2.6.7".into(),
            pid: std::process::id(),
            ..State::default()
        };
        let server = Self {
            state: Arc::new(Mutex::new(state)),
            url,
        };
        let accepting = server.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let server = accepting.clone();
                std::thread::spawn(move || server.serve(stream));
            }
        });
        server
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn serve(&self, mut stream: TcpStream) -> Option<()> {
        self.state().connections += 1;
        let mut input = BufReader::new(stream.try_clone().ok()?);
        let mut first = String::new();
        input.read_line(&mut first).ok()?;
        let mut words = first.split(' ');
        let method = words.next()?.to_owned();
        let (path, query) = {
            let address = words.next()?;
            let (path, query) = address.split_once('?').unwrap_or((address, ""));
            (path.to_owned(), query.to_owned())
        };
        let (mut length, mut authorized) = (0, false);
        loop {
            let mut line = String::new();
            input.read_line(&mut line).ok()?;
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(": ")?;
            match name {
                "Content-Length" => length = value.parse().ok()?,
                "Authorization" => {
                    use base64::Engine as _;
                    let known = base64::engine::general_purpose::STANDARD
                        .encode(format!("opencode:{PASSWORD}"));
                    authorized = value == format!("Basic {known}");
                }
                _ => {}
            }
        }
        let mut body = vec![0; length];
        input.read_exact(&mut body).ok()?;
        let asked = Asked {
            method,
            path,
            query,
            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
        };
        if !authorized {
            return respond(&mut stream, 401, &json!({ "message": "no" }));
        }
        if asked.path == "/api/event" {
            let mut state = self.state();
            if state.refuse_streams > 0 {
                state.refuse_streams -= 1;
                return None;
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                .ok()?;
            send_event(&mut stream, "evt_1", FOLDER, "server.connected", &json!({}));
            state.streams.push(stream);
            state.streams_begun += 1;
            return None;
        }
        let address = format!("{} {}", asked.method, asked.path);
        let hangs_up = {
            let mut state = self.state();
            let at = state.hang_up.iter().position(|one| *one == address);
            at.map(|at| state.hang_up.remove(at)).is_some()
        };
        if hangs_up {
            self.state().asked.push(asked);
            return None;
        }
        self.state().asked.push(asked.clone());
        while self.state().held.contains(&address) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (status, answer) = self.answer(&asked);
        respond(&mut stream, status, &answer)
    }

    fn answer(&self, asked: &Asked) -> (u16, Value) {
        let mut state = self.state();
        let path = asked.path.as_str();
        if let Some(answer) = state.answers.get(&format!("{} {path}", asked.method)) {
            return answer.clone();
        }
        let data = |data: Value| (200, json!({ "data": data }));
        if let Some(rest) = path.strip_prefix("/api/session/") {
            let (session, rest) = rest.split_once('/').unwrap_or((rest, ""));
            return match (asked.method.as_str(), rest) {
                ("GET", "") if session == "active" => {
                    let active = state.active.iter();
                    data(
                        active
                            .map(|id| (id.clone(), json!({ "type": "running" })))
                            .collect(),
                    )
                }
                ("GET", "") => data(state.session.clone()),
                ("GET", "message") => page(state.messages.get(session), &asked.query),
                ("GET", "permission") => data(of(&state.permissions, session)),
                ("GET", "form") => data(of(&state.forms, session)),
                ("GET", "inbox") => data(json!(state.inbox)),
                ("GET", _) if rest.starts_with("message/") => {
                    let id = &rest["message/".len()..];
                    let messages = state.messages.get(session);
                    match messages.and_then(|all| all.iter().find(|one| one["id"] == id)) {
                        Some(message) => data(message.clone()),
                        None => (404, json!({ "message": "no message" })),
                    }
                }
                ("POST", "prompt") => {
                    let mut payload = asked.body.clone();
                    let id = payload["id"].take();
                    payload.as_object_mut().unwrap().remove("id");
                    data(json!({ "id": id, "type": "user", "payload": payload }))
                }
                ("POST", "interrupt") => (200, json!({ "interrupted": true })),
                ("POST", "revert/stage") => {
                    let mut revert = json!({ "snapshot": "abc", "files": state.changes });
                    revert["messageID"] = asked.body["messageID"].clone();
                    state.session["revert"] = revert.clone();
                    data(revert)
                }
                ("DELETE", "revert") => {
                    state.session["revert"] = Value::Null;
                    (204, Value::Null)
                }
                ("POST", "fork") => data(json!({ "id": "ses_2", "parentID": null })),
                _ => (204, Value::Null),
            };
        }
        match path {
            "/api/info" => (200, json!({ "pid": state.pid, "version": state.version })),
            "/api/session" => {
                state.session["agent"] = asked.body["agent"].clone();
                data(json!({ "id": SESSION }))
            }
            "/api/model" => {
                let models = state.models.clone();
                (
                    200,
                    json!({ "location": { "directory": FOLDER }, "data": models }),
                )
            }
            "/api/location" => (
                200,
                json!({ "directory": FOLDER, "project": { "id": "p1", "directory": TOP } }),
            ),
            "/api/provider" => data(json!(state.providers)),
            "/api/model/default" => data(state.models.first().cloned().unwrap_or_default()),
            "/api/agent" => data(json!([
                { "id": "build", "name": "Build", "mode": "primary" },
                { "id": "plan", "name": "Plan", "mode": "primary" },
                { "id": "general", "name": "General", "mode": "subagent" },
            ])),
            "/api/command" => data(json!(state.commands.clone())),
            "/api/skill" => data(json!(state.skills.clone())),
            "/api/experimental/job" => data(json!(state.jobs)),
            _ if asked.method == "GET" => (404, json!({ "message": "nothing here" })),
            _ => (204, Value::Null),
        }
    }

    /// The service reports something of a session.
    pub fn says(&self, kind: &str, data: Value) {
        self.says_with_id("evt_1", kind, data);
    }

    /// The service reports something of a session with an event identifier.
    pub fn says_with_id(&self, id: &str, kind: &str, data: Value) {
        let mut data = data;
        if kind != "form.created" && data["sessionID"].is_null() {
            data["sessionID"] = SESSION.into();
        }
        for stream in &mut self.state().streams {
            send_event(stream, id, FOLDER, kind, &data);
        }
    }

    /// The service reports something of a folder.
    pub fn says_of(&self, folder: &str, kind: &str, data: Value) {
        for stream in &mut self.state().streams {
            send_event(stream, "evt_1", folder, kind, &data);
        }
    }

    /// Ends all streams, as when the service goes away.
    pub fn drop_streams(&self) {
        for stream in self.state().streams.drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub fn asked(&self, method: &str, path: &str) -> Vec<Asked> {
        let state = self.state();
        let all = state.asked.iter();
        all.filter(|asked| asked.method == method && asked.path == path)
            .cloned()
            .collect()
    }

    pub fn wait_for(&self, method: &str, path: &str) -> Asked {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(asked) = self.asked(method, path).pop() {
                return asked;
            }
            assert!(Instant::now() < until, "no {method} {path}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn of(all: &[Value], session: &str) -> Value {
    all.iter()
        .filter(|one| one["sessionID"] == session)
        .cloned()
        .collect()
}

fn page(messages: Option<&Vec<Value>>, query: &str) -> (u16, Value) {
    let messages = messages.cloned().unwrap_or_default();
    let value = |key: &str| {
        let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        pairs.find(|(name, _)| *name == key).map(|(_, value)| value)
    };
    let limit: usize = value("limit").unwrap().parse().unwrap();
    let end = value("cursor").map_or(messages.len(), |cursor| cursor.parse().unwrap());
    let begin = end.saturating_sub(limit);
    let data: Vec<Value> = messages[begin..end].iter().rev().cloned().collect();
    let next = (!data.is_empty()).then(|| begin.to_string());
    (200, json!({ "data": data, "cursor": { "next": next } }))
}

fn respond(stream: &mut TcpStream, status: u16, body: &Value) -> Option<()> {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let head = format!(
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(head.as_bytes()).ok()
}

fn send_event(stream: &mut TcpStream, id: &str, folder: &str, kind: &str, data: &Value) {
    let event = json!({
        "id": id, "type": kind, "location": { "directory": folder }, "data": data,
    });
    let text = format!(": heartbeat\n\ndata: {event}\n\n");
    let _ = write!(stream, "{:x}\r\n{text}\r\n", text.len());
}

/// The user in front of a conversation.
pub struct User {
    pub conversation: Conversation,
    pub connection: Option<Box<dyn Connection>>,
    pub events: Receiver<Event>,
    /// Every event so far.
    pub log: Vec<Event>,
    _state: tempfile::TempDir,
}

/// Records `url` as the running service, and gives the variable that leads to
/// it.
pub fn service_file(url: &str, version: &str) -> (tempfile::TempDir, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("opencode").join("service.json");
    std::fs::create_dir(file.parent().unwrap()).unwrap();
    let pid = std::process::id();
    let recorded = json!({ "url": url, "pid": pid, "password": PASSWORD, "version": version });
    std::fs::write(&file, recorded.to_string()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    (folder, file)
}

impl User {
    /// Opens a conversation; one that exists when `conversation` is given.
    pub fn open(server: &Server, conversation: Option<&str>) -> Self {
        Self::open_with(server, conversation, Vec::new())
    }

    pub fn open_with(
        server: &Server,
        conversation: Option<&str>,
        options: Vec<(OptionKind, ValueId)>,
    ) -> Self {
        let (state, open) = Self::opening(server, conversation, options);
        Self::from(open, state)
    }

    pub fn opening(
        server: &Server,
        conversation: Option<&str>,
        options: Vec<(OptionKind, ValueId)>,
    ) -> (tempfile::TempDir, Open) {
        let (state, _) = service_file(&server.url, "2.6.7");
        let open = Open {
            program: "no-such-program".into(),
            arguments: Vec::new(),
            folder: FOLDER.into(),
            environment: vec![
                ("XDG_STATE_HOME".into(), state.path().into()),
                ("XDG_CONFIG_HOME".into(), state.path().join("config").into()),
            ],
            conversation: conversation.map(Into::into),
            branch: None,
            options,
        };
        (state, open)
    }

    /// Opens a conversation whose agent gets `instructions`.
    pub fn instructing(
        server: &Server,
        conversation: Option<&str>,
        instructions: Vec<Instruction>,
    ) -> Self {
        let (state, open) = Self::opening(server, conversation, Vec::new());
        Self::from_instructed(open, state, instructions)
    }

    pub fn from(open: Open, state: tempfile::TempDir) -> Self {
        Self::from_instructed(open, state, Vec::new())
    }

    fn from_instructed(
        open: Open,
        state: tempfile::TempDir,
        instructions: Vec<Instruction>,
    ) -> Self {
        let (sender, events) = channel();
        let waker: Waker = Arc::new(|_| {});
        let connection = open_instructed(open, instructions, sender, waker).unwrap();
        Self {
            conversation: Conversation::new(),
            connection: Some(connection),
            events,
            log: Vec::new(),
            _state: state,
        }
    }

    /// Takes events until `done`.
    pub fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        self.until_within(what, Duration::from_secs(10), done);
    }

    pub fn until_within(&mut self, what: &str, limit: Duration, done: impl Fn(&Self) -> bool) {
        let until = Instant::now() + limit;
        while !done(self) {
            let left = until.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(event) => {
                    self.log.push(event.clone());
                    self.conversation.apply(event);
                }
                Err(_) => panic!(
                    "waited for {what}; {:?}, last {:#?}",
                    self.conversation.activity(),
                    self.log.iter().rev().take(12).collect::<Vec<_>>()
                ),
            }
        }
    }

    pub fn until_idle(&mut self) -> Outcome {
        self.until("the end of the answer", |user| {
            matches!(user.conversation.activity(), Activity::Idle(_))
        });
        match self.conversation.activity() {
            Activity::Idle(outcome) => *outcome,
            _ => unreachable!(),
        }
    }

    pub fn until_ended(&mut self) -> ChatError {
        self.until("the end", |user| {
            matches!(user.conversation.activity(), Activity::Ended(_))
        });
        match self.conversation.activity() {
            Activity::Ended(error) => error.clone(),
            _ => unreachable!(),
        }
    }

    /// Takes what has arrived within a moment.
    pub fn settle(&mut self) {
        while let Ok(event) = self.events.recv_timeout(Duration::from_millis(150)) {
            self.log.push(event.clone());
            self.conversation.apply(event);
        }
    }

    pub fn act(&mut self, action: Action) {
        let connection = self.connection.as_deref().unwrap();
        self.conversation.dispatch(connection, action);
    }

    pub fn write(&mut self, prompt: Prompt) -> PromptId {
        let id = self.conversation.enqueue(prompt);
        let action = self.conversation.prompt_now(id).expect("can send");
        self.act(action);
        id
    }

    pub fn say(&mut self, text: &str) -> PromptId {
        self.write(Prompt {
            text: text.into(),
            ..Prompt::default()
        })
    }

    pub fn answer(&mut self, answer: Answer) {
        let ticket = self.conversation.requests()[0].ticket();
        let action = self.conversation.answer(ticket, answer).unwrap();
        self.act(action);
    }

    pub fn choose(&mut self, choice: &str) {
        self.answer(Answer::Choice {
            choice: choice.into(),
            reason: None,
        });
    }

    /// One line for each item.
    pub fn lines(&self) -> Vec<String> {
        self.lines_of(None)
    }

    pub fn lines_of(&self, task: Option<&TaskId>) -> Vec<String> {
        let items = self.conversation.items(task).iter();
        items
            .map(|item| format!("{} {:?}", line(&item.kind), item.state))
            .collect()
    }

    pub fn count(&self, matches: impl Fn(&Event) -> bool) -> usize {
        self.log.iter().filter(|event| matches(event)).count()
    }
}

fn line(kind: &ItemKind) -> String {
    match kind {
        ItemKind::User(message) => format!("user: {}", message.text.as_str()),
        ItemKind::Answer(answer) => format!("answer: {}", answer.text.as_str()),
        ItemKind::Thinking(thinking) => format!("thinking: {}", thinking.text.as_str()),
        ItemKind::Tool(tool) => format!("tool: {}", tool_line(&tool.what)),
        ItemKind::Question(record) => format!("question: {}", record.questions.len()),
        ItemKind::Notice(notice) => format!("{:?}: {}", notice.kind, notice.text.as_str()),
        ItemKind::Unknown(unknown) => format!("unknown: {}", unknown.name.as_str()),
        ItemKind::Plan(_) => "plan".into(),
    }
}

fn tool_line(tool: &ToolUse) -> String {
    match tool {
        ToolUse::Command { command, .. } => format!("$ {}", command.as_str()),
        ToolUse::Read(path) => format!("read {}", name(path)),
        ToolUse::Edit(paths) => {
            format!(
                "edit {}",
                paths.iter().map(name).collect::<Vec<_>>().join(" ")
            )
        }
        ToolUse::Search { pattern, .. } => format!("search {}", pattern.as_str()),
        ToolUse::Fetch(address) => format!("fetch {}", address.as_str()),
        ToolUse::Delegate(what) => format!("delegate {}", what.as_str()),
        ToolUse::Skill(skill) => format!("skill {}", skill.as_str()),
        ToolUse::Other(other) => format!("other {}", other.as_str()),
        ToolUse::List(path) => format!("list {}", name(path)),
        ToolUse::WebSearch(query) => format!("web {}", query.as_str()),
    }
}

fn name(path: &FilePath) -> String {
    let name = path.as_path().file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}
