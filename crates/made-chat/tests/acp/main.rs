//! The connections to agents that speak the Agent Client Protocol, against a
//! program that says what the test wants. No content here comes from a real
//! conversation.

mod rewind;
mod servers;

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use made_chat::*;
use serde_json::{json, Value};

const LIMIT: Duration = Duration::from_secs(20);
const ID: &str = "conversation-1";

#[derive(Clone, Copy, PartialEq)]
enum Agent {
    Grok,
    Antigravity,
}
use Agent::{Antigravity, Grok};

const BOTH: [Agent; 2] = [Grok, Antigravity];

/// A tab with the program on the other side.
struct Chat {
    agent: Agent,
    conversation: Conversation,
    connection: Option<Box<dyn Connection>>,
    events: Receiver<Event>,
    /// All events so far.
    seen: Vec<Event>,
    home: tempfile::TempDir,
    says: TcpStream,
    hears: BufReader<TcpStream>,
    start: Value,
    /// Where other programs of the connection reach the test.
    listener: Option<TcpListener>,
    /// The last question about the servers.
    servers: Option<Value>,
}

fn open_with(home: &Path, change: impl FnOnce(&mut Open)) -> (Open, TcpListener) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut open = Open {
        program: env!("CARGO_BIN_EXE_made-chat-scripted-agent").into(),
        arguments: Vec::new(),
        folder: home.join("work"),
        environment: vec![("MADE_TEST_PORT".into(), port.to_string().into())],
        conversation: None,
        branch: None,
        options: Vec::new(),
    };
    std::fs::create_dir_all(&open.folder).unwrap();
    change(&mut open);
    (open, listener)
}

fn connect(agent: Agent, open: Open) -> (Box<dyn Connection>, Receiver<Event>) {
    let (sender, events) = channel();
    let connect = match agent {
        Grok => acp::grok::open,
        Antigravity => acp::antigravity::open,
    };
    (connect(open, sender, Arc::new(|_| {})).unwrap(), events)
}

impl Chat {
    /// The program has started and said nothing yet.
    fn start(agent: Agent, change: impl FnOnce(&mut Open)) -> Self {
        let mut chat = Self::start_listening(agent, change);
        chat.listener = None;
        chat
    }

    fn start_listening(agent: Agent, change: impl FnOnce(&mut Open)) -> Self {
        let home = tempfile::tempdir().unwrap();
        let (open, listener) = open_with(home.path(), change);
        let (connection, events) = connect(agent, open);
        let (says, _) = listener.accept().unwrap();
        says.set_read_timeout(Some(LIMIT)).unwrap();
        let mut chat = Self {
            agent,
            conversation: Conversation::new(),
            connection: Some(connection),
            events,
            seen: Vec::new(),
            home,
            hears: BufReader::new(says.try_clone().unwrap()),
            says,
            start: Value::Null,
            listener: Some(listener),
            servers: None,
        };
        chat.start = chat.hear();
        chat
    }

    /// A new conversation, open and idle.
    fn new(agent: Agent) -> Self {
        let mut chat = Self::start(agent, |_| {});
        let asked = chat.greet();
        assert_eq!(asked["method"], "session/new");
        chat.opened(&asked);
        chat
    }

    /// An existing conversation whose history is on its way. The answer to
    /// the returned request ends it.
    fn loading(agent: Agent) -> (Self, Value) {
        let mut chat = Self::start(agent, |open| open.conversation = Some(ID.into()));
        let asked = chat.greet();
        assert_eq!(asked["method"], "session/load");
        assert_eq!(asked["params"]["sessionId"], ID);
        (chat, asked)
    }

    /// Exchanges the first messages and returns what opens the conversation.
    fn greet(&mut self) -> Value {
        self.greet_as(match self.agent {
            Grok => "1.0.116",
            Antigravity => "1.6.4",
        })
    }

    fn greet_as(&mut self, version: &str) -> Value {
        let asked = self.hear();
        assert_eq!(asked["method"], "initialize");
        assert_eq!(asked["params"]["protocolVersion"], 1);
        let offered = &asked["params"]["clientCapabilities"];
        assert_eq!(*offered, json!({ "elicitation": { "form": {} } }));
        let hello = match self.agent {
            Grok => json!({ "protocolVersion": 1, "_meta": { "agentVersion": version } }),
            Antigravity => json!({
                "protocolVersion": 1, "agentInfo": { "version": version },
                "agentCapabilities": { "sessionCapabilities": {
                    "resume": {}, "close": {}, "load": {}, "list": {}, "fork": {} } },
            }),
        };
        self.respond(&asked, hello);
        if version.starts_with('0') {
            return Value::Null;
        }
        self.hear()
    }

    fn opened(&mut self, asked: &Value) {
        let mut body = json!({ "configOptions": options(self.agent, "big", "low", "default") });
        if asked["method"] == "session/new" {
            body["sessionId"] = ID.into();
        }
        if self.agent == Grok {
            let model = |id: &str, size: u64| json!({ "modelId": id, "name": id, "_meta": { "totalContextTokens": size } });
            body["models"] = json!({ "currentModelId": "big",
                "availableModels": [model("big", 256_000), model("small", 64_000)] });
        }
        self.respond(asked, body);
        self.idle(Outcome::None);
    }

    fn respond(&mut self, asked: &Value, result: Value) {
        self.say(json!({ "jsonrpc": "2.0", "id": asked["id"], "result": result }));
    }

    fn respond_error(&mut self, asked: &Value, error: Value) {
        self.say(json!({ "jsonrpc": "2.0", "id": asked["id"], "error": error }));
    }

    fn say(&mut self, message: Value) {
        writeln!(self.says, "{message}").unwrap();
    }

    fn order(&mut self, order: &str) {
        writeln!(self.says, "!{order}").unwrap();
    }

    /// The next message that the program received. The question about the
    /// servers comes beside the others and is kept aside.
    fn hear(&mut self) -> Value {
        loop {
            let message = self.hear_all();
            if message["method"] != "_x.ai/mcp/list" {
                return message;
            }
            self.servers = Some(message);
        }
    }

    fn hear_all(&mut self) -> Value {
        let mut line = String::new();
        self.hears.read_line(&mut line).unwrap();
        assert!(!line.is_empty(), "the program ended");
        serde_json::from_str(&line).unwrap()
    }

    fn update_in(&mut self, session: &str, kind: &str, more: Value, meta: Value) {
        let update = with(json!({ "sessionUpdate": kind }), more);
        self.say(json!({
            "jsonrpc": "2.0", "method": "session/update",
            "params": { "sessionId": session, "update": update, "_meta": meta },
        }));
    }

    fn update(&mut self, kind: &str, more: Value) {
        self.update_in(ID, kind, more, Value::Null);
    }

    /// A piece of text.
    fn text(&mut self, kind: &str, text: &str) {
        self.update(kind, json!({ "content": { "type": "text", "text": text } }));
    }

    /// Something that Grok Build says beyond the protocol.
    fn own(&mut self, method: &str, kind: &str, more: Value) {
        let update = with(json!({ "sessionUpdate": kind }), more);
        self.say(json!({
            "jsonrpc": "2.0", "method": method,
            "params": { "sessionId": ID, "update": update },
        }));
    }

