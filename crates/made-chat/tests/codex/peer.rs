//! Codex on the other side: its program or its shared server, saying what the
//! test wants. No content here comes from a real conversation.

use std::cell::Cell;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use made_chat::*;
use serde_json::{json, Value};

pub const LIMIT: Duration = Duration::from_secs(20);
pub const THREAD: &str = "01a0-thread";

pub enum Peer {
    Program {
        says: TcpStream,
        hears: BufReader<TcpStream>,
    },
    #[cfg(unix)]
    Server(Box<tungstenite::WebSocket<std::os::unix::net::UnixStream>>),
}

impl Peer {
    pub fn say(&mut self, message: &Value) {
        self.say_as_written(&message.to_string());
    }

    pub fn say_as_written(&mut self, message: &str) {
        match self {
            Self::Program { says, .. } => writeln!(says, "{message}").unwrap(),
            #[cfg(unix)]
            Self::Server(socket) => socket.send(tungstenite::Message::text(message)).unwrap(),
        }
    }

    /// The next message; `None` at the end.
    pub fn hear(&mut self) -> Option<Value> {
        match self {
            Self::Program { hears, .. } => {
                let mut line = String::new();
                hears.read_line(&mut line).unwrap();
                let message: Value = serde_json::from_str(&line).ok()?;
                (message != "end of input").then_some(message)
            }
            #[cfg(unix)]
            Self::Server(socket) => loop {
                match socket.read() {
                    Ok(tungstenite::Message::Text(text)) => {
                        return serde_json::from_str(&text).ok()
                    }
                    Ok(tungstenite::Message::Close(_)) | Err(_) => return None,
                    Ok(_) => {}
                }
            },
        }
    }

    pub fn order(&mut self, order: &str) {
        match self {
            Self::Program { says, .. } => writeln!(says, "!{order}").unwrap(),
            #[cfg(unix)]
            Self::Server(_) => panic!("the server takes no orders"),
        }
    }
}

/// A tab with Codex on the other side.
pub struct Chat {
    pub conversation: Conversation,
    pub connection: Option<Box<dyn Connection>>,
    pub events: Receiver<Event>,
    /// All events so far.
    pub seen: Vec<Event>,
    pub home: tempfile::TempDir,
    pub peer: Peer,
    pub start: Value,
    pub turns: Cell<u32>,
    /// The last question about the servers.
    pub servers: Option<Value>,
}

pub fn open_in(home: &Path, port: u16) -> Open {
    let folder = home.join("work");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(home.join("codex")).unwrap();
    Open {
        program: env!("CARGO_BIN_EXE_made-chat-scripted-agent").into(),
        arguments: vec!["-c".into(), "made=1".into()],
        folder,
        environment: vec![
            ("MADE_TEST_PORT".into(), port.to_string().into()),
            ("CODEX_HOME".into(), home.join("codex").into()),
        ],
        conversation: None,
        branch: None,
        options: Vec::new(),
    }
}

/// The settings in the answer that opens a conversation.
pub fn settings() -> Value {
    json!({
        "model": "big-1", "modelProvider": "openai", "cwd": "/work", "reasoningEffort": "low",
        "approvalPolicy": "on-request", "approvalsReviewer": "user",
        "sandbox": { "type": "workspaceWrite", "writableRoots": ["/more"], "networkAccess": false },
    })
}

impl Chat {
    /// The program has started and said nothing yet.
    pub fn start(change: impl FnOnce(&mut Open)) -> Self {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut open = open_in(home.path(), listener.local_addr().unwrap().port());
        change(&mut open);
        let (sender, events) = channel();
        let connection = codex::open(open, sender, Arc::new(|_| {})).unwrap();
        let mut chat = Self::with(home, connection, events, Self::accept(&listener));
        chat.start = chat.hear();
        chat
    }

    pub fn accept(listener: &TcpListener) -> Peer {
        let (says, _) = listener.accept().unwrap();
        says.set_read_timeout(Some(LIMIT)).unwrap();
        Peer::Program {
            hears: BufReader::new(says.try_clone().unwrap()),
            says,
        }
    }

    pub fn with(
        home: tempfile::TempDir,
        connection: Box<dyn Connection>,
        events: Receiver<Event>,
        peer: Peer,
    ) -> Self {
        Self {
            conversation: Conversation::new(),
            connection: Some(connection),
            events,
            seen: Vec::new(),
            home,
            peer,
            start: Value::Null,
            turns: Cell::new(0),
            servers: None,
        }
    }