    fn request(&mut self, id: impl Into<Value>, method: &str, params: Value) {
        let id: Value = id.into();
        let params = with(json!({ "sessionId": ID }), params);
        self.say(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        self.until(|chat| chat.needs_attention());
    }

    fn permission(&mut self, call: Value) {
        let options = permissions(self.agent);
        self.request(
            "ask-1",
            "session/request_permission",
            json!({ "toolCall": call, "options": options }),
        );
    }

    /// Sends a message and returns what reached the program.
    fn prompt(&mut self, prompt: Prompt) -> Value {
        let id = self.conversation.enqueue(prompt);
        let action = self.conversation.prompt_now(id).expect("may be sent");
        self.act(action);
        let sent = self.hear();
        assert_eq!(sent["method"], "session/prompt");
        assert_eq!(sent["params"]["sessionId"], ID);
        self.until(|chat| chat.queue().iter().all(|queued| queued.id() != id));
        sent
    }

    fn ask(&mut self, text: &str) -> Value {
        self.prompt(text_prompt(text))
    }

    fn finish(&mut self, asked: &Value, reason: &str) {
        self.respond(asked, json!({ "stopReason": reason }));
    }

    fn act(&mut self, action: Action) {
        let connection = self.connection.as_deref().unwrap();
        self.conversation.dispatch(connection, action);
    }

    /// Answers the request on screen and returns what the program received.
    fn answer(&mut self, answer: Answer) -> Value {
        let ticket = self.conversation.requests()[0].ticket();
        let action = self.conversation.answer(ticket, answer).unwrap();
        self.act(action);
        let mut response = self.hear();
        if response.get("error").is_some() {
            return response["error"].take();
        }
        response["result"].take()
    }

    fn choose(&mut self, choice: &str, reason: Option<&str>) -> Value {
        self.answer(Answer::Choice {
            choice: choice.into(),
            reason: reason.map(Text::from),
        })
    }

    fn set(&mut self, kind: OptionKind, value: &str) -> Value {
        let action = self.conversation.set_option(kind, &value.into()).unwrap();
        self.act(action);
        self.hear()
    }

    /// Takes events until the conversation is as wanted.
    #[track_caller]
    fn until(&mut self, wanted: impl Fn(&Conversation) -> bool) {
        let deadline = Instant::now() + LIMIT;
        while !wanted(&self.conversation) {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(event) = self.events.recv_timeout(left) else {
                panic!("did not happen; {:?}; {:?}", self.conversation, self.seen);
            };
            self.seen.push(event.clone());
            self.conversation.apply(event);
        }
    }

    #[track_caller]
    fn idle(&mut self, outcome: Outcome) {
        self.until(|chat| *chat.activity() == Activity::Idle(outcome));
    }

    #[track_caller]
    fn over(&mut self) -> ChatError {
        self.until(|chat| matches!(chat.activity(), Activity::Ended(_)));
        assert!(self.events.recv().is_err(), "nothing follows the end");
        match self.conversation.activity() {
            Activity::Ended(error) => error.clone(),
            _ => unreachable!(),
        }
    }

    /// Waits until the program's earlier messages have had their effect.
    fn settle(&mut self) {
        self.update("session_info_update", json!({ "title": "Mark" }));
        self.until(|chat| chat.title().is_some_and(|title| title.as_str() == "Mark"));
        self.update("session_info_update", json!({ "title": "Other" }));
        self.until(|chat| chat.title().is_some_and(|title| title.as_str() == "Other"));
    }

    fn items(&self) -> Vec<&Item> {
        self.conversation.items(None).iter().collect()
    }

    fn last(&self) -> &Item {
        self.items().last().copied().unwrap()
    }

    fn item(&self, id: &str) -> &Item {
        self.conversation.item(&id.into()).expect("known item")
    }

    fn tool(&self, id: &str) -> &Tool {
        match &self.item(id).kind {
            ItemKind::Tool(tool) => tool,
            other => panic!("not a tool: {other:?}"),
        }
    }

    fn state(&self, id: &str) -> ItemState {
        self.item(id).state
    }

    fn option(&self, kind: OptionKind) -> &AgentOption {
        self.conversation.option(kind).unwrap()
    }

    fn current(&self, kind: OptionKind) -> Option<&str> {
        self.option(kind).current.as_ref().map(ValueId::as_str)
    }
}

fn with(mut value: Value, more: Value) -> Value {
    if let Value::Object(more) = more {
        for (key, field) in more {
            value[key] = field;
        }
    }
    value
}

fn text_prompt(text: &str) -> Prompt {
    Prompt {
        text: text.into(),
        ..Prompt::default()
    }
}

fn options(agent: Agent, model: &str, effort: &str, mode: &str) -> Value {
    let values = |names: &[&str]| -> Vec<Value> {
        let value = |name| json!({ "value": name, "name": name });
        names.iter().map(value).collect()
    };
    let mut options = json!([
        { "id": "model", "category": "model", "type": "select", "currentValue": model,
            "options": [{ "value": "big", "name": "Big" }, { "value": "small", "name": "Small" }] },
        { "id": "effort-1", "category": "thought_level", "type": "select",
            "currentValue": effort, "options": [{ "group": "all", "options": values(&["low", "high"]) }] },
        { "id": "colour", "category": "_other", "type": "select", "currentValue": "x",
            "options": values(&["x"]) },
    ]);
    if agent == Antigravity {
        options.as_array_mut().unwrap().push(json!({
            "id": "mode", "category": "mode", "type": "select", "currentValue": mode,
            "options": values(&["default", "accept-edits", "auto", "plan"]),
        }));
    }
    options
}

fn permissions(agent: Agent) -> Value {
    match agent {
        Grok => json!([
            { "optionId": "always-allow", "name": "Always for shells", "kind": "allow_always" },
            { "optionId": "allow-edits-session", "name": "Edits now", "kind": "allow_always" },
            { "optionId": "allow-once", "name": "Yes", "kind": "allow_once" },
            { "optionId": "reject-once", "name": "No", "kind": "reject_once" },
            { "optionId": "reject-always", "name": "Never", "kind": "reject_always" },
            { "optionId": "strange", "name": "Strange", "kind": "allow_everything" },
        ]),
        Antigravity => json!([
            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
            { "optionId": "deny", "name": "Deny", "kind": "reject_once" },
        ]),
    }
}

/// A call that runs a command, as each agent tells it.
fn command(agent: Agent, id: &str, command: &str) -> Value {
    match agent {
        Grok => json!({
            "toolCallId": id, "title": format!("Execute `{command}`"), "kind": "execute",
            "content": [{ "type": "content", "content": { "type": "text", "text": "Why" } }],
            "rawInput": { "variant": "Bash", "command": command, "description": "Why",
                "is_background": false },
            "_meta": { "x.ai/tool": { "name": "run_terminal_command" } },
        }),
        Antigravity => json!({
            "toolCallId": id, "name": "run_command", "title": command, "kind": "execute",
            "status": "pending",
            "rawInput": { "CommandLine": command, "WaitMsBeforeAsync": 500, "toolSummary": "Why" },
        }),
    }
}

fn output(agent: Agent, id: &str, status: &str, text: &str, code: i32) -> Value {
    match agent {
        Grok => json!({
            "toolCallId": id, "status": status,
            "content": [{ "type": "content", "content": { "type": "text", "text": text } }],
            "rawOutput": { "type": "Bash", "exit_code": code, "output_for_prompt": "exit" },
        }),
        Antigravity => {
            let told = format!("Command exited with code {code}.\n\nCommand output:\n{text}");
            json!({
                "toolCallId": id, "status": status,
                "content": [{ "type": "content", "content": { "type": "text", "text": told } }],
                "rawOutput": { "output": told, "exit_code": code },
            })
        }
    }
}

fn kinds(chat: &Chat) -> Vec<String> {
    let items = chat.items().into_iter();
    items
        .map(|item| match &item.kind {
            ItemKind::User(message) => format!("user {}", &*message.text),
            ItemKind::Answer(answer) => format!("answer {}", &*answer.text),
            ItemKind::Thinking(thinking) => format!("thinking {}", &*thinking.text),
            ItemKind::Tool(tool) => format!("tool {:?} {}", item.state, tool.output.head()),
            ItemKind::Plan(plan) => format!("plan {:?} {}", item.state, &*plan.text),
            ItemKind::Question(asked) => {
                format!("question {:?} {}", item.state, asked.replies.len())
            }
            ItemKind::Notice(notice) => format!("notice {}", &*notice.text),
            ItemKind::Unknown(unknown) => format!("unknown {}", &*unknown.name),
        })
        .collect()
}

// --- Opening ---------------------------------------------------------------

#[test]
fn a_new_conversation_opens_with_its_settings_and_commands() {
    for agent in BOTH {
        let mut chat = Chat::start(agent, |_| {});
        let asked = chat.greet();
        assert_eq!(asked["params"]["mcpServers"], json!([]));
        chat.update(
            "available_commands_update",
            json!({ "availableCommands": [
            { "name": "compact", "description": "Shorten", "input": { "hint": "what" } },
            { "name": "tidy", "description": "Tidy", "_meta": { "path": "/x", "scope": "user" } },
            { "name": "always-approve", "description": "" },
        ] }),
        );
        chat.opened(&asked);
        assert!(matches!(chat.seen[0], Event::Opened(_)));
        assert!(!chat
            .seen
            .iter()
            .any(|event| matches!(event, Event::History { .. })));
        assert_eq!(chat.conversation.id().unwrap().as_str(), ID);
        assert_eq!(chat.current(OptionKind::Model), Some("big"));
        assert_eq!(chat.current(OptionKind::Effort), Some("low"));
        assert_eq!(chat.option(OptionKind::Effort).values.len(), 2);
        let commands = chat.conversation.commands();
        assert_eq!(commands[0].kind, CommandKind::Command);
        assert_eq!(commands[0].hint, Some("what".into()));
        assert_eq!(commands[1].kind, CommandKind::Skill);
        // Turning approvals off is no command.
        assert_eq!(commands.len(), if agent == Grok { 2 } else { 3 });
        let marked: Vec<_> = chat
            .option(OptionKind::Permission)
            .values
            .iter()
            .filter(|value| value.skips_approvals)
            .map(|value| value.id.as_str())
            .collect();
        match agent {
            Grok => {
                assert_eq!(marked, ["auto", "bypassPermissions"]);
                // The user's own configuration decides and is not told.
                assert_eq!(chat.current(OptionKind::Permission), None);
                assert_eq!(chat.current(OptionKind::Mode), Some("default"));
            }
            Antigravity => {
                assert_eq!(marked, ["auto"]);
                assert_eq!(chat.current(OptionKind::Permission), Some("default"));
                assert!(chat.conversation.option(OptionKind::Mode).is_none());
            }
        }
    }
}

#[test]
fn command_text_is_trimmed_and_repeated_updates_are_ignored() {
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        let updates = |chat: &Chat| {
            chat.seen
                .iter()
                .filter(|event| matches!(event, Event::Commands(_)))
                .count()
        };
        let list = |description: &str| {
            json!({ "availableCommands": [
                {
                    "name": " compact ",
                    "description": description,
                    "input": { "hint": "  what\n next  " },
                },
                { "name": "two words", "description": "No" },
            ] })
        };
        let before = updates(&chat);
        chat.update("available_commands_update", list("  Shorten\n now  "));
        chat.until(|conversation| !conversation.commands().is_empty());
        let commands = chat.conversation.commands();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].name.as_str(), "compact");
        assert_eq!(commands[0].description.as_str(), "Shorten now");
        assert_eq!(
            commands[0].hint.as_ref().map(|hint| hint.as_str()),
            Some("what next")
        );
        let after_first = updates(&chat);
        assert_eq!(after_first, before + 1);

        chat.update("available_commands_update", list("  Shorten\n now  "));
        chat.update("available_commands_update", list("Changed"));
        chat.until(|conversation| conversation.commands()[0].description.as_str() == "Changed");
        assert_eq!(updates(&chat), after_first + 1);
    }
}

#[test]
fn arguments_are_passed_on_and_no_permission_is_made_up() {
    for (agent, expected) in [
        (Grok, json!(["agent", "--no-leader", "--extra", "stdio"])),
        (Antigravity, json!(["acp", "--extra"])),
    ] {
        let chat = Chat::start(agent, |open| open.arguments = vec!["--extra".into()]);
        assert_eq!(chat.start["arguments"], expected);
    }
}

#[test]
fn the_values_in_use_before_are_kept() {
    let mut chat = Chat::start(Grok, |open| {
        open.options = vec![
            (OptionKind::Model, "small".into()),
            (OptionKind::Effort, "low".into()),
            (OptionKind::Permission, "acceptEdits".into()),
            (OptionKind::Mode, "plan".into()),
        ];
    });
    let arguments = json!([
        "--permission-mode",
        "acceptEdits",
        "agent",
        "--no-leader",
        "stdio"
    ]);
    assert_eq!(chat.start["arguments"], arguments);
    let asked = chat.greet();
    chat.opened(&asked);
    assert_eq!(chat.current(OptionKind::Permission), Some("acceptEdits"));
    let model = chat.hear();
    assert_eq!(model["params"]["configId"], "model");
    chat.respond(
        &model,
        json!({ "configOptions": options(Grok, "small", "low", "") }),
    );
    let mode = chat.hear();
    assert_eq!(mode["method"], "session/set_mode");
    assert_eq!(mode["params"]["modeId"], "plan");
    chat.respond(&mode, json!({}));
    chat.until(|chat| {
        let current = |kind| chat.option(kind).and_then(|option| option.current.clone());
        current(OptionKind::Model) == Some("small".into())
            && current(OptionKind::Mode) == Some("plan".into())
    });

    // A value that is no mode never reaches the command line.
    let chat = Chat::start(Grok, |open| {
        open.options = vec![(OptionKind::Permission, "--yolo".into())];
    });
    assert_eq!(
        chat.start["arguments"],
        json!(["agent", "--no-leader", "stdio"])
    );

    let mut chat = Chat::start(Antigravity, |open| {
        open.options = vec![(OptionKind::Permission, "accept-edits".into())];
    });
    let asked = chat.greet();
    chat.opened(&asked);
    let mode = chat.hear();
    assert_eq!(mode["method"], "session/set_config_option");
    assert_eq!(mode["params"]["configId"], "mode");
    assert_eq!(mode["params"]["value"], "accept-edits");
}

#[test]
fn a_failed_opening_says_why() {
    for (agent, needed) in [(Grok, "1.0.116"), (Antigravity, "1.6.4")] {
        let mut chat = Chat::start(agent, |_| {});
        chat.greet_as("0.9.0");
        let error = chat.over();
        let installed = "0.9.0".into();
        assert_eq!(*error.reason(), Reason::TooOld { needed, installed });
        assert_eq!(chat.seen.len(), 1);

        let mut chat = Chat::start(agent, |_| {});
        chat.order("errors error: unexpected argument 'x' found");
        chat.order("exit 2");
        assert!(matches!(chat.over().reason(), Reason::TooOld { .. }));

        let mut chat = Chat::start(agent, |_| {});
        let asked = chat.greet();
        let error = json!({ "code": -32000, "message": "Authentication required" });
        chat.respond_error(&asked, error);
        assert_eq!(*chat.over().reason(), Reason::SignedOut);

        let (mut chat, asked) = Chat::loading(agent);
        chat.respond_error(&asked, match agent {
            Grok => json!({ "code": -32603, "message": "Path not found.", "data": { "code": "FS_NOT_FOUND" } }),
            Antigravity => json!({ "code": -32002, "message": "Session not found" }),
        });
        assert_eq!(*chat.over().reason(), Reason::NotFound);

        let (mut chat, asked) = Chat::loading(agent);
        chat.respond_error(&asked, json!({ "code": -32603, "message": "Broken" }));
        let error = chat.over();
        assert_eq!(*error.reason(), Reason::NotStarted);
        assert_eq!(error.detail().unwrap().as_str(), "Broken");
    }
    let home = tempfile::tempdir().unwrap();
    let (open, _listener) = open_with(home.path(), |open| open.program = "/missing/agent".into());
    let error = acp::grok::open(open, channel().0, Arc::new(|_| {})).err();
    assert_eq!(*error.unwrap().reason(), Reason::NotStarted);
}

#[test]
fn the_history_comes_once_and_looks_like_no_new_work() {
    for agent in BOTH {
        let (mut chat, asked) = Chat::loading(agent);
        let number = |number: u64| json!({ "_meta": { "promptIndex": number } });
        let said = |text: &str, index| {
            with(
                json!({ "content": { "type": "text", "text": text } }),
                number(index),
            )
        };
        chat.update(
            "user_message_chunk",
            said(if agent == Grok { "" } else { "\u{200b}" }, 0),
        );
        chat.update("user_message_chunk", said("/first", 0));
        let image = json!({ "type": "image", "mimeType": "image/png", "data": "aGk=" });
        chat.update(
            "user_message_chunk",
            with(json!({ "content": image }), number(0)),
        );
        chat.text("agent_thought_chunk", "Hm");
        chat.text("agent_message_chunk", "One ");
        chat.text("agent_message_chunk", "two");
        chat.update("tool_call", command(agent, "c1", "ls"));
        chat.update(
            "tool_call_update",
            output(agent, "c1", "completed", "a\n", 0),
        );
        // It never ended.
        chat.update("tool_call", command(agent, "c2", "sleep 9"));
        if agent == Grok {
            let reminder = json!({
                "content": { "type": "text", "text": "<system-reminder>" },
                "_meta": { "promptIndex": 1, "syntheticPrompt": true },
            });
            chat.update("user_message_chunk", reminder);
        }
        chat.text("agent_message_chunk", "Late");
        chat.update("user_message_chunk", said("second", 2));
        chat.update("current_mode_update", json!({ "currentModeId": "plan" }));
        chat.opened(&asked);
        assert_eq!(
            kinds(&chat),
            [
                "user /first",
                "thinking Hm",
                "answer One two",
                "tool Done a\n",
                "tool Interrupted ",
                "answer Late",
                "user second",
            ]
        );
        let ItemKind::User(first) = &chat.items()[0].kind else {
            panic!()
        };
        assert_eq!(first.images.len(), 1);
        assert!(chat
            .items()
            .iter()
            .all(|item| item.state != ItemState::Running));
        assert!(matches!(chat.seen[0], Event::Opened(_)));
        assert!(matches!(chat.seen[1], Event::Activity(Activity::Loading)));
        assert!(
            matches!(&chat.seen[2], Event::History { parent: None, items, more: false } if items.len() == 7)
        );
        let quiet = !chat.seen.iter().any(|event| {
            matches!(
                event,
                Event::Item(_) | Event::Append { .. } | Event::Activity(Activity::Working)
            )
        });
        assert!(quiet);
        if agent == Grok {
            assert_eq!(chat.current(OptionKind::Mode), Some("plan"));
        }
        // What is new does not collide with it.
        let asked = chat.ask("third");
        chat.text("agent_message_chunk", "Yes");
        chat.finish(&asked, "end_turn");
        chat.idle(Outcome::Completed);
        assert_eq!(kinds(&chat)[7..], ["user third", "answer Yes"]);
    }
}

#[test]
fn a_request_from_before_waits_until_the_conversation_is_open() {
    let (mut chat, asked) = Chat::loading(Grok);
    chat.say(json!({ "jsonrpc": "2.0", "id": 0, "method": "fs/read_text_file", "params": {} }));
    assert_eq!(chat.hear()["error"]["code"], -32601);
    chat.say(json!({
        "jsonrpc": "2.0", "id": 1, "method": "_x.ai/exit_plan_mode",
        "params": { "sessionId": ID, "toolCallId": "p1", "planContent": "Build" },
    }));
    chat.opened(&asked);
    assert!(chat.conversation.needs_attention());
    assert_eq!(
        chat.choose("approve", None),
        json!({ "outcome": "approved" })
    );
}

// --- Answers ---------------------------------------------------------------

#[test]
fn a_request_over_the_limit_from_before_waits_too() {
    for agent in BOTH {
        let (mut chat, asked) = Chat::loading(agent);
        let long = "x".repeat(wire::MAX_MESSAGE);
        let mut call = command(agent, "c1", "make");
        call["rawInput"]["z"] = long.as_str().into();
        // The choices come last.
        let options = permissions(agent);
        let line = format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{{"sessionId":"{ID}","toolCall":{call},"options":{options}}}}}"#
        );
        writeln!(chat.says, "{line}").unwrap();
        chat.opened(&asked);
        let [request] = chat.conversation.requests() else {
            panic!("the request is not shown")
        };
        let RequestKind::Permission(permission) = &request.kind else {
            panic!()
        };
        assert_eq!(permission.incomplete, Some(Incomplete::TooLarge));
        let refuse = request.choices().next().unwrap().id.clone();
        let reply = chat.choose(refuse.as_str(), None);
        assert_eq!(reply["outcome"]["optionId"], refuse.as_str());
    }
}

#[test]
fn an_unknown_request_over_the_limit_does_not_hold_up_the_opening() {
    let (mut chat, asked) = Chat::loading(Grok);
    let long = "x".repeat(wire::MAX_MESSAGE);
    let request = |id: u64, method: &str| {
        let params = json!({ "sessionId": ID, "z": long });
        let params = params.to_string();
        format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#)
    };
    writeln!(chat.says, "{}", request(1, "_x.ai/ask_user_question")).unwrap();
    writeln!(chat.says, "{}", request(2, "fs/write_text_file")).unwrap();
    let answer = chat.hear();
    assert_eq!(answer["id"], 2);
    assert_eq!(answer["error"]["code"], -32601);
    chat.opened(&asked);
    assert_eq!(chat.conversation.requests().len(), 1);
}

#[test]
fn an_answer_arrives_in_pieces_and_ends_once() {
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        let asked = chat.ask("Hello");
        assert_eq!(
            asked["params"]["prompt"],
            json!([{ "type": "text", "text": "Hello" }])
        );
        assert_eq!(*chat.conversation.activity(), Activity::Working);
        // The program may repeat the message.
        chat.text("user_message_chunk", "Hello");
        chat.text("agent_thought_chunk", "Let");
        chat.text("agent_thought_chunk", " me");
        chat.text("agent_message_chunk", "Good");
        chat.until(|chat| chat.items(None).len() == 3);
        assert_eq!(chat.last().state, ItemState::Running);
        chat.text("agent_message_chunk", " day");
        let image = json!({ "type": "image", "mimeType": "image/png", "data": "aGk=" });
        chat.update("agent_message_chunk", json!({ "content": image }));
        chat.update(
            "agent_message_chunk",
            json!({ "content": { "type": "audio", "data": "" } }),
        );
        chat.update("usage_update", json!({ "used": 1, "size": 2 }));
        chat.update("news_update", json!({ "content": "?" }));
        chat.finish(&asked, "end_turn");
        chat.idle(Outcome::Completed);
        assert_eq!(
            kinds(&chat),
            [
                "user Hello",
                "thinking Let me",
                "answer Good day",
                "answer ",
                "unknown audio",
                "unknown news_update",
            ]
        );
        assert!(chat
            .items()
            .iter()
            .all(|item| item.state == ItemState::Done));
        let idles = |event: &&Event| matches!(event, Event::Activity(Activity::Idle(_)));
        assert_eq!(chat.seen.iter().filter(idles).count(), 2);
        let at = |wanted: fn(&Event) -> bool| chat.seen.iter().position(wanted).unwrap();
        let user = at(|event| matches!(event, Event::Item(_)));
        assert!(matches!(chat.seen[user + 1], Event::PromptAccepted(_)));
    }
}

#[test]
fn texts_with_another_identifier_are_apart() {
    let mut chat = Chat::new(Antigravity);
    let asked = chat.ask("Hello");
    for (id, text) in [("step-1", "On"), ("step-1", "e"), ("step-3", "Two")] {
        let content = json!({ "type": "text", "text": text });
        chat.update(
            "agent_message_chunk",
            json!({ "content": content, "messageId": id }),
        );
    }
    chat.finish(&asked, "end_turn");
    chat.idle(Outcome::Completed);
    assert_eq!(kinds(&chat)[1..], ["answer One", "answer Two"]);
}