    /// A new conversation, open and idle.
    pub fn new() -> Self {
        let mut chat = Self::start(|_| {});
        chat.greet();
        let asked = chat.expect("thread/start");
        chat.begin_thread(&asked, json!({}));
        chat.lists();
        chat.idle(Outcome::None);
        chat
    }

    /// A stored conversation up to the question for its items.
    pub fn resuming(change: impl FnOnce(&mut Open)) -> (Self, Value) {
        let mut chat = Self::start(|open| {
            open.conversation = Some(THREAD.into());
            change(open);
        });
        chat.greet();
        let page = chat.resume(json!({ "type": "idle" }));
        (chat, page)
    }

    pub fn resume(&mut self, status: Value) -> Value {
        let asked = self.expect("thread/resume");
        assert_eq!(asked["params"]["threadId"], THREAD);
        assert_eq!(asked["params"]["excludeTurns"], true);
        self.begin_thread(&asked, json!({ "status": status, "name": "Stored name" }));
        self.lists();
        self.expect("thread/turns/list")
    }

    pub fn greet(&mut self) {
        let asked = self.expect("initialize");
        assert_eq!(asked["params"]["capabilities"]["experimentalApi"], true);
        self.answer(&asked, json!({ "userAgent": "made/0.200.0 (Test) Made/1" }));
        self.signed_in();
    }

    pub fn signed_in(&mut self) {
        assert_eq!(self.hear()["method"], "initialized");
        let asked = self.expect("account/read");
        self.answer(
            &asked,
            json!({ "account": { "type": "chatgpt", "email": "x" }, "requiresOpenaiAuth": true }),
        );
    }

    pub fn begin_thread(&mut self, asked: &Value, more: Value) {
        let mut answer = settings();
        answer["thread"] = with(
            json!({ "id": THREAD, "status": { "type": "idle" }, "turns": [], "preview": "" }),
            more,
        );
        self.answer(asked, answer);
    }

    /// Answers what the connection asks beside the conversation.
    pub fn lists(&mut self) {
        let models = self.expect("model/list");
        self.answer(
            &models,
            json!({ "data": [
                {
                    "model": "big-1", "displayName": "Big", "description": "The big one",
                    "hidden": false, "defaultReasoningEffort": "low",
                    "supportedReasoningEfforts": [
                        { "reasoningEffort": "low" }, { "reasoningEffort": "xhigh" },
                    ],
                },
                {
                    "model": "small-1", "displayName": "Small", "hidden": false,
                    "defaultReasoningEffort": "medium",
                    "supportedReasoningEfforts": [{ "reasoningEffort": "medium" }],
                },
                { "model": "old-1", "displayName": "Old", "hidden": true },
            ]}),
        );
        let skills = self.expect("skills/list");
        self.answer(
            &skills,
            json!({ "data": [{ "cwd": "/work", "errors": [], "skills": [
                { "name": "tidy", "path": "/skills/tidy/SKILL.md", "description": "Tidy up",
                  "enabled": true, "scope": "user" },
                { "name": "off", "path": "/skills/off/SKILL.md", "description": "",
                  "enabled": false, "scope": "user" },
            ]}]}),
        );
    }

    pub fn answer(&mut self, asked: &Value, result: Value) {
        self.peer
            .say(&json!({ "id": asked["id"], "result": result }));
    }

    pub fn refuse(&mut self, asked: &Value, message: &str) {
        self.peer.say(&json!({
            "id": asked["id"], "error": { "code": -32600, "message": message },
        }));
    }

    /// Something about the conversation.
    pub fn say(&mut self, method: &str, params: Value) {
        let params = with(json!({ "threadId": THREAD, "turnId": "turn-1" }), params);
        self.peer
            .say(&json!({ "method": method, "params": params }));
    }

    /// The next message that Codex received. The question about the servers
    /// comes beside the others and is kept aside.
    pub fn hear(&mut self) -> Value {
        self.hear_asking_for(None)
    }

    fn hear_asking_for(&mut self, method: Option<&str>) -> Value {
        loop {
            let message = self.peer.hear().expect("the connection ended");
            match message["method"].as_str() {
                Some("mcpServerStatus/list") if method != Some("mcpServerStatus/list") => {
                    self.servers = Some(message);
                }
                Some("account/rateLimits/read") if method != Some("account/rateLimits/read") => {
                    self.refuse(&message, "Usage unavailable");
                }
                _ => return message,
            }
        }
    }