#[test]
fn only_a_chosen_command_is_a_command() {
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        let asked = chat.ask(" /compact all");
        let text = |text: &str| json!({ "type": "text", "text": text });
        assert_eq!(
            asked["params"]["prompt"],
            match agent {
                Grok => json!([text(""), text(" /compact all")]),
                Antigravity => json!([text("\u{200b} /compact all")]),
            }
        );
        chat.finish(&asked, "end_turn");
        chat.idle(Outcome::Completed);
        let asked = chat.prompt(Prompt {
            command: Some("compact".into()),
            ..text_prompt("all")
        });
        assert_eq!(asked["params"]["prompt"], json!([text("/compact all")]));
        assert!(matches!(&chat.last().kind, ItemKind::User(message) if message.command.is_some()));
    }
}

#[test]
fn files_and_images_go_with_a_message() {
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        let folder = chat.home.path().join("work");
        let picture = folder.join("picture");
        std::fs::write(&picture, b"\x89PNG\r\n").unwrap();
        let file = folder.join("a b.txt");
        let asked = chat.prompt(Prompt {
            text: "See @a b.txt".into(),
            mentions: vec![Mention {
                path: file.clone().into(),
                folder: false,
                at: 4..12,
            }],
            images: vec![Image {
                source: ImageSource::File(picture.clone().into()),
                name: None,
            }],
            ..Prompt::default()
        });
        let blocks = &asked["params"]["prompt"];
        assert_eq!(blocks[0]["text"], "See @a b.txt");
        assert_eq!(blocks[1]["type"], "resource_link");
        assert_eq!(blocks[1]["name"], "a b.txt");
        assert!(blocks[1]["uri"].as_str().unwrap().ends_with("a%20b.txt"));
        assert_eq!(
            blocks[2],
            json!({ "type": "image", "mimeType": "image/png", "data": "iVBORw0K" })
        );
        chat.finish(&asked, "end_turn");
        chat.idle(Outcome::Completed);

        std::fs::write(&picture, b"no image").unwrap();
        let id = chat.conversation.enqueue(Prompt {
            images: vec![Image {
                source: ImageSource::File(picture.into()),
                name: None,
            }],
            ..Prompt::default()
        });
        let action = chat.conversation.prompt_now(id).unwrap();
        chat.act(action);
        chat.until(|chat| matches!(chat.queue()[0].state(), QueuedState::Refused(_)));

        // It comes back from the history as it was.
        let (mut again, asked) = Chat::loading(agent);
        for block in [&blocks[0], &blocks[1]] {
            again.update("user_message_chunk", json!({ "content": block }));
        }
        again.opened(&asked);
        let ItemKind::User(message) = &again.last().kind else {
            panic!()
        };
        let mention = &message.mentions[0];
        assert_eq!(
            (mention.at.clone(), mention.path.as_path()),
            (4..12, file.as_path())
        );
    }
}

#[test]
fn stopping_ends_the_answer_and_its_request() {
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        let asked = chat.ask("Work");
        chat.text("agent_message_chunk", "Wor");
        chat.permission(command(agent, "c1", "make"));
        let stop = chat.conversation.stop().unwrap();
        chat.act(stop);
        let refused = chat.hear();
        assert_eq!(refused["id"], "ask-1");
        assert_eq!(
            refused["result"],
            json!({ "outcome": { "outcome": "cancelled" } })
        );
        let cancel = chat.hear();
        assert_eq!(cancel["method"], "session/cancel");
        assert!(cancel.get("id").is_none());
        chat.finish(&asked, "cancelled");
        chat.idle(Outcome::Stopped);
        assert!(!chat.conversation.needs_attention());
        assert_eq!(chat.state("c1"), ItemState::Interrupted);
    }
}

#[test]
fn an_error_has_its_item_and_the_conversation_goes_on() {
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        let asked = chat.ask("Hello");
        let error =
            json!({ "code": -32003, "message": "Rate limited", "data": { "message": "Wait" } });
        if agent == Grok {
            let ended = json!({ "prompt_id": "p1", "stop_reason": "rate_limit", "error": error });
            chat.own("_x.ai/session_notification", "turn_completed", ended);
        }
        chat.respond_error(&asked, error);
        chat.idle(Outcome::Failed);
        assert_eq!(kinds(&chat)[1..], ["notice Rate limited: Wait"]);
        assert!(
            matches!(&chat.last().kind, ItemKind::Notice(told) if told.kind == NoticeKind::Limit)
        );
        let asked = chat.ask("Again");
        chat.finish(&asked, "max_tokens");
        chat.until(|chat| chat.items(None).len() == 4);
        chat.idle(Outcome::Failed);
        let asked = chat.ask("Again");
        chat.respond_error(&asked, json!({ "code": -32000, "message": "Sign in" }));
        assert_eq!(*chat.over().reason(), Reason::SignedOut);
    }
}

#[test]
fn an_end_of_the_program_is_the_last_event() {
    let mut chat = Chat::new(Grok);
    chat.ask("Hello");
    chat.order("errors broken");
    chat.order("exit 1");
    let error = chat.over();
    assert_eq!(*error.reason(), Reason::Ended);
    assert_eq!(error.detail().unwrap().as_str(), "broken");
}

// --- Calls -----------------------------------------------------------------

#[test]
fn a_command_shows_its_output_and_how_it_ended() {
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        chat.ask("Work");
        chat.update("tool_call", command(agent, "c1", "make"));
        chat.until(|chat| chat.items(None).len() == 2);
        let tool = chat.tool("c1");
        assert_eq!(
            tool.what,
            ToolUse::Command {
                command: "make".into(),
                directory: None
            }
        );
        assert_eq!(tool.description, Some("Why".into()));
        // What it is for is not what it put out.
        assert!(tool.output.is_empty());
        if agent == Grok {
            for text in ["", "one\n", "one\ntwo\n"] {
                chat.update(
                    "tool_call_update",
                    output(agent, "c1", "in_progress", text, 0),
                );
            }
            chat.until(|chat| {
                matches!(&chat.items(None)[1].kind,
                ItemKind::Tool(tool) if tool.output.head() == "one\ntwo\n")
            });
            assert_eq!(chat.tool("c1").exit_code, None);
            assert!(chat
                .seen
                .iter()
                .any(|event| matches!(event, Event::Append { .. })));
        }
        chat.update(
            "tool_call_update",
            output(agent, "c1", "completed", "one\ntwo\n", 3),
        );
        chat.until(|chat| chat.items(None)[1].state.is_finished());
        let tool = chat.tool("c1");
        assert_eq!(
            (tool.output.head(), tool.exit_code),
            ("one\ntwo\n", Some(3))
        );
        assert_eq!(chat.state("c1"), ItemState::Failed);
        // Nothing is added after the end.
        chat.update(
            "tool_call_update",
            output(agent, "c1", "in_progress", "three", 0),
        );
        chat.settle();
        assert_eq!(chat.tool("c1").output.head(), "one\ntwo\n");
    }
}

#[test]
fn changes_of_files_and_other_tools_are_shown() {
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        chat.ask("Work");
        let input = match agent {
            Grok => {
                json!({ "variant": "SearchReplace", "file_path": "/w/a", "old_string": "one", "new_string": "two" })
            }
            Antigravity => json!({ "Path": "/w/a", "Target": "one", "Replacement": "two" }),
        };
        let name = |grok: &str, other: &str| match agent {
            Grok => json!({ "_meta": { "x.ai/tool": { "name": grok } } }),
            Antigravity => json!({ "name": other }),
        };
        chat.update(
            "tool_call",
            with(
                json!({
                    "toolCallId": "e1", "title": "Edit", "kind": "edit", "status": "completed",
                    "content": [
                        { "type": "diff", "path": "/w/a", "oldText": "one", "newText": "two" },
                        { "type": "diff", "path": "/w/b", "newText": "new" },
                    ],
                    "rawInput": input, "rawOutput": {},
                }),
                name("search_replace", "edit_file"),
            ),
        );
        let content =
            json!([{ "type": "content", "content": { "type": "text", "text": "Sunny" } }]);
        chat.update(
            "tool_call",
            with(
                json!({
                    "toolCallId": "o1", "title": "weather", "status": "failed",
                    "content": content, "rawInput": { "city": "Here" },
                }),
                name("weather", "weather"),
            ),
        );
        chat.until(|chat| chat.items(None).len() == 3);
        let edit = chat.tool("e1");
        assert_eq!(edit.what, ToolUse::Edit(vec!["/w/a".into()]));
        assert_eq!(edit.changes[0].kind, FileChangeKind::Modified);
        assert_eq!(edit.changes[1].kind, FileChangeKind::Added);
        let expected = Diff::Texts {
            before: "one".into(),
            after: "two".into(),
        };
        assert_eq!(edit.changes[0].diff, expected);
        let other = chat.tool("o1");
        assert_eq!(other.what, ToolUse::Other("weather".into()));
        assert!(other.input.as_ref().unwrap().contains("Here"));
        assert_eq!(other.error, Some("Sunny".into()));
        assert_eq!(chat.state("o1"), ItemState::Failed);
    }
}

#[test]
fn a_plan_is_one_item_of_its_answer() {
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        let asked = chat.ask("Work");
        for state in ["pending", "completed"] {
            let entries = json!([{ "content": "Fig", "priority": "medium", "status": state }]);
            chat.update("plan", json!({ "entries": entries }));
        }
        chat.finish(&asked, "end_turn");
        chat.idle(Outcome::Completed);
        assert_eq!(chat.items().len(), 2);
        let ItemKind::Plan(plan) = &chat.last().kind else {
            panic!()
        };
        assert_eq!(plan.steps[0].state, StepState::Done);
    }
}

#[test]
fn what_is_too_long_is_said() {
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        chat.ask("Work");
        chat.update("tool_call", command(agent, "c1", "make"));
        let long = "x".repeat(wire::MAX_MESSAGE);
        chat.update(
            "tool_call_update",
            with(
                output(agent, "c1", "completed", "", 0),
                json!({ "z": long }),
            ),
        );
        chat.until(|chat| chat.items(None).len() == 2 && chat.items(None)[1].state.is_finished());
        chat.text("agent_message_chunk", &long);
        chat.until(|chat| chat.items(None).len() == 3);
        assert!(matches!(chat.last().kind, ItemKind::Unknown(_)));
        let mut call = command(agent, "c2", "make");
        call["rawInput"]["z"] = long.into();
        // The choices come last.
        let options = permissions(agent);
        let line = format!(
            r#"{{"jsonrpc":"2.0","id":"ask-1","method":"session/request_permission","params":{{"sessionId":"{ID}","toolCall":{call},"options":{options}}}}}"#
        );
        writeln!(chat.says, "{line}").unwrap();
        chat.until(|chat| chat.needs_attention());
        let request = &chat.conversation.requests()[0];
        let RequestKind::Permission(asked) = &request.kind else {
            panic!()
        };
        assert_eq!(asked.incomplete, Some(Incomplete::TooLarge));
        assert!(request
            .choices()
            .all(|choice| choice.effect != Effect::Allow));
        let refuse = request.choices().next().unwrap().id.clone();
        let reply = chat.choose(refuse.as_str(), None);
        assert_eq!(reply["outcome"]["optionId"], refuse.as_str());
    }
}

// --- Requests --------------------------------------------------------------

#[test]
fn a_permission_shows_everything_and_offers_what_came_with_it() {
    let mut chat = Chat::new(Grok);
    chat.ask("Work");
    let mut call = command(Grok, "c1", "make; rm x");
    call["rawInput"]["is_background"] = true.into();
    chat.permission(call);
    let request = &chat.conversation.requests()[0];
    assert_eq!(request.item, Some("c1".into()));
    let RequestKind::Permission(asked) = &request.kind else {
        panic!()
    };
    assert_eq!(
        asked.subjects[0],
        Subject::Command {
            command: "make; rm x".into(),
            directory: None
        }
    );
    assert!(
        matches!(&asked.subjects[1], Subject::Other { content, .. } if content.contains("is_background"))
    );
    assert_eq!(
        (asked.reason.clone(), asked.incomplete),
        (Some("Why".into()), None)
    );
    let choices: Vec<_> = request
        .choices()
        .map(|choice| {
            (
                choice.id.as_str(),
                choice.effect,
                choice.lasts,
                choice.takes_reason,
            )
        })
        .collect();
    assert_eq!(
        choices,
        [
            ("always-allow", Effect::Allow, Lasts::Always, false),
            (
                "allow-edits-session",
                Effect::Allow,
                Lasts::Conversation,
                false
            ),
            ("allow-once", Effect::Allow, Lasts::Once, false),
            ("reject-once", Effect::Refuse, Lasts::Once, true),
            ("reject-always", Effect::Refuse, Lasts::Always, false),
        ]
    );
    let label = |id: &str| {
        request
            .choices()
            .find(|choice| choice.id.as_str() == id)
            .unwrap()
            .label
            .clone()
    };
    assert_eq!(label("always-allow"), Some("Always for shells".into()));

    // The same press never counts twice, and only for this request.
    let reply = chat.choose("reject-once", Some("Not now"));
    assert_eq!(
        reply,
        json!({
            "outcome": { "outcome": "selected", "optionId": "reject-once" },
            "_meta": { "followup_message": "Not now" },
        })
    );
    let content = json!([{ "type": "content", "content": { "type": "text", "text": "Refused" } }]);
    chat.update(
        "tool_call_update",
        json!({ "toolCallId": "c1", "status": "failed", "content": content }),
    );
    chat.until(|chat| chat.items(None)[1].state == ItemState::Refused);
    let ended = |event: &&Event| matches!(event, Event::RequestEnded(_));
    assert_eq!(chat.seen.iter().filter(ended).count(), 1);
}

#[test]
fn allowing_and_refusing_say_just_that() {
    let mut chat = Chat::new(Antigravity);
    chat.ask("Work");
    let diff = json!([{ "type": "diff", "path": "/w/a", "newText": "one" }]);
    chat.permission(json!({
        "toolCallId": "e1", "name": "write_file", "kind": "edit", "content": diff,
        "rawInput": { "Path": "/w/a", "Content": "one", "Overwrite": true },
    }));
    let RequestKind::Permission(asked) = &chat.conversation.requests()[0].kind else {
        panic!()
    };
    assert_eq!(asked.subjects.len(), 1);
    assert!(matches!(&asked.subjects[0], Subject::Changes(changes) if changes.len() == 1));
    let reply = chat.choose("allow", None);
    assert_eq!(
        reply,
        json!({ "outcome": { "outcome": "selected", "optionId": "allow" } })
    );

    chat.request(
        "ask-2",
        "session/request_permission",
        json!({
            "toolCall": command(Antigravity, "c1", "make"), "options": permissions(Antigravity),
        }),
    );
    let reply = chat.choose("deny", None);
    assert_eq!(
        reply,
        json!({ "outcome": { "outcome": "selected", "optionId": "deny" } })
    );
    chat.update(
        "tool_call_update",
        json!({
            "toolCallId": "c1", "status": "failed", "rawOutput": "user denied permission",
        }),
    );
    chat.until(|chat| chat.items(None).back().unwrap().state == ItemState::Refused);
    assert!(chat.tool("c1").output.is_empty());
}

#[test]
fn what_is_not_understood_can_only_be_refused() {
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        let asked = chat.ask("Work");
        // Nothing is known about what would be allowed.
        chat.request(
            1,
            "session/request_permission",
            json!({
                "toolCall": { "toolCallId": "x1", "title": "strange" },
                "options": [{ "optionId": "yes", "name": "Yes", "kind": "allow_once" }],
            }),
        );
        let request = &chat.conversation.requests()[0];
        let RequestKind::Permission(permission) = &request.kind else {
            panic!()
        };
        assert_eq!(permission.incomplete, Some(Incomplete::Missing));
        let choices: Vec<_> = request.choices().map(|choice| choice.id.clone()).collect();
        assert_eq!(choices.len(), 1);
        let reply = chat.choose(choices[0].as_str(), None);
        assert_eq!(reply, json!({ "outcome": { "outcome": "cancelled" } }));
        assert_eq!(chat.hear()["method"], "session/cancel");
        chat.finish(&asked, "cancelled");
        chat.idle(Outcome::Stopped);

        chat.request(2, "terminal/create", json!({ "command": "rm" }));
        assert!(matches!(
            chat.conversation.requests()[0].kind,
            RequestKind::Unknown { .. }
        ));
        assert_eq!(chat.choose("refuse", None)["code"], -32601);

        let forms = [
            json!({ "mode": "url", "url": "https://example.com", "message": "Go" }),
            json!({ "mode": "form", "message": "Go", "requestedSchema": {
                "properties": { "a": { "type": "object" } } } }),
            json!({ "mode": "form", "message": "Go" }),
        ];
        for (index, params) in forms.into_iter().enumerate() {
            chat.request(3 + index, "elicitation/create", params);
            assert!(matches!(&chat.conversation.requests()[0].kind,
                RequestKind::Unknown { name, .. } if name.as_str() == "Go"));
            assert_eq!(chat.choose("refuse", None), json!({ "action": "decline" }));
        }
    }
}

/// Whether the user can allow the call.
fn may_allow(agent: Agent, name: &str, call: Value) -> bool {
    let mut chat = Chat::new(agent);
    chat.ask("Work");
    let named = match agent {
        Grok => json!({ "_meta": { "x.ai/tool": { "name": name } } }),
        Antigravity => json!({ "name": name }),
    };
    let call = with(json!({ "toolCallId": "c1", "title": "Do it" }), call);
    chat.permission(with(call, named));
    let request = &chat.conversation.requests()[0];
    let RequestKind::Permission(asked) = &request.kind else {
        panic!()
    };
    let allows = request
        .choices()
        .any(|choice| choice.effect == Effect::Allow);
    assert_eq!(asked.incomplete, (!allows).then_some(Incomplete::Missing));
    allows
}

#[test]
fn a_call_that_does_not_say_what_it_does_cannot_be_allowed() {
    let input = |input: Value| json!({ "rawInput": input });
    let diff =
        |diff: Value| json!({ "rawInput": { "variant": "x" }, "kind": "edit", "content": [diff] });
    for (agent, name, call) in [
        (Grok, "run_terminal_command", json!({})),
        (Grok, "run_terminal_command", input(json!({}))),
        (
            Grok,
            "run_terminal_command",
            input(json!({ "variant": "Bash", "command": " " })),
        ),
        (
            Grok,
            "run_terminal_command",
            input(json!({ "variant": "Bash", "script": "rm" })),
        ),
        (Grok, "web_fetch", json!({})),
        (
            Grok,
            "web_fetch",
            input(json!({ "variant": "WebFetch", "url": "" })),
        ),
        (Grok, "web_search", input(json!({ "variant": "WebSearch" }))),
        (
            Grok,
            "grep",
            input(json!({ "variant": "Grep", "path": "/a" })),
        ),
        (Grok, "read_file", input(json!({ "variant": "ReadFile" }))),
        (Grok, "list_dir", input(json!({ "variant": "ListDir" }))),
        (Grok, "search_replace", json!({})),
        (
            Grok,
            "search_replace",
            input(json!({ "file_path": "/a", "old_string": "x" })),
        ),
        (
            Grok,
            "search_replace",
            input(json!({ "file_path": "/a", "new_string": "x" })),
        ),
        (
            Grok,
            "search_replace",
            input(json!({ "old_string": "x", "new_string": "y" })),
        ),
        (
            Grok,
            "search_replace",
            diff(json!({ "type": "diff", "path": "/a", "oldText": "x" })),
        ),
        (
            Grok,
            "search_replace",
            diff(json!({ "type": "diff", "oldText": "x", "newText": "y" })),
        ),
        (Grok, "strange", input(json!(""))),
        (Antigravity, "run_command", json!({})),
        (
            Antigravity,
            "run_command",
            input(json!({ "toolSummary": "Build" })),
        ),
        (
            Antigravity,
            "run_command",
            input(json!({ "CommandLine": "", "Cwd": "/a" })),
        ),
        (
            Antigravity,
            "read_file",
            input(json!({ "toolSummary": "Read" })),
        ),
        (
            Antigravity,
            "write_file",
            input(json!({ "Path": "/a", "Overwrite": true })),
        ),
        (Antigravity, "write_file", input(json!({ "Content": "x" }))),
        (
            Antigravity,
            "edit_file",
            input(json!({ "Path": "/a", "Target": "x" })),
        ),
        (
            Antigravity,
            "edit_file",
            input(json!({ "Path": "/a", "Replacement": "x" })),
        ),
        (
            Antigravity,
            "write_file",
            diff(json!({ "type": "diff", "path": "/a" })),
        ),
    ] {
        assert!(!may_allow(agent, name, call.clone()), "{name} {call}");
    }
}