    /// The next message, which is a request for `method`.
    #[track_caller]
    pub fn expect(&mut self, method: &str) -> Value {
        let message = self.hear_asking_for(Some(method));
        assert_eq!(message["method"], method);
        message
    }

    /// Sends a message, and Codex begins an answer to it.
    pub fn ask(&mut self, text: &str) -> Value {
        self.send(text_prompt(text));
        self.begin()
    }

    pub fn send(&mut self, prompt: Prompt) {
        let id = self.conversation.enqueue(prompt);
        let action = self.conversation.prompt_now(id).expect("may be sent");
        self.act(action);
    }

    pub fn begin(&mut self) -> Value {
        let asked = self.expect("turn/start");
        self.begin_turn(&asked);
        asked
    }

    pub fn begin_turn(&mut self, asked: &Value) {
        self.turns.set(self.turns.get() + 1);
        let turn = json!({
            "id": format!("turn-{}", self.turns.get()), "items": [], "status": "inProgress",
        });
        self.answer(asked, json!({ "turn": turn }));
        self.say("turn/started", json!({ "turn": turn }));
        self.until(|chat| *chat.activity() == Activity::Working);
    }

    pub fn finish(&mut self, status: &str) {
        let turn = json!({
            "id": format!("turn-{}", self.turns.get()), "items": [], "status": status,
        });
        self.say("turn/completed", json!({ "turn": turn }));
    }

    pub fn item(&mut self, step: &str, item: Value) {
        self.say(&format!("item/{step}"), json!({ "item": item }));
    }

    /// A request of Codex.
    pub fn request(&mut self, id: Value, method: &str, params: Value) {
        let params = with(json!({ "threadId": THREAD, "turnId": "turn-1" }), params);
        self.peer
            .say(&json!({ "id": id, "method": method, "params": params }));
    }

    pub fn act(&mut self, action: Action) {
        let connection = self.connection.as_deref().expect("open");
        self.conversation.dispatch(connection, action);
    }

    #[track_caller]
    pub fn until(&mut self, wanted: impl Fn(&Conversation) -> bool) {
        let deadline = Instant::now() + LIMIT;
        while !wanted(&self.conversation) {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(event) = self.events.recv_timeout(left) else {
                panic!("did not happen: {:?} {:?}", self.conversation, self.seen);
            };
            self.seen.push(event.clone());
            self.conversation.apply(event);
        }
    }

    #[track_caller]
    pub fn idle(&mut self, outcome: Outcome) {
        self.until(|chat| matches!(chat.activity(), Activity::Idle(_)));
        assert_eq!(*self.conversation.activity(), Activity::Idle(outcome));
    }

    /// All that was said has arrived.
    #[track_caller]
    pub fn sync(&mut self) {
        let mark = format!("mark-{}", self.seen.len());
        self.say("thread/name/updated", json!({ "threadName": mark }));
        self.until(|chat| chat.title().is_some_and(|title| title.as_str() == mark));
    }

    #[track_caller]
    pub fn ended(&mut self) -> ChatError {
        self.until(|chat| matches!(chat.activity(), Activity::Ended(_)));
        match self.conversation.activity() {
            Activity::Ended(error) => error.clone(),
            _ => unreachable!(),
        }
    }

    #[track_caller]
    pub fn reply(&mut self, answer: Answer) {
        let ticket = self.conversation.requests()[0].ticket();
        let action = self.conversation.answer(ticket, answer).expect("offered");
        self.act(action);
    }

    #[track_caller]
    pub fn choose(&mut self, choice: &str) {
        self.reply(Answer::Choice {
            choice: choice.into(),
            reason: None,
        });
    }

    #[track_caller]
    pub fn shown(&self, id: &str) -> &Item {
        self.conversation.item(&id.into()).expect("a known item")
    }

    #[track_caller]
    pub fn tool(&self, id: &str) -> &Tool {
        match &self.shown(id).kind {
            ItemKind::Tool(tool) => tool,
            _ => panic!("no tool call"),
        }
    }

    #[track_caller]
    pub fn permission(&self) -> &Permission {
        match &self.conversation.requests()[0].kind {
            RequestKind::Permission(permission) => permission,
            _ => panic!("no permission"),
        }
    }
}

pub fn with(mut value: Value, more: Value) -> Value {
    for (key, more) in more.as_object().unwrap() {
        value[key] = more.clone();
    }
    value
}

pub fn text_prompt(text: &str) -> Prompt {
    Prompt {
        text: text.into(),
        ..Prompt::default()
    }
}