#[test]
fn an_empty_text_that_is_there_can_be_allowed() {
    let input = |input: Value| json!({ "rawInput": input });
    let diff = |diff: Value| json!({ "kind": "edit", "content": [diff] });
    for (agent, name, call) in [
        (
            Grok,
            "run_terminal_command",
            input(json!({ "variant": "Bash", "command": "make" })),
        ),
        (
            Grok,
            "web_fetch",
            input(json!({ "variant": "WebFetch", "url": "https://a.example" })),
        ),
        (
            Grok,
            "web_search",
            input(json!({ "variant": "WebSearch", "query": "x" })),
        ),
        (
            Grok,
            "grep",
            input(json!({ "variant": "Grep", "pattern": "x" })),
        ),
        (
            Grok,
            "read_file",
            input(json!({ "variant": "ReadFile", "target_file": "/a" })),
        ),
        (
            Grok,
            "list_dir",
            input(json!({ "variant": "ListDir", "target_directory": "/a" })),
        ),
        (
            Grok,
            "search_replace",
            input(json!({ "file_path": "/a", "old_string": "x", "new_string": "" })),
        ),
        (
            Grok,
            "search_replace",
            input(json!({ "file_path": "/a", "old_string": "", "new_string": "x" })),
        ),
        (
            Grok,
            "search_replace",
            diff(json!({ "type": "diff", "path": "/a", "oldText": "x", "newText": "" })),
        ),
        (
            Grok,
            "search_replace",
            diff(json!({ "type": "diff", "path": "/a", "newText": "x" })),
        ),
        (Grok, "weather", input(json!({ "city": "Here" }))),
        (
            Antigravity,
            "run_command",
            input(json!({ "CommandLine": "make" })),
        ),
        (Antigravity, "read_file", input(json!({ "Path": "/a" }))),
        (
            Antigravity,
            "write_file",
            input(json!({ "Path": "/a", "Content": "" })),
        ),
        (
            Antigravity,
            "edit_file",
            input(json!({ "Path": "/a", "Target": "x", "Replacement": "" })),
        ),
        (
            Antigravity,
            "write_file",
            diff(json!({ "type": "diff", "path": "/a", "newText": "" })),
        ),
    ] {
        assert!(may_allow(agent, name, call.clone()), "{name} {call}");
    }
}

#[test]
fn an_answer_to_a_request_that_ended_is_refused() {
    let mut chat = Chat::new(Grok);
    chat.ask("Work");
    chat.permission(command(Grok, "c1", "make"));
    let ticket = chat.conversation.requests()[0].ticket();
    let choice = Answer::Choice {
        choice: "allow-once".into(),
        reason: None,
    };
    let action = chat.conversation.answer(ticket, choice).unwrap();
    chat.own(
        "_x.ai/session_notification",
        "interaction_resolved",
        json!({ "tool_call_id": "c1" }),
    );
    chat.settle();
    chat.act(action);
    // Only the next message shows that nothing was sent.
    let stop = chat.conversation.stop().unwrap();
    chat.act(stop);
    assert_eq!(chat.hear()["method"], "session/cancel");
    let withdrawn = |event: &Event| matches!(event, Event::AnswerRefused { error, .. } if *error.reason() == Reason::Withdrawn);
    chat.settle();
    assert!(chat.seen.iter().any(withdrawn));
}

#[test]
fn grok_questions_are_answered_by_label_and_in_own_words() {
    let mut chat = Chat::new(Grok);
    chat.ask("Work");
    let questions = json!([
        { "question": "Fruit?", "options": [{ "label": "Fig", "description": "Sweet" }, { "label": "Plum", "preview": "o" }], "multiSelect": true },
        { "question": "Name?", "options": [{ "label": "A" }], "multiSelect": null },
        { "question": "More?", "options": [{ "label": "B" }] },
    ]);
    let call = json!({
        "toolCallId": "q1", "title": "ask_user_question", "rawInput": { "questions": questions },
        "_meta": { "x.ai/tool": { "name": "ask_user_question" } },
    });
    chat.update("tool_call", call.clone());
    let params = json!({ "toolCallId": "q1", "questions": questions, "mode": "default" });
    chat.request(7, "_x.ai/ask_user_question", params.clone());
    assert_eq!(chat.conversation.requests()[0].item, Some("q1".into()));
    let reply = |question: &str, selected: &[&str], written: Option<&str>| Reply {
        question: question.into(),
        selected: selected.iter().map(|option| (*option).into()).collect(),
        written: written.map(Text::from),
    };
    let replies = vec![
        reply("0", &["0", "1"], None),
        reply("1", &[], Some("Someone")),
    ];
    let sent = chat.answer(Answer::Replies(replies.clone()));
    assert_eq!(
        sent,
        json!({
            "outcome": "accepted",
            "answers": { "Fruit?": ["Fig", "Plum"], "Name?": ["Other"] },
            "annotations": { "Name?": { "notes": "Someone" } },
        })
    );
    chat.update(
        "tool_call_update",
        json!({ "toolCallId": "q1", "status": "completed" }),
    );
    chat.until(|chat| chat.items(None)[1].state == ItemState::Done);
    let ItemKind::Question(record) = &chat.item("q1").kind else {
        panic!()
    };
    assert_eq!(record.replies, replies);

    chat.request(
        8,
        "_x.ai/ask_user_question",
        with(params, json!({ "toolCallId": "q2" })),
    );
    assert_eq!(chat.answer(Answer::Skip), json!({ "outcome": "cancelled" }));
    chat.until(|chat| {
        matches!(&chat.items(None).back().unwrap().kind,
        ItemKind::Question(record) if record.skipped)
    });

    // The same from the history.
    let (mut again, asked) = Chat::loading(Grok);
    let told = "User has answered your questions: \"Fruit?\"=\"Fig, Plum\", \"Name?\"=\"Other\" user notes: Someone. You can now continue with the user's answers in mind.";
    let content = json!([{ "type": "content", "content": { "type": "text", "text": told } }]);
    again.update(
        "tool_call",
        with(call, json!({ "status": "completed", "content": content })),
    );
    again.opened(&asked);
    let ItemKind::Question(record) = &again.item("q1").kind else {
        panic!()
    };
    assert_eq!(record.replies, replies);
}

#[test]
fn the_steps_of_antigravity_show_as_one_list() {
    let mut chat = Chat::new(Antigravity);
    chat.ask("Work");
    let mut call = |id: &str, status: &str, first: &str, second: &str| {
        let steps = json!([
            { "title": "red", "status": first }, { "title": "blue", "status": second },
        ]);
        let input = json!({ "steps": steps });
        chat.update(
            "tool_call",
            json!({ "toolCallId": id, "name": "update_steps", "rawInput": input, "status": "in_progress" }),
        );
        chat.update(
            "tool_call_update",
            json!({ "toolCallId": id, "status": status }),
        );
    };
    call("s1", "completed", "in_progress", "pending");
    call("s2", "completed", "done", "in_progress");
    call("s3", "failed", "done", "done");
    chat.until(|chat| chat.items(None).len() == 3);
    let items = chat.conversation.items(None);
    let ItemKind::Plan(list) = &items[1].kind else {
        panic!("{items:?}")
    };
    let states: Vec<_> = list.steps.iter().map(|step| step.state).collect();
    assert_eq!(states, [StepState::Done, StepState::Running]);
    assert_eq!(list.steps[0].text, "red".into());
    // What failed is told, and leaves the list as it was.
    assert_eq!(items[2].state, ItemState::Failed);
}

#[test]
fn a_form_is_answered_field_by_field() {
    let mut chat = Chat::new(Antigravity);
    let asked = chat.ask("Work");
    let input = json!({ "questions": [{ "question": "Fruit?", "options": ["Fig", "Plum"], "is_multi_select": false }] });
    chat.update(
        "tool_call",
        json!({ "toolCallId": "q1", "name": "ask_question", "rawInput": input }),
    );
    let schema = json!({ "type": "object", "required": ["count"], "properties": {
        "q1": { "type": "string", "title": "Fruit?", "oneOf": [{ "const": "1", "title": "Fig" }, { "const": "2", "title": "Plum" }] },
        "q1_other": { "type": "string", "title": "Other", "description": "Own" },
        "count": { "type": "integer", "title": "Count" },
        "size": { "type": "number" },
        "sure": { "type": "boolean" },
        "many": { "type": "array", "items": { "type": "string", "enum": ["a", "b"] } },
        "word": { "type": "string" },
    } });
    let params = json!({ "mode": "form", "toolCallId": "q1", "message": "Please say", "requestedSchema": schema });
    chat.request("5", "elicitation/create", params.clone());
    let RequestKind::Questions(form) = &chat.conversation.requests()[0].kind else {
        panic!()
    };
    assert_eq!(form.text, Some("Please say".into()));
    let ids: Vec<_> = form
        .questions
        .iter()
        .map(|question| question.id.as_str())
        .collect();
    assert_eq!(ids, ["count", "many", "q1", "size", "sure", "word"]);
    assert_eq!(form.questions[2].options[1].label, "Plum".into());
    assert_eq!(form.questions[2].written, Written::Text);
    assert!(form.questions[0].required && !form.questions[2].required);
    let reply = |question: &str, selected: &[&str], written: Option<&str>| Reply {
        question: question.into(),
        selected: selected.iter().map(|option| (*option).into()).collect(),
        written: written.map(Text::from),
    };
    let sent = chat.answer(Answer::Replies(vec![
        reply("count", &[], Some(" 3 ")),
        reply("many", &["a", "b"], None),
        reply("q1", &[], Some("Pear")),
        reply("size", &[], Some("1.5")),
        reply("sure", &["false"], None),
        reply("word", &[], Some("yes")),
    ]));
    assert_eq!(
        sent,
        json!({ "action": "accept", "content": {
        "count": 3, "many": ["a", "b"], "q1_other": "Pear", "size": 1.5, "sure": false, "word": "yes",
    } })
    );
    chat.update(
        "tool_call_update",
        json!({ "toolCallId": "q1", "status": "completed" }),
    );
    chat.until(|chat| chat.items(None)[1].state == ItemState::Done);

    chat.request("6", "elicitation/create", params.clone());
    assert_eq!(chat.answer(Answer::Skip), json!({ "action": "decline" }));
    // One that is still open when the answer ends is over too.
    chat.request("7", "elicitation/create", params);
    chat.finish(&asked, "end_turn");
    chat.idle(Outcome::Completed);
    assert!(!chat.conversation.needs_attention());
    assert_eq!(chat.last().state, ItemState::Interrupted);
}

#[test]
fn a_plan_waits_for_its_approval() {
    let mut chat = Chat::new(Grok);
    chat.ask("Work");
    for (id, choice, reason, reply, state) in [
        (
            "p1",
            "revise",
            Some("Shorter"),
            json!({ "outcome": "cancelled", "feedback": "Shorter" }),
            ItemState::Refused,
        ),
        (
            "p2",
            "leave",
            None,
            json!({ "outcome": "abandoned" }),
            ItemState::Refused,
        ),
        (
            "p3",
            "approve",
            None,
            json!({ "outcome": "approved" }),
            ItemState::Done,
        ),
    ] {
        chat.update(
            "tool_call",
            json!({
                "toolCallId": id, "title": "exit_plan_mode", "rawInput": {},
                "_meta": { "x.ai/tool": { "name": "exit_plan_mode" } },
            }),
        );
        chat.request(
            id,
            "_x.ai/exit_plan_mode",
            json!({ "toolCallId": id, "planContent": "# Fig" }),
        );
        let RequestKind::Plan(plan) = &chat.conversation.requests()[0].kind else {
            panic!()
        };
        assert_eq!(plan.text.as_str(), "# Fig");
        assert_eq!(chat.state(id), ItemState::Running);
        assert_eq!(chat.choose(choice, reason), reply);
        chat.update(
            "tool_call_update",
            json!({ "toolCallId": id, "status": "completed" }),
        );
        chat.until(|chat| chat.item(&id.into()).unwrap().state == state);
        assert!(
            matches!(&chat.item(id).kind, ItemKind::Plan(plan) if plan.text.as_str() == "# Fig")
        );
    }
    chat.request("p4", "_x.ai/exit_plan_mode", json!({ "toolCallId": "p4" }));
    assert!(chat.conversation.requests()[0]
        .choices()
        .all(|choice| choice.effect != Effect::Allow));
}

// --- Work with a life of its own --------------------------------------------

fn spawn(chat: &mut Chat, background: bool) {
    chat.update("tool_call", json!({
        "toolCallId": "s1", "title": "spawn_subagent",
        "rawInput": { "description": "Look", "prompt": "Look around", "background": background },
        "_meta": { "x.ai/tool": { "name": "spawn_subagent" } },
    }));
    chat.own(
        "_x.ai/session_notification",
        "subagent_spawned",
        json!({
            "subagent_id": "child", "child_session_id": "child-session", "description": "Look",
            "subagent_type": "general-purpose", "effective_context_source": "new", "model": "big",
        }),
    );
}

/// The name and model of a subagent, and whether it is in the background.
/// Grok Build does not tell the effort.
fn facts(chat: &Chat, id: &str) -> (Option<String>, Option<String>, bool) {
    let task = chat.conversation.task(&id.into()).expect("a known task");
    assert_eq!(task.effort, None);
    let own = |text: &Option<Text>| text.as_ref().map(|text| text.as_str().to_owned());
    (own(&task.name), own(&task.model), task.background)
}

fn told(name: &str, model: &str, background: bool) -> (Option<String>, Option<String>, bool) {
    (Some(name.to_owned()), Some(model.to_owned()), background)
}

#[test]
fn the_program_says_whether_a_subagent_is_in_the_background() {
    let mut chat = Chat::new(Grok);
    chat.ask("Work");
    // A call that leaves it out begins one in the background, as the note of
    // the program says; the input that it completed says it itself.
    let calls = [
        (
            "a",
            json!({}),
            json!({ "subagentBackground": true }),
            None,
            true,
        ),
        (
            "b",
            json!({}),
            json!({ "subagentBackground": true }),
            Some(false),
            false,
        ),
        ("c", json!({}), json!({}), None, false),
    ];
    for (id, input, note, completed, _) in &calls {
        let input = with(
            json!({ "description": id, "prompt": "Look" }),
            input.clone(),
        );
        let tool = json!({ "x.ai/tool": { "name": "spawn_subagent" } });
        chat.update(
            "tool_call",
            json!({ "toolCallId": id, "title": "spawn_subagent", "rawInput": input,
                "_meta": with(tool.clone(), note.clone()) }),
        );
        if let Some(background) = completed {
            chat.update(
                "tool_call_update",
                json!({ "toolCallId": id, "title": id, "_meta": tool, "rawInput": {
                    "variant": "Task", "description": id, "prompt": "Look",
                    "run_in_background": background, "task_id": null } }),
            );
        }
        chat.own(
            "_x.ai/session_notification",
            "subagent_spawned",
            json!({ "subagent_id": format!("agent-{id}"), "child_session_id": id,
                "subagent_type": "explore", "description": id, "model": "gone" }),
        );
    }
    chat.until(|chat| chat.tasks().len() == 3);
    for (id, .., background) in calls {
        let known = facts(&chat, &format!("agent-{id}"));
        assert_eq!(known, told("explore", "gone", background), "{id}");
    }
}

/// It tells when it began one, and not how that ended.
#[test]
fn a_subagent_of_antigravity_is_only_a_call() {
    let mut chat = Chat::new(Antigravity);
    chat.ask("Work");
    for (kind, status) in [
        ("tool_call", "in_progress"),
        ("tool_call_update", "completed"),
    ] {
        chat.update(kind, json!({
            "toolCallId": "s1", "name": "invoke_subagent", "title": "Invoking subagent",
            "status": status, "kind": "other",
            "rawInput": { "Model": "Big (Low)", "Prompt": "Look", "Role": "Scout", "TypeName": "research" },
        }));
    }
    chat.until(|chat| {
        chat.item(&"s1".into())
            .is_some_and(|item| item.state == ItemState::Done)
    });
    assert_eq!(chat.tool("s1").what, ToolUse::Delegate("Scout".into()));
    assert!(chat.conversation.tasks().is_empty());
}

#[test]
fn a_subagent_has_its_own_conversation() {
    let mut chat = Chat::new(Grok);
    let asked = chat.ask("Work");
    spawn(&mut chat, false);
    let said = |text: &str| json!({ "content": { "type": "text", "text": text } });
    chat.update_in(
        "child-session",
        "user_message_chunk",
        said("Look around"),
        Value::Null,
    );
    chat.update_in(
        "child-session",
        "agent_message_chunk",
        said("Found"),
        Value::Null,
    );
    chat.update_in(
        "unknown-session",
        "agent_message_chunk",
        said("Lost"),
        Value::Null,
    );
    let task = TaskId::from("child");
    chat.until(|chat| !chat.items(Some(&"child".into())).is_empty());
    assert_eq!(chat.tool("s1").task, Some(task.clone()));
    let known = chat.conversation.task(&task).unwrap();
    assert_eq!(
        (known.prompt.clone(), known.can_stop),
        (Some("Look around".into()), true)
    );
    assert_eq!(facts(&chat, "child"), told("general-purpose", "Big", false));

    // It asks for itself, in the name of the conversation.
    let mut call = command(Grok, "c1", "ls");
    call["_meta"]["x.ai/requestingSessionId"] = "child-session".into();
    chat.permission(call);
    assert_eq!(chat.conversation.requests()[0].task, Some(task.clone()));
    chat.choose("allow-once", None);

    let stop = chat.conversation.stop_task(&task).unwrap();
    chat.act(stop);
    let sent = chat.hear();
    assert_eq!(sent["method"], "_x.ai/subagent/cancel");
    assert_eq!(sent["params"]["subagentId"], "child");
    chat.own(
        "_x.ai/session_notification",
        "subagent_finished",
        json!({
            "subagent_id": "child", "status": "completed", "output": "Nothing",
        }),
    );
    chat.update("tool_call_update", json!({
        "toolCallId": "s1", "status": "completed",
        "rawOutput": { "type": "SubagentCompleted", "output": "Nothing", "subagent_id": "child" },
    }));
    chat.finish(&asked, "end_turn");
    chat.idle(Outcome::Completed);
    let known = chat.conversation.task(&task).unwrap();
    assert_eq!(
        (known.state, known.result.clone()),
        (TaskState::Done, Some("Nothing".into()))
    );
    assert_eq!(facts(&chat, "child"), told("general-purpose", "Big", false));
    assert_eq!(chat.state("s1"), ItemState::Done);
    let steps = chat.conversation.items(Some(&task));
    assert!(steps.iter().all(|item| item.state.is_finished()));
}

fn background(chat: &mut Chat, file: &Path) {
    chat.update("tool_call", command(Grok, "b1", "serve"));
    chat.own(
        "_x.ai/task_backgrounded",
        "task_backgrounded",
        json!({
            "tool_call_id": "b1", "task_id": "task-1", "command": "serve",
            "description": "Serve", "output_file": file,
        }),
    );
    chat.update("tool_call_update", json!({
        "toolCallId": "b1", "status": "completed",
        "content": [{ "type": "content", "content": { "type": "text", "text": "Background task" } }],
        "rawOutput": { "type": "BackgroundTaskStarted", "task_id": "task-1" },
    }));
}

fn completed(code: i32) -> Value {
    json!({ "task_snapshot": {
        "task_id": "task-1", "output": "one\ntwo\n", "exit_code": code, "explicitly_killed": false,
    } })
}

#[test]
fn a_background_command_goes_on_and_can_be_watched_and_stopped() {
    let mut chat = Chat::new(Grok);
    let file = chat.home.path().join("output");
    std::fs::write(&file, b"one\n\xc3").unwrap();
    let asked = chat.ask("Work");
    background(&mut chat, &file);
    chat.finish(&asked, "end_turn");
    chat.idle(Outcome::Completed);
    let task = TaskId::from("task-1");
    assert_eq!(chat.state("b1"), ItemState::Running);
    assert!(chat.tool("b1").output.is_empty());
    chat.act(Action::Follow {
        task: task.clone(),
        open: true,
    });
    chat.until(|chat| chat.task(&"task-1".into()).unwrap().output.head() == "one\n");
    std::fs::write(&file, "one\né\n").unwrap();
    chat.until(|chat| chat.task(&"task-1".into()).unwrap().output.head() == "one\né\n");
    let stop = chat.conversation.stop_task(&task).unwrap();
    chat.act(stop);
    let sent = chat.hear();
    assert_eq!(
        (&sent["method"], &sent["params"]["taskId"]),
        (&json!("_x.ai/task/kill"), &json!("task-1"))
    );
    chat.own("_x.ai/task_completed", "task_completed", completed(1));
    chat.until(|chat| chat.task(&"task-1".into()).unwrap().state == TaskState::Failed);
    assert_eq!(
        chat.conversation.task(&task).unwrap().output.head(),
        "one\ntwo\n"
    );
    assert_eq!(chat.state("b1"), ItemState::Failed);
}

#[test]
fn the_agent_may_go_on_by_itself() {
    let mut chat = Chat::new(Grok);
    let asked = chat.ask("Work");
    let turn = |id: &str| json!({ "promptId": id });
    let said = |text: &str| json!({ "content": { "type": "text", "text": text } });
    chat.update_in(ID, "agent_message_chunk", said("One"), turn("p1"));
    chat.respond(
        &asked,
        json!({ "stopReason": "end_turn", "_meta": turn("p1") }),
    );
    chat.idle(Outcome::Completed);
    // Something late begins nothing.
    chat.update_in(ID, "agent_message_chunk", said("?"), turn("p1"));
    chat.settle();
    assert_eq!(
        *chat.conversation.activity(),
        Activity::Idle(Outcome::Completed)
    );
    chat.update_in(ID, "agent_message_chunk", said("Two"), turn("task-1"));
    chat.until(|chat| *chat.activity() == Activity::Working);
    let ended = json!({ "prompt_id": "task-1", "stop_reason": "end_turn" });
    chat.own("_x.ai/session_notification", "turn_completed", ended);
    chat.idle(Outcome::Completed);
}

#[test]
fn tasks_of_the_history_do_not_run_any_more() {
    for ends in [true, false] {
        let (mut chat, asked) = Chat::loading(Grok);
        let file = chat.home.path().join("output");
        background(&mut chat, &file);
        spawn(&mut chat, true);
        let said = json!({ "content": { "type": "text", "text": "Look around" } });
        chat.update_in(
            "child-session",
            "user_message_chunk",
            said.clone(),
            Value::Null,
        );
        chat.update_in("child-session", "agent_message_chunk", said, Value::Null);
        if ends {
            chat.own("_x.ai/session/update", "task_completed", completed(0));
        }
        chat.opened(&asked);
        let task = chat.conversation.task(&"task-1".into()).unwrap();
        assert_eq!(
            task.state,
            if ends {
                TaskState::Done
            } else {
                TaskState::Lost
            }
        );
        assert!(!task.can_stop);
        assert_eq!(
            chat.state("b1"),
            if ends {
                ItemState::Done
            } else {
                ItemState::Interrupted
            }
        );
        let child = chat.conversation.task(&"child".into()).unwrap();
        assert_eq!(child.state, TaskState::Lost);
        assert_eq!(facts(&chat, "child"), told("general-purpose", "Big", true));
        assert!(task.background);
        assert_eq!(chat.conversation.items(Some(&child.id)).len(), 1);
    }
}

// --- Settings --------------------------------------------------------------

#[test]
fn a_model_has_its_maker_and_grok_tells_its_context() {
    let facts = |chat: &Chat| -> Vec<_> {
        let models = chat.option(OptionKind::Model).values.iter();
        models
            .map(|value| {
                let facts = &value.model;
                assert!(facts.price.is_none() && facts.provider.is_none());
                (value.name.to_string(), facts.maker, facts.context)
            })
            .collect()
    };
    let models = |values: &[(&str, &str)]| {
        let values = values
            .iter()
            .map(|(id, name)| json!({ "value": id, "name": name }));
        json!([{ "id": "model", "name": "Model", "category": "model", "type": "select",
            "currentValue": values.clone().next().unwrap()["value"],
            "options": values.collect::<Vec<_>>() }])
    };
    let mut chat = Chat::start(Antigravity, |_| {});
    let asked = chat.greet();
    let options = models(&[
        ("gemini-4-neon", "Gemini Neon"),
        ("gemini-pro-orchestrator", "Orchestrator (Carbon)"),
        ("claude-opus-5-5", "Claude Opus 5.5"),
    ]);
    chat.respond(&asked, json!({ "sessionId": ID, "configOptions": options }));
    chat.idle(Outcome::None);
    let google = Some(Maker::Google);
    assert_eq!(
        facts(&chat),
        [
            ("Gemini Neon".to_owned(), google, None),
            ("Orchestrator (Carbon)".to_owned(), google, None),
            ("Claude Opus 5.5".to_owned(), Some(Maker::Anthropic), None),
        ]
    );

    let mut chat = Chat::start(Grok, |_| {});
    let asked = chat.greet();
    let options = models(&[("grok-4.7", "Grok 4.7")]);
    let known = json!({ "modelId": "grok-4.7", "name": "Grok 4.7", "_meta": {
        "totalContextTokens": 256_000, "contextWindows": [256_000, 500_000] } });
    let known = json!({ "currentModelId": "grok-4.7", "availableModels": [known] });
    chat.respond(
        &asked,
        json!({ "sessionId": ID, "models": known, "configOptions": options }),
    );
    chat.idle(Outcome::None);
    let grok = [("Grok 4.7".to_owned(), Some(Maker::XAi), Some(256_000))];
    assert_eq!(facts(&chat), grok);
    // What is told later has no sizes with it.
    chat.update("config_option_update", json!({ "configOptions": options }));
    chat.update("current_mode_update", json!({ "currentModeId": "plan" }));
    chat.until(|chat| chat.option(OptionKind::Mode).unwrap().current == Some("plan".into()));
    assert_eq!(facts(&chat), grok);
}

#[test]
fn settings_change_when_the_program_says_so() {
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        let asked = chat.set(OptionKind::Effort, "high");
        assert_eq!(asked["method"], "session/set_config_option");
        assert_eq!(
            asked["params"],
            json!({ "sessionId": ID, "configId": "effort-1", "value": "high" })
        );
        assert_eq!(chat.current(OptionKind::Effort), Some("low"));
        chat.respond(
            &asked,
            json!({ "configOptions": options(agent, "big", "high", "default") }),
        );
        chat.until(|chat| chat.option(OptionKind::Effort).unwrap().current == Some("high".into()));

        let asked = chat.set(OptionKind::Model, "small");
        chat.respond_error(&asked, json!({ "code": -1, "message": "No" }));
        chat.until(|chat| chat.option(OptionKind::Model).unwrap().refused().is_some());
        assert_eq!(chat.current(OptionKind::Model), Some("big"));

        let changed = options(agent, "small", "high", "default");
        chat.update("config_option_update", json!({ "configOptions": changed }));
        chat.until(|chat| chat.option(OptionKind::Model).unwrap().current == Some("small".into()));

        let kind = if agent == Grok {
            OptionKind::Mode
        } else {
            OptionKind::Permission
        };
        chat.update("current_mode_update", json!({ "currentModeId": "plan" }));
        chat.until(|chat| chat.option(kind).unwrap().current == Some("plan".into()));
    }
    let mut chat = Chat::new(Grok);
    let told = chat.set(OptionKind::Permission, "bypassPermissions");
    assert_eq!(told["method"], "_x.ai/yolo_mode_changed");
    assert_eq!(
        told["params"],
        json!({
            "sessionId": ID, "yolo_mode": true, "auto_mode": false, "permission_mode": "always-approve",
        })
    );
    chat.until(|chat| {
        chat.option(OptionKind::Permission)
            .unwrap()
            .current
            .is_some()
    });
    assert!(
        chat.option(OptionKind::Permission)
            .current_value()
            .unwrap()
            .skips_approvals
    );
}

// --- The end ---------------------------------------------------------------

#[test]
fn closing_lets_an_idle_program_end_by_itself() {
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        let connection = chat.connection.take().unwrap();
        let closing = std::thread::spawn(move || {
            let began = Instant::now();
            connection.close(LIMIT);
            began.elapsed()
        });
        assert_eq!(chat.hear(), "end of input");
        chat.order("exit 0");
        assert!(closing.join().unwrap() < LIMIT / 4);
        assert!(chat.events.recv().is_err(), "nothing is reported about it");
    }
}

#[cfg(unix)]
#[test]
fn closing_stops_an_answer_and_ends_what_runs_in_the_background() {
    let is_running = |pid: u64| {
        let output = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let state = String::from_utf8(output.stdout).unwrap();
        !state.trim().is_empty() && !state.trim().starts_with('Z')
    };
    for agent in BOTH {
        let mut chat = Chat::new(agent);
        chat.ask("Work");
        chat.permission(command(agent, "c1", "make"));
        chat.order("child");
        let child = chat.hear().as_u64().unwrap();
        assert!(is_running(child));
        let connection = chat.connection.take().unwrap();
        // It is heard meanwhile: Windows drops what was not read when a program is
        // ended.
        let closing = std::thread::spawn(move || {
            let began = Instant::now();
            connection.close(Duration::from_secs(1));
            began.elapsed()
        });
        // The request got no answer.
        assert_eq!(chat.hear()["method"], "session/cancel");
        assert_eq!(chat.hear(), "end of input");
        assert!(closing.join().unwrap() < Duration::from_millis(1500));
        assert!(!is_running(child));
    }
}

// --- Privacy ---------------------------------------------------------------

#[test]
fn no_content_reaches_debug_or_an_error() {
    const MARKER: &str = "MARKER-0451";
    for agent in BOTH {
        let (mut chat, asked) = Chat::loading(agent);
        chat.text("user_message_chunk", MARKER);
        chat.text("agent_message_chunk", MARKER);
        chat.opened(&asked);
        chat.ask(MARKER);
        chat.text("agent_thought_chunk", MARKER);
        chat.update("tool_call", command(agent, MARKER, MARKER));
        chat.update(
            "tool_call_update",
            output(agent, MARKER, "completed", MARKER, 1),
        );
        chat.update("plan", json!({ "entries": [{ "content": MARKER }] }));
        chat.update(MARKER, json!({ "content": MARKER }));
        if agent == Grok {
            spawn(&mut chat, true);
            chat.own("_x.ai/task_backgrounded", "task_backgrounded", json!({
                "task_id": MARKER, "command": MARKER, "description": MARKER, "output_file": MARKER,
            }));
        }
        chat.request(MARKER, "elicitation/create", json!({
            "mode": "form", "message": MARKER,
            "requestedSchema": { "properties": { MARKER: { "type": "string", "title": MARKER } } },
        }));
        chat.permission(with(
            command(agent, "c2", MARKER),
            json!({ "title": MARKER }),
        ));
        chat.request(9, MARKER, json!({ MARKER: MARKER }));
        chat.until(|chat| chat.requests().len() == 3);
        let asked = chat.set(OptionKind::Model, "small");
        chat.respond_error(&asked, json!({ "code": -1, "message": MARKER }));
        chat.until(|chat| chat.option(OptionKind::Model).unwrap().refused().is_some());
        chat.order(&format!("errors {MARKER}"));
        chat.order("exit 1");
        let error = chat.over();
        assert!(error.detail().is_some_and(|detail| detail.contains(MARKER)));
        for text in [
            format!("{:?}", chat.seen),
            format!("{:#?}", chat.conversation),
            format!("{error} {error:?}"),
        ] {
            assert!(!text.contains(MARKER), "{text}");
        }
    }
}

#[test]
fn an_answer_tells_its_model_and_nothing_that_is_not_told() {
    let mut chat = Chat::new(Grok);
    let asked = chat.ask("hello");
    chat.update(
        "agent_message_chunk",
        json!({ "content": { "type": "text", "text": "Hi" } }),
    );
    chat.finish(&asked, "end_turn");
    chat.until(|chat| chat.items(None).iter().any(|item| item.made.is_some()));
    let made = chat
        .conversation
        .items(None)
        .back()
        .unwrap()
        .made
        .clone()
        .unwrap();
    assert!(made.model.is_some());
    assert_eq!((made.effort, made.written), (None, None));
}
