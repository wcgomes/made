//! The connection to Claude Code, against a program that says what the test
//! wants. No content here comes from a real conversation.

mod provider_usage;
mod rewind;
mod servers;

use std::cell::Cell;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use made_chat::*;
use serde_json::{json, Value};

const LIMIT: Duration = Duration::from_secs(20);
const RESUMED: &str = "0b5e2f7c-7a61-4c0e-9f55-3f6f0a3c1d11";

/// A tab with the program on the other side.
struct Chat {
    conversation: Conversation,
    connection: Option<Box<dyn Connection>>,
    events: Receiver<Event>,
    /// All events so far.
    seen: Vec<Event>,
    home: tempfile::TempDir,
    says: TcpStream,
    hears: BufReader<TcpStream>,
    start: Value,
    settings: Value,
    lines: Cell<u32>,
    listener: TcpListener,
    /// The last question about the context in use.
    context: Option<Value>,
    /// The last question about the cost.
    cost: Option<Value>,
    /// The last question about the servers.
    servers: Option<Value>,
    /// The requests for a name.
    naming: Vec<Value>,
}

fn open_with(home: &Path, change: impl FnOnce(&mut Open)) -> (Open, TcpListener) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut open = Open {
        program: env!("CARGO_BIN_EXE_made-chat-scripted-agent").into(),
        arguments: Vec::new(),
        folder: home.join("work"),
        environment: vec![
            ("MADE_TEST_PORT".into(), port.to_string().into()),
            ("CLAUDE_CONFIG_DIR".into(), home.join("claude").into()),
        ],
        conversation: None,
        branch: None,
        options: Vec::new(),
    };
    std::fs::create_dir_all(&open.folder).unwrap();
    std::fs::create_dir_all(home.join("claude/projects/project")).unwrap();
    change(&mut open);
    (open, listener)
}

impl Chat {
    /// The program has started and said nothing yet.
    fn start(change: impl FnOnce(&mut Open)) -> Self {
        Self::start_in(tempfile::tempdir().unwrap(), change)
    }

    fn start_in(home: tempfile::TempDir, change: impl FnOnce(&mut Open)) -> Self {
        let (open, listener) = open_with(home.path(), change);
        let (sender, events) = channel();
        let connection = claude::open(open, sender, Arc::new(|_| {})).unwrap();
        let (says, _) = listener.accept().unwrap();
        says.set_read_timeout(Some(LIMIT)).unwrap();
        let mut chat = Self {
            conversation: Conversation::new(),
            connection: Some(connection),
            events,
            seen: Vec::new(),
            home,
            hears: BufReader::new(says.try_clone().unwrap()),
            says,
            start: Value::Null,
            settings: json!({}),
            lines: Cell::new(0),
            listener,
            context: None,
            cost: None,
            servers: None,
            naming: Vec::new(),
        };
        chat.start = chat.hear();
        chat
    }

    /// The program was started once more, in the place of the one before.
    fn again(&mut self) {
        let (says, _) = self.listener.accept().unwrap();
        says.set_read_timeout(Some(LIMIT)).unwrap();
        self.hears = BufReader::new(says.try_clone().unwrap());
        self.says = says;
        self.start = self.hear();
    }

    /// A new conversation, open and idle.
    fn new() -> Self {
        let mut chat = Self::start(|_| {});
        chat.greet(json!({}));
        chat.until(|chat| *chat.activity() == Activity::Idle(Outcome::None));
        chat.settings();
        chat
    }

    /// A stored conversation, open and idle.
    fn resumed(home: tempfile::TempDir) -> Self {
        let mut chat = Self::start_in(home, |open| open.conversation = Some(RESUMED.into()));
        chat.greet(json!({}));
        chat.until(|chat| *chat.activity() == Activity::Idle(Outcome::None));
        chat.settings();
        chat
    }

    /// The first answer of the program, changed by `other`.
    fn greet(&mut self, other: Value) {
        let asked = self.hear();
        assert_eq!(asked["request"]["subtype"], "initialize");
        assert_eq!(asked["request"]["promptSuggestions"], true);
        self.settings = self.hear();
        assert_eq!(self.settings["request"]["subtype"], "get_settings");
        let mut body = json!({
            "claude_code_version": "2.1.400",
            "current_permission_mode": "default",
            "account": { "apiProvider": "firstParty", "email": "someone" },
            "models": [
                {
                    "value": "default", "resolvedModel": "claude-big-1",
                    "displayName": "Default", "description": "Big",
                    "supportedEffortLevels": ["low", "xhigh"], "supportsAutoMode": true,
                },
                { "value": "small", "resolvedModel": "claude-small-1", "displayName": "Small" },
            ],
            "commands": [
                { "name": "compact", "description": "Shorten", "argumentHint": "[what]", "builtin": true },
                { "name": "tidy", "description": "Tidy up", "argumentHint": "" },
                { "name": "focus", "description": "", "builtin": true },
                { "name": "__remote-workflow", "description": "" },
            ],
        });
        for (key, value) in other.as_object().unwrap() {
            body[key] = value.clone();
        }
        self.respond(&asked, body);
    }

    fn settings(&mut self) {
        let asked = self.settings.clone();
        self.respond(&asked, settings("claude-big-1", json!("low")));
        self.until(|chat| {
            chat.option(OptionKind::Effort)
                .is_some_and(|effort| effort.current == Some("low".into()))
        });
    }

    fn respond(&mut self, asked: &Value, body: Value) {
        assert_eq!(asked["type"], "control_request");
        let id = &asked["request_id"];
        self.say(json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": id, "response": body },
        }));
    }

    fn respond_error(&mut self, asked: &Value, error: &str) {
        let id = &asked["request_id"];
        self.say(json!({
            "type": "control_response",
            "response": { "subtype": "error", "request_id": id, "error": error },
        }));
    }

    fn say(&mut self, message: Value) {
        writeln!(self.says, "{message}").unwrap();
    }

    fn order(&mut self, order: &str) {
        writeln!(self.says, "!{order}").unwrap();
    }

    /// The next message that the program received. The questions about the
    /// context and the servers come beside the others and are kept aside.
    fn hear(&mut self) -> Value {
        loop {
            let message = self.hear_all();
            match message["request"]["subtype"].as_str() {
                Some("get_context_usage") => self.context = Some(message),
                Some("get_session_cost") => self.cost = Some(message),
                Some("mcp_status") => self.servers = Some(message),
                Some("generate_session_title") => self.naming.push(message),
                _ => return message,
            }
        }
    }

    fn hear_all(&mut self) -> Value {
        let mut line = String::new();
        self.hears.read_line(&mut line).unwrap();
        assert!(!line.is_empty(), "the program ended");
        serde_json::from_str(&line).unwrap()
    }

    fn system(&mut self, subtype: &str, more: Value) {
        self.say(with(json!({ "type": "system", "subtype": subtype }), more));
    }

    fn begin(&mut self) {
        let folder = self.home.path().join("work");
        self.system(
            "init",
            json!({
                "model": "claude-big-1", "permissionMode": "default", "cwd": folder,
                "skills": ["tidy"], "terminal_slash_commands": ["hologram"],
                "capabilities": ["ask_user_question_unanswered_v1"],
            }),
        );
    }

    fn piece(&mut self, event: Value) {
        self.say(json!({ "type": "stream_event", "event": event, "parent_tool_use_id": null }));
    }

    fn uuid(&self) -> String {
        self.lines.set(self.lines.get() + 1);
        format!("line-{}", self.lines.get())
    }

    fn block(&mut self, message: &str, block: Value) {
        let uuid = self.uuid();
        self.say(json!({
            "type": "assistant", "uuid": uuid, "parent_tool_use_id": null,
            "message": { "id": message, "model": "claude-big-1", "content": [block] },
        }));
    }

    fn call(&mut self, id: &str, name: &str, input: Value) {
        self.block(
            "message-1",
            json!({ "type": "tool_use", "id": id, "name": name, "input": input }),
        );
    }

    fn returned(&mut self, id: &str, content: Value, result: Value, more: Value) {
        let mut block = json!({ "type": "tool_result", "tool_use_id": id, "content": content });
        if let Some(failed) = more.get("is_error") {
            block["is_error"] = failed.clone();
        }
        let uuid = self.uuid();
        self.say(json!({
            "type": "user", "uuid": uuid, "message": { "role": "user", "content": [block] },
            "parent_tool_use_id": null, "tool_use_result": result,
            "tool_result_meta": [with(json!({ "id": id }), more)],
        }));
    }

    fn permission(&mut self, id: &str, name: &str, input: Value, more: Value) {
        let request = json!({
            "subtype": "can_use_tool", "tool_name": name, "input": input,
            "tool_use_id": format!("{id}-tool"),
        });
        self.say(json!({
            "type": "control_request", "request_id": id, "request": with(request, more),
        }));
        self.until(|chat| chat.needs_attention());
    }

    fn finish(&mut self, more: Value) {
        self.say(with(
            json!({
                "is_error": false, "subtype": "success", "terminal_reason": "completed",
                "num_turns": 1, "type": "result", "queued_turn_count": 0,
            }),
            more,
        ));
    }

    /// Sends a message, which the program has not taken yet.
    fn send(&mut self, text: &str) -> (PromptId, Value) {
        let id = self.conversation.enqueue(text_prompt(text));
        let action = self.conversation.prompt_now(id).expect("may be sent");
        self.act(action);
        (id, self.hear())
    }

    /// What becomes of a message, in the words of the program.
    fn fate(&mut self, sent: &Value, state: &str) {
        self.say(json!({
            "type": "command_lifecycle", "command_uuid": sent["uuid"], "state": state,
        }));
    }

    /// Sends a message that is taken at once, and returns what reached the
    /// program.
    fn prompt(&mut self, prompt: Prompt) -> Value {
        let id = self.conversation.enqueue(prompt);
        let action = self.conversation.prompt_now(id).expect("may be sent");
        self.act(action);
        let sent = self.hear();
        self.fate(&sent, "started");
        self.until(|chat| chat.queue().iter().all(|queued| queued.id() != id));
        sent
    }

    fn ask(&mut self, text: &str) -> Value {
        self.prompt(text_prompt(text))
    }

    fn act(&mut self, action: Action) {
        let connection = self.connection.as_deref().unwrap();
        self.conversation.dispatch(connection, action);
    }

    fn answer(&mut self, answer: Answer) -> Value {
        let ticket = self.conversation.requests()[0].ticket();
        let action = self.conversation.answer(ticket, answer).unwrap();
        self.act(action);
        let response = self.hear();
        assert_eq!(response["type"], "control_response");
        response["response"].clone()
    }

    fn choose(&mut self, choice: &str) -> Value {
        self.answer(Answer::Choice {
            choice: choice.into(),
            reason: None,
        })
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
        match self.conversation.activity() {
            Activity::Ended(error) => error.clone(),
            _ => unreachable!(),
        }
    }

    fn load_all(&mut self) {
        while self.conversation.older(None) == Older::Yes {
            let before = self.texts().len();
            let load = self.conversation.load_older(None).unwrap();
            self.act(load);
            self.until(|chat| chat.older(None) != Older::Loading);
            assert!(self.texts().len() > before, "a page is not empty");
        }
    }

    fn item(&self, id: &str) -> &Item {
        self.conversation.item(&id.into()).expect("known item")
    }

    fn tool(&self, id: &str) -> &Tool {
        tool(self.item(id))
    }

    fn state(&self, id: &str) -> Option<ItemState> {
        self.conversation.item(&id.into()).map(|item| item.state)
    }

    fn texts(&self) -> Vec<String> {
        self.conversation
            .items(None)
            .iter()
            .map(described)
            .collect()
    }
}

fn settings(model: &str, effort: Value) -> Value {
    json!({ "effective": {}, "applied": { "model": model, "effort": effort } })
}

fn with(mut value: Value, more: Value) -> Value {
    for (key, more) in more.as_object().unwrap() {
        value[key] = more.clone();
    }
    value
}

fn text_prompt(text: &str) -> Prompt {
    Prompt {
        text: text.into(),
        ..Prompt::default()
    }
}

fn tool(item: &Item) -> &Tool {
    match &item.kind {
        ItemKind::Tool(tool) => tool,
        _ => panic!("no tool call"),
    }
}

/// An item in short.
fn described(item: &Item) -> String {
    match &item.kind {
        ItemKind::User(message) => match &message.command {
            Some(command) => format!("user: /{} {}", command.as_str(), message.text.as_str()),
            None => format!("user: {}", message.text.as_str()),
        },
        ItemKind::Answer(answer) => format!("answer: {}", answer.text.as_str()),
        ItemKind::Thinking(thinking) => format!("thinking: {}", thinking.text.as_str()),
        ItemKind::Tool(tool) => format!("tool: {} {:?}", tool.output.head(), item.state),
        ItemKind::Plan(plan) => format!("plan: {}", plan.text.as_str()),
        ItemKind::Question(_) => "question".to_owned(),
        ItemKind::Notice(notice) => format!("notice: {}", notice.text.as_str()),
        ItemKind::Unknown(unknown) => format!("unknown: {}", unknown.name.as_str()),
    }
}

// --- Opening -------------------------------------------------------------

#[test]
fn a_new_conversation_opens_with_the_published_arguments_only() {
    let mut chat = Chat::new();
    let id = chat.conversation.id().unwrap().as_str().to_owned();
    let arguments: Vec<_> = chat.start["arguments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|argument| argument.as_str().unwrap())
        .collect();
    assert_eq!(
        arguments,
        [
            "-p",
            "--verbose",
            "--include-partial-messages",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--permission-prompt-tool",
            "stdio",
            "--session-id",
            &id,
        ]
    );
    let folder = chat.start["folder"].as_str().unwrap();
    assert_eq!(
        Path::new(folder).canonicalize().unwrap(),
        chat.home.path().join("work").canonicalize().unwrap()
    );
    assert!(matches!(&chat.seen[0], Event::Opened(opened)
        if opened.version == Some("2.1.400".into())
            && opened.capabilities.prompt_during_answer
            && opened.capabilities.images.is_some()));
    assert!(!chat
        .seen
        .iter()
        .any(|event| matches!(event, Event::History { .. })));

    let names: Vec<_> = chat
        .conversation
        .commands()
        .iter()
        .map(|command| (command.name.as_str(), command.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("compact", CommandKind::Command),
            ("tidy", CommandKind::Skill)
        ]
    );
    let modes = chat.conversation.option(OptionKind::Permission).unwrap();
    let modes: Vec<_> = modes
        .values
        .iter()
        .map(|mode| (mode.id.as_str(), mode.skips_approvals))
        .collect();
    assert_eq!(
        modes,
        [
            ("default", false),
            ("acceptEdits", false),
            ("plan", false),
            ("dontAsk", false),
            ("auto", true),
        ]
    );
    let model = chat.conversation.option(OptionKind::Model).unwrap();
    assert_eq!(model.current, Some("default".into()));
    // "default" does not say whose it is, but what it stands for does.
    let facts = ModelFacts {
        maker: Some(Maker::Anthropic),
        ..ModelFacts::default()
    };
    assert!(model.values.iter().all(|value| value.model == facts));
    chat.connection.take().unwrap().close(Duration::ZERO);
}

#[test]
fn options_and_arguments_of_the_launch_are_passed_on() {
    let mut chat = Chat::start(|open| {
        open.arguments = vec!["--plugin-dir".into(), "/made plugin".into()];
        open.conversation = Some(RESUMED.into());
        open.options = vec![
            (OptionKind::Model, "small".into()),
            (OptionKind::Effort, "high".into()),
            (OptionKind::Permission, "bypassPermissions".into()),
        ];
    });
    let arguments = chat.start["arguments"].as_array().unwrap();
    assert_eq!(
        arguments[9..],
        [
            "--plugin-dir",
            "/made plugin",
            "--resume",
            RESUMED,
            "--model",
            "small",
            "--effort",
            "high",
            "--permission-mode",
            "bypassPermissions"
        ]
    );
    chat.greet(json!({ "current_permission_mode": "bypassPermissions" }));
    chat.idle(Outcome::None);
    let mode = chat.conversation.option(OptionKind::Permission).unwrap();
    assert!(mode.current_value().unwrap().skips_approvals);
}

#[test]
fn what_cannot_open_is_refused_at_once() {
    let home = tempfile::tempdir().unwrap();
    let refused = |change: fn(&mut Open)| {
        let (open, _listener) = open_with(home.path(), change);
        let error = claude::open(open, channel().0, Arc::new(|_| {})).err();
        error.unwrap().reason().clone()
    };
    assert_eq!(
        refused(|open| open.program = "/nowhere/claude".into()),
        Reason::NotStarted
    );
    for id in ["../other", "--resume", "", "a/b"] {
        let (open, _listener) = open_with(home.path(), |open| open.conversation = Some(id.into()));
        let error = claude::open(open, channel().0, Arc::new(|_| {})).err();
        assert_eq!(*error.unwrap().reason(), Reason::NotFound);
    }
}

#[test]
fn a_failed_opening_says_why() {
    let too_old = |installed: &str| Reason::TooOld {
        needed: claude::NEEDED,
        installed: installed.into(),
    };
    let startup = |reason: &str| json!({ "type": "result", "is_error": true, "errors": ["words"], "startup_failure_reason": reason });
    type Say = Box<dyn Fn(&mut Chat)>;
    let cases: [(Say, Reason); 9] = [
        (
            Box::new(|chat| chat.greet(json!({ "claude_code_version": "2.1.357" }))),
            too_old("2.1.357"),
        ),
        (
            Box::new(|chat| chat.greet(json!({ "claude_code_version": null }))),
            too_old(""),
        ),
        (
            Box::new(|chat| {
                chat.order("errors error: unknown option '--session-id'");
                chat.order("exit 1");
            }),
            too_old(""),
        ),
        (
            Box::new(|chat| {
                chat.greet(
                    json!({ "account": { "tokenSource": "none", "apiProvider": "firstParty" } }),
                );
            }),
            Reason::SignedOut,
        ),
        (
            Box::new(move |chat| chat.say(startup("resume_target_not_found"))),
            Reason::NotFound,
        ),
        (
            Box::new(|chat| {
                chat.order("errors No conversation found with session ID: x");
                chat.order("exit 1");
            }),
            Reason::NotFound,
        ),
        (
            Box::new(move |chat| chat.say(startup("session_held_by_background"))),
            Reason::InUse,
        ),
        (
            Box::new(move |chat| chat.say(startup("cwd_unavailable"))),
            Reason::NotStarted,
        ),
        (Box::new(|chat| chat.order("exit 3")), Reason::NotStarted),
    ];
    for (say, reason) in cases {
        let mut chat = Chat::start(|_| {});
        say(&mut chat);
        assert_eq!(*chat.over().reason(), reason);
        assert!(!chat
            .seen
            .iter()
            .any(|event| matches!(event, Event::Opened(_))));
        assert!(chat.events.recv().is_err(), "nothing after the end");
    }
}

#[test]
fn other_sign_ins_are_not_taken_for_a_missing_one() {
    for account in [
        json!({ "tokenSource": "none", "apiKeySource": "ANTHROPIC_API_KEY", "apiProvider": "firstParty" }),
        json!({ "tokenSource": "ANTHROPIC_AUTH_TOKEN" }),
        json!({ "tokenSource": "none", "apiProvider": "bedrock" }),
        json!({}),
    ] {
        let mut chat = Chat::start(|_| {});
        chat.greet(json!({ "account": account }));
        chat.idle(Outcome::None);
    }
}

// --- Messages and answers ------------------------------------------------

#[test]
fn an_answer_arrives_in_pieces_and_ends_once() {
    let mut chat = Chat::new();
    let sent = chat.ask("Hello");
    assert_eq!(sent["type"], "user");
    assert_eq!(sent["client_composed"], true);
    assert_eq!(
        sent["message"]["content"],
        json!([{ "type": "text", "text": "Hello" }])
    );
    chat.begin();
    chat.piece(json!({ "type": "message_start", "message": { "id": "m" } }));
    chat.piece(json!({ "type": "content_block_start", "index": 0,
        "content_block": { "type": "thinking", "thinking": "" } }));
    chat.piece(json!({ "type": "content_block_delta", "index": 0,
        "delta": { "type": "thinking_delta", "thinking": "Hmm" } }));
    // The program keeps back the whole of it.
    chat.block("m", json!({ "type": "thinking", "thinking": "" }));
    chat.piece(json!({ "type": "content_block_stop", "index": 0 }));
    chat.piece(json!({ "type": "content_block_start", "index": 1,
        "content_block": { "type": "text", "text": "" } }));
    for piece in ["Good ", "day"] {
        chat.piece(json!({ "type": "content_block_delta", "index": 1,
            "delta": { "type": "text_delta", "text": piece } }));
    }
    chat.until(|chat| {
        chat.item(&"m:1".into()).is_some_and(|item| {
            item.state == ItemState::Running && described(item) == "answer: Good day"
        })
    });
    assert_eq!(*chat.conversation.activity(), Activity::Working);
    chat.block("m", json!({ "type": "text", "text": "Good day" }));
    chat.piece(json!({ "type": "content_block_stop", "index": 1 }));
    chat.piece(json!({ "type": "message_stop" }));
    chat.finish(json!({ "user_message_uuids": [sent["uuid"]] }));
    chat.idle(Outcome::Completed);
    assert_eq!(
        chat.texts(),
        ["user: Hello", "thinking: Hmm", "answer: Good day"]
    );
    assert_eq!(chat.state("m:1"), Some(ItemState::Done));

    // The message is an item directly before it counts as accepted.
    let accepted = chat
        .seen
        .iter()
        .position(|event| matches!(event, Event::PromptAccepted(_)))
        .unwrap();
    assert!(matches!(&chat.seen[accepted - 1],
        Event::Item(item) if item.id.as_str() == sent["uuid"]));
    let idle =
        |event: &&Event| matches!(event, Event::Activity(Activity::Idle(Outcome::Completed)));
    assert_eq!(chat.seen.iter().filter(idle).count(), 1);
}

#[test]
fn a_message_during_an_answer_belongs_to_it() {
    let mut chat = Chat::new();
    let first = chat.ask("One");
    chat.begin();
    chat.until(|chat| *chat.activity() == Activity::Working);
    let second = chat.ask("Two");
    // Its own answer follows, after the first one ended.
    chat.finish(json!({ "user_message_uuids": [first["uuid"]], "queued_turn_count": 1 }));
    chat.begin();
    chat.block("m", json!({ "type": "text", "text": "Both" }));
    chat.until(|chat| chat.items(None).len() == 3);
    assert_eq!(*chat.conversation.activity(), Activity::Working);
    chat.finish(json!({ "user_message_uuids": [second["uuid"]] }));
    chat.idle(Outcome::Completed);

    // One that joined the running answer is only named as done.
    let first = chat.ask("Three");
    chat.begin();
    chat.until(|chat| *chat.activity() == Activity::Working);
    let second = chat.ask("Four");
    chat.finish(json!({ "user_message_uuids": [first["uuid"]] }));
    chat.say(json!({ "type": "command_lifecycle", "state": "completed", "command_uuid": second["uuid"] }));
    chat.idle(Outcome::Completed);
    let idle =
        |event: &&Event| matches!(event, Event::Activity(Activity::Idle(Outcome::Completed)));
    assert_eq!(chat.seen.iter().filter(idle).count(), 2);
}

#[test]
fn only_a_chosen_command_or_file_is_more_than_text() {
    let mut chat = Chat::new();
    let work = chat.home.path().join("work");
    let mut said = |prompt: Prompt| {
        let sent = chat.prompt(prompt);
        let blocks = sent["message"]["content"].as_array().unwrap();
        let text = blocks.last().unwrap()["text"].as_str().unwrap().to_owned();
        (text, sent.get("client_composed").is_some())
    };
    let mention = |path: &str, at: std::ops::Range<usize>| Mention {
        path: work.join(path).into(),
        folder: false,
        at,
    };
    assert_eq!(
        said(text_prompt("/compact @a.md")),
        ("/compact @a.md".into(), true)
    );
    let mut command = text_prompt("everything");
    command.command = Some("compact".into());
    assert_eq!(said(command), ("/compact everything".into(), false));
    let mut named = text_prompt("See @a.md and @b, please");
    named.mentions = vec![mention("a.md", 4..9), mention("b c.md", 14..16)];
    assert_eq!(
        said(named),
        (
            format!(
                "See @a.md and @\"{}\", please",
                work.join("b c.md").display()
            ),
            false
        )
    );
    let mut both = text_prompt("/etc @a.md");
    both.mentions = vec![mention("a.md", 5..10)];
    assert_eq!(said(both), ("/etc @a.md".into(), true));
    chat.until(|chat| chat.items(None).len() == 4);
    assert_eq!(chat.texts()[2], "user: See @a.md and @b, please");
}

#[test]
fn images_go_in_and_come_out() {
    let mut chat = Chat::new();
    let png: Vec<u8> = [&b"\x89PNG\r\n\x1a\n"[..], &[7; 20]].concat();
    let file = chat.home.path().join("picture");
    std::fs::write(&file, &png).unwrap();
    let image = |source| Image { source, name: None };
    let data = |media_type: &str, length: usize| ImageSource::Data {
        media_type: media_type.into(),
        bytes: vec![1; length].into(),
    };
    let sent = chat.prompt(Prompt {
        images: vec![
            image(data("image/jpeg", 3)),
            image(ImageSource::File(file.into())),
        ],
        ..text_prompt("Look")
    });
    let content = &sent["message"]["content"];
    assert_eq!(
        content[0]["source"],
        json!({ "type": "base64", "media_type": "image/jpeg", "data": "AQEB" })
    );
    assert_eq!(content[1]["source"]["media_type"], "image/png");
    assert_eq!(content[2]["text"], "Look");

    chat.begin();
    chat.call("read", "Read", json!({ "file_path": "/a.png" }));
    let block = json!({ "type": "image",
        "source": { "type": "base64", "media_type": "image/png", "data": "AQID" } });
    chat.returned("read", json!([block]), json!({}), json!({}));
    chat.until(|chat| {
        chat.item(&"read".into())
            .is_some_and(|item| item.state.is_finished())
    });
    assert_eq!(
        chat.tool("read").images[0].source,
        ImageSource::Data {
            media_type: "image/png".into(),
            bytes: vec![1, 2, 3].into()
        }
    );
    chat.finish(json!({ "user_message_uuids": [sent["uuid"]] }));
    chat.idle(Outcome::Completed);

    for source in [
        data("image/png", 4_000_000),
        data("image/tiff", 3),
        ImageSource::Missing,
    ] {
        let id = chat.conversation.enqueue(Prompt {
            images: vec![image(source)],
            ..Prompt::default()
        });
        let action = chat.conversation.prompt_now(id).unwrap();
        chat.act(action);
        chat.until(|chat| {
            chat.queue()
                .last()
                .is_some_and(|queued| matches!(queued.state(), QueuedState::Refused(_)))
        });
        chat.conversation.remove_queued(id);
    }
}

#[test]
fn stopping_ends_the_answer_and_its_request() {
    let mut chat = Chat::new();
    let sent = chat.ask("Work");
    chat.begin();
    chat.call("tool-1", "Bash", json!({ "command": "sleep 9" }));
    chat.permission("ask-1", "Bash", json!({ "command": "sleep 9" }), json!({}));
    let stop = chat.conversation.stop().unwrap();
    chat.act(stop);
    let asked = chat.hear();
    assert_eq!(
        asked["request"],
        json!({ "subtype": "interrupt", "cancel_queued": true })
    );
    chat.say(json!({ "type": "control_cancel_request", "request_id": "ask-1" }));
    chat.respond(&asked, json!({ "still_queued": [] }));
    chat.returned(
        "tool-1",
        json!("The user doesn't want to proceed"),
        json!("User rejected tool use"),
        json!({ "is_error": true, "call_ended": "stopped_before_run" }),
    );
    chat.finish(json!({
        "is_error": true, "subtype": "error_during_execution", "terminal_reason": "aborted_tools",
        "errors": ["internal"], "user_message_uuids": [sent["uuid"]],
    }));
    chat.idle(Outcome::Stopped);
    assert!(!chat.conversation.needs_attention());
    assert_eq!(chat.state("tool-1"), Some(ItemState::Interrupted));
    assert_eq!(chat.texts().len(), 2, "no error is shown for it");
}

impl Chat {
    fn stop(&mut self) -> Value {
        let stop = self.conversation.stop().unwrap();
        self.act(stop);
        self.hear()
    }

    /// The state of a message that is not in the conversation.
    fn queued(&self, id: PromptId) -> &QueuedState {
        let mut queue = self.conversation.queue().iter();
        queue.find(|it| it.id() == id).expect("not lost").state()
    }
}

fn is_refused(state: &QueuedState, reason: &Reason) -> bool {
    matches!(state, QueuedState::Refused(error) if error.reason() == reason)
}

#[test]
fn stopping_gives_back_what_the_program_has_not_taken() {
    // The answer to the interrupt names the messages, and so does what is
    // told of each of them, one before the other.
    for named_first in [true, false] {
        let mut chat = Chat::new();
        let first = chat.ask("One");
        chat.begin();
        chat.until(|chat| *chat.activity() == Activity::Working);
        let joined = chat.ask("Two");
        let (id, sent) = chat.send("Three");
        chat.fate(&sent, "queued");
        let asked = chat.stop();
        let named = json!({ "still_queued": [], "cancelled": [sent["uuid"]] });
        if named_first {
            chat.respond(&asked, named);
            chat.fate(&sent, "cancelled");
        } else {
            chat.fate(&sent, "cancelled");
            chat.respond(&asked, named);
        }
        // Those in the answer end with it, and are not to be sent again.
        chat.fate(&first, "cancelled");
        chat.fate(&joined, "cancelled");
        chat.finish(json!({
            "is_error": true, "subtype": "error_during_execution",
            "terminal_reason": "aborted_streaming", "user_message_uuids": [first["uuid"]],
        }));
        chat.idle(Outcome::Stopped);
        assert_eq!(chat.texts(), ["user: One", "user: Two"]);
        assert!(is_refused(chat.queued(id), &Reason::Refused));
        assert_eq!(chat.conversation.queue().len(), 1);
        let refused = |event: &&Event| matches!(event, Event::PromptRefused { .. });
        assert_eq!(chat.seen.iter().filter(refused).count(), 1);
        // It goes out again only when the user says so, and shows once.
        assert_eq!(chat.conversation.next_prompt(), None);
        let again = chat.conversation.prompt_now(id).unwrap();
        chat.act(again);
        let sent = chat.hear();
        chat.fate(&sent, "started");
        chat.until(|chat| chat.queue().is_empty());
        assert_eq!(chat.texts(), ["user: One", "user: Two", "user: Three"]);
    }
}

#[test]
fn stopping_before_an_answer_began_gives_the_message_back() {
    let mut chat = Chat::new();
    let (id, sent) = chat.send("One");
    chat.fate(&sent, "queued");
    let asked = chat.stop();
    chat.respond(&asked, json!({ "cancelled": [sent["uuid"]] }));
    chat.fate(&sent, "cancelled");
    chat.idle(Outcome::Stopped);
    assert!(is_refused(chat.queued(id), &Reason::Refused));
    assert!(chat.texts().is_empty());
}

#[test]
fn a_message_that_the_program_declines_comes_back() {
    for state in ["refused", "discarded", "failed"] {
        let mut chat = Chat::new();
        let first = chat.ask("One");
        chat.begin();
        chat.until(|chat| *chat.activity() == Activity::Working);
        let (id, sent) = chat.send("Two");
        chat.fate(&sent, state);
        chat.finish(json!({ "user_message_uuids": [first["uuid"]] }));
        chat.until(|chat| matches!(chat.activity(), Activity::Idle(_)));
        assert!(is_refused(chat.queued(id), &Reason::Refused));
        assert_eq!(chat.texts(), ["user: One"]);
    }
}

#[test]
fn a_message_waits_until_the_program_takes_it() {
    let mut chat = Chat::new();
    let first = chat.ask("One");
    chat.begin();
    let (id, sent) = chat.send("Two");
    chat.fate(&sent, "queued");
    chat.block("m", json!({ "type": "text", "text": "First" }));
    chat.finish(json!({ "user_message_uuids": [first["uuid"]], "queued_turn_count": 1 }));
    // An answer that is not to it.
    chat.begin();
    chat.block("n", json!({ "type": "text", "text": "Task" }));
    chat.until(|chat| chat.items(None).len() == 3);
    assert_eq!(*chat.queued(id), QueuedState::Sending);
    chat.fate(&sent, "started");
    chat.until(|chat| chat.queue().is_empty());
    assert_eq!(chat.texts()[3], "user: Two");
}

#[test]
fn a_program_that_tells_no_fate_takes_what_it_answers() {
    let mut chat = Chat::new();
    let (_, first) = chat.send("One");
    chat.begin();
    chat.until(|chat| chat.queue().is_empty());
    let (_, second) = chat.send("Two");
    chat.finish(json!({ "user_message_uuids": [first["uuid"], second["uuid"]] }));
    chat.idle(Outcome::Completed);
    assert_eq!(chat.texts(), ["user: One", "user: Two"]);
}

#[test]
fn an_end_gives_back_only_what_the_program_has_not_stored() {
    let mut store = Store::new();
    store.user("u1", "One");
    store.text("a1", "First");
    let mut chat = store.open();
    let (stored, sent) = chat.send("Two");
    let file = chat.home.path().join("claude/projects/project");
    let mut file = std::fs::File::options()
        .append(true)
        .open(file.join(RESUMED).with_extension("jsonl"))
        .unwrap();
    let line = json!({ "type": "user", "uuid": sent["uuid"], "parentUuid": "a1",
        "message": { "role": "user", "content": "Two" } });
    writeln!(file, "{line}").unwrap();
    chat.until(|chat| *chat.activity() == Activity::Working);
    let (lost, _) = chat.send("Three");
    chat.order("exit 1");
    chat.over();
    assert!(is_refused(chat.queued(lost), &Reason::Ended));
    let mut queue = chat.conversation.queue().iter();
    assert!(queue.all(|queued| queued.id() != stored));
    assert_eq!(chat.texts(), ["user: One", "answer: First", "user: Two"]);
}

#[test]
fn an_error_has_its_item_once() {
    let mut chat = Chat::new();
    let sent = chat.ask("One");
    chat.begin();
    chat.say(json!({
        "type": "assistant", "uuid": "e", "error": "rate_limit",
        "message": { "id": "x", "content": [{ "type": "text", "text": "Limit reached" }] },
    }));
    chat.finish(json!({ "is_error": true, "result": "Limit reached", "user_message_uuids": [sent["uuid"]] }));
    chat.idle(Outcome::Failed);
    assert_eq!(chat.texts(), ["user: One", "notice: Limit reached"]);
    assert!(matches!(&chat.item("e:0").kind,
        ItemKind::Notice(notice) if notice.kind == NoticeKind::Limit));

    let sent = chat.ask("Two");
    chat.begin();
    chat.finish(json!({
        "is_error": true, "subtype": "error_max_turns", "errors": ["Too many turns"],
        "user_message_uuids": [sent["uuid"]],
    }));
    chat.until(|chat| chat.items(None).len() == 4);
    assert_eq!(chat.texts()[3], "notice: Too many turns");
}

#[test]
fn an_end_of_the_program_is_the_last_event() {
    let mut chat = Chat::new();
    chat.ask("One");
    chat.begin();
    chat.call("tool-1", "Bash", json!({ "command": "true" }));
    chat.until(|chat| chat.items(None).len() == 2);
    chat.order("exit 4");
    assert_eq!(*chat.over().reason(), Reason::Ended);
    assert_eq!(chat.state("tool-1"), Some(ItemState::Interrupted));
    assert!(chat.events.recv().is_err());
}

// --- Tools ---------------------------------------------------------------

#[test]
fn calls_show_what_they_do_and_how_they_ended() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.begin();
    chat.piece(json!({ "type": "message_start", "message": { "id": "message-1" } }));
    chat.piece(json!({ "type": "content_block_start", "index": 0,
        "content_block": { "type": "tool_use", "id": "bash", "name": "Bash", "input": {} } }));
    chat.until(|chat| chat.item(&"bash".into()).is_some());
    assert_eq!(chat.tool("bash").what, ToolUse::Other("Bash".into()));
    chat.call(
        "bash",
        "Bash",
        json!({ "command": "make", "description": "Build it", "timeout": 5 }),
    );
    chat.returned(
        "bash",
        json!("built"),
        json!({ "stdout": "built" }),
        json!({}),
    );
    chat.call("none", "Bash", json!({ "command": "true" }));
    chat.returned(
        "none",
        json!("(Bash completed with no output)"),
        json!({}),
        json!({}),
    );
    chat.call("bad", "Bash", json!({ "command": "false" }));
    let failed = json!({ "is_error": true });
    chat.returned(
        "bad",
        json!("Exit code 2\nno such file"),
        json!("Error"),
        failed.clone(),
    );
    chat.call(
        "edit",
        "Edit",
        json!({ "file_path": "/a", "old_string": "x", "new_string": "y" }),
    );
    let hunk = json!({ "oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 1, "lines": ["-x", "+y"] });
    chat.returned(
        "edit",
        json!("updated"),
        json!({ "filePath": "/a", "structuredPatch": [hunk] }),
        json!({}),
    );
    chat.call(
        "write",
        "Write",
        json!({ "file_path": "/new", "content": "text" }),
    );
    chat.returned(
        "write",
        json!("created"),
        json!({ "type": "create", "filePath": "/new", "content": "text", "structuredPatch": [] }),
        json!({}),
    );
    chat.call(
        "search",
        "Grep",
        json!({ "pattern": "fn", "path": "/src", "-n": true }),
    );
    chat.returned(
        "search",
        json!("<tool_use_error>bad pattern</tool_use_error>"),
        json!("Error"),
        failed,
    );
    chat.call("mcp", "mcp__server__do", json!({ "a": 1 }));
    chat.returned(
        "mcp",
        json!("denied by a rule"),
        json!("Error"),
        json!({ "is_error": true, "permission_decision": { "decision": "reject", "source": "config" } }),
    );
    chat.until(|chat| {
        chat.item(&"mcp".into())
            .is_some_and(|item| item.state.is_finished())
    });

    let bash = chat.tool("bash");
    assert_eq!(
        bash.what,
        ToolUse::Command {
            command: "make".into(),
            directory: None
        }
    );
    assert_eq!(bash.description, Some("Build it".into()));
    assert!(bash.input.as_ref().unwrap().contains("timeout"));
    assert_eq!(bash.output.head(), "built");
    assert_eq!(chat.state("bash"), Some(ItemState::Done));
    assert!(chat.tool("none").output.is_empty());
    let bad = chat.tool("bad");
    assert_eq!(
        (bad.exit_code, bad.output.head()),
        (Some(2), "no such file")
    );
    assert_eq!(chat.state("bad"), Some(ItemState::Failed));
    let edit = chat.tool("edit");
    assert_eq!(edit.what, ToolUse::Edit(vec!["/a".into()]));
    assert_eq!(
        edit.changes[0].diff,
        Diff::Patch("@@ -1,1 +1,1 @@\n-x\n+y\n".into())
    );
    assert!(edit.output.is_empty());
    assert_eq!(chat.tool("write").changes[0].kind, FileChangeKind::Added);
    let search = chat.tool("search");
    assert_eq!(search.error, Some("bad pattern".into()));
    assert_eq!(
        chat.tool("mcp").what,
        ToolUse::Other("mcp__server__do".into())
    );
    assert_eq!(chat.state("mcp"), Some(ItemState::Refused));
}

#[test]
fn a_very_long_output_comes_from_its_file() {
    let mut chat = Chat::new();
    let id = chat.conversation.id().unwrap().as_str().to_owned();
    let project = chat.home.path().join("claude/projects/project");
    std::fs::write(project.join(format!("{id}.jsonl")), "").unwrap();
    let results = project.join(&id).join("tool-results");
    std::fs::create_dir_all(&results).unwrap();
    std::fs::write(results.join("long.txt"), "ü".repeat(MAX_OUTPUT)).unwrap();
    chat.ask("Work");
    chat.begin();
    chat.call("bash", "Bash", json!({ "command": "yes" }));
    let text = "<persisted-output>\nOutput too large (512KB). Full output saved to: /elsewhere/long.txt\n\nPreview";
    chat.returned("bash", json!(text), json!({}), json!({}));
    chat.until(|chat| {
        chat.item(&"bash".into())
            .is_some_and(|item| item.state.is_finished())
    });
    let output = &chat.tool("bash").output;
    assert!(output.head().starts_with('ü') && output.tail().ends_with('ü'));
    assert_eq!(output.len() + output.dropped(), 2 * MAX_OUTPUT);
}

// --- Requests ------------------------------------------------------------

fn suggestions() -> Value {
    json!([
        { "type": "addRules", "behavior": "allow", "destination": "localSettings",
          "rules": [{ "toolName": "Bash", "ruleContent": "make:*" }, { "toolName": "Read" }] },
        { "type": "addDirectories", "directories": ["/other"], "destination": "session" },
        { "type": "setMode", "mode": "bypassPermissions", "destination": "session" },
        { "type": "addRules", "behavior": "deny", "destination": "session", "rules": [{ "toolName": "Bash" }] },
        { "type": "setMode", "mode": "unheard-of", "destination": "session" },
        { "type": "addRules", "behavior": "allow", "destination": "elsewhere", "rules": [{ "toolName": "Bash" }] },
        { "type": "addRules", "behavior": "allow", "destination": "session", "rules": [{ "toolName": "Bash" }], "also": 1 },
    ])
}

#[test]
fn a_permission_shows_everything_and_offers_what_came_with_it() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.begin();
    chat.call("ask-1-tool", "Bash", json!({ "command": "make" }));
    chat.permission(
        "ask-1",
        "Bash",
        json!({ "command": "make", "description": "Build", "dangerouslyDisableSandbox": true }),
        json!({
            "permission_suggestions": suggestions(), "blocked_path": "/other/file",
            "decision_reason": "Not checked", "description": "Build",
        }),
    );
    let request = chat.conversation.requests()[0].clone();
    assert_eq!(request.item, Some("ask-1-tool".into()));
    let RequestKind::Permission(asked) = &request.kind else {
        panic!("no permission");
    };
    assert_eq!(asked.reason, Some("Build".into()));
    let labels: Vec<_> = asked
        .subjects
        .iter()
        .filter_map(|subject| match subject {
            Subject::Other { label, .. } => Some(*label),
            _ => None,
        })
        .collect();
    assert_eq!(
        labels,
        [
            "Further input",
            "Protection",
            "Path that needs approval",
            "Why it is asked"
        ]
    );
    let choices: Vec<_> = request.choices().collect();
    let ids: Vec<_> = choices.iter().map(|choice| choice.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "allow",
            "suggestion-0",
            "suggestion-1",
            "suggestion-2",
            "refuse"
        ]
    );
    assert_eq!(
        choices[1].covers,
        [
            Cover::Rule("Bash(make:*)".into()),
            Cover::Rule("Read".into())
        ]
    );
    assert_eq!(choices[1].lasts, Lasts::Always);
    assert!(choices[1].stored.is_some());
    assert_eq!(choices[2].covers, [Cover::Folder("/other".into())]);
    assert_eq!(choices[2].lasts, Lasts::Conversation);
    assert_eq!(
        choices[3].covers,
        [Cover::Mode {
            name: "Bypass permissions".into(),
            skips_approvals: true
        }]
    );

    let answer = chat.choose("suggestion-0");
    assert_eq!(answer["request_id"], "ask-1");
    assert_eq!(answer["subtype"], "success");
    assert_eq!(
        answer["response"],
        json!({
            "behavior": "allow", "updatedPermissions": [suggestions()[0]],
            "decisionClassification": "user_permanent",
        })
    );
    let ended = |event: &Event| matches!(event, Event::RequestEnded(id) if id.as_str() == "ask-1");
    chat.say(json!({ "type": "new_kind", "content": "wait for it" }));
    chat.until(|chat| chat.items(None).len() == 3);
    assert_eq!(chat.seen.iter().filter(|event| ended(event)).count(), 1);
}

/// Whether the user can allow what the tool would do.
fn may_allow(chat: &mut Chat, name: &str, input: Value) -> bool {
    let more = json!({ "permission_suggestions": suggestions() });
    chat.permission("ask-1", name, input, more);
    let request = chat.conversation.requests()[0].clone();
    let RequestKind::Permission(asked) = &request.kind else {
        panic!("no permission");
    };
    let allows = request
        .choices()
        .any(|choice| choice.effect == Effect::Allow);
    assert_eq!(asked.incomplete, (!allows).then_some(Incomplete::Missing));
    chat.choose("refuse");
    allows
}

#[test]
fn a_tool_that_does_not_say_what_it_does_cannot_be_allowed() {
    for (name, input) in [
        ("Bash", json!({})),
        ("Bash", json!({ "command": "" })),
        ("Bash", json!({ "command": " \n" })),
        ("Bash", json!({ "command": 7 })),
        ("Monitor", json!({ "command": "", "description": "Watch" })),
        ("Monitor", json!({ "description": "Watch" })),
        ("Edit", json!({})),
        ("Edit", json!({ "file_path": "/a", "old_string": "x" })),
        ("Edit", json!({ "file_path": "/a", "new_string": "x" })),
        ("Edit", json!({ "old_string": "x", "new_string": "y" })),
        ("MultiEdit", json!({ "file_path": "/a" })),
        (
            "MultiEdit",
            json!({ "file_path": "/a", "edits": [{ "old_string": "x" }] }),
        ),
        ("Write", json!({ "file_path": "/a" })),
        ("Write", json!({ "content": "x" })),
        (
            "NotebookEdit",
            json!({ "notebook_path": "/a", "cell_id": "c" }),
        ),
        (
            "NotebookEdit",
            json!({ "notebook_path": "/a", "edit_mode": "delete" }),
        ),
        ("Read", json!({})),
        ("Grep", json!({ "path": "/a" })),
        ("WebFetch", json!({ "url": "" })),
        ("WebFetch", json!({ "prompt": "Read" })),
        ("WebSearch", json!({})),
        ("Agent", json!({ "description": "Look" })),
        ("Skill", json!({})),
        ("SandboxNetworkAccess", json!({})),
    ] {
        let mut chat = Chat::new();
        chat.ask("Work");
        chat.begin();
        assert!(!may_allow(&mut chat, name, input.clone()), "{name} {input}");
    }
}

#[test]
fn an_empty_text_that_is_there_can_be_allowed() {
    for (name, input) in [
        ("Bash", json!({ "command": "make" })),
        ("PowerShell", json!({ "command": "dir" })),
        (
            "Monitor",
            json!({ "command": "tail", "description": "Watch" }),
        ),
        (
            "Edit",
            json!({ "file_path": "/a", "old_string": "x", "new_string": "" }),
        ),
        (
            "Edit",
            json!({ "file_path": "/a", "old_string": "", "new_string": "x" }),
        ),
        (
            "MultiEdit",
            json!({ "file_path": "/a", "edits": [{ "old_string": "x", "new_string": "" }] }),
        ),
        ("Write", json!({ "file_path": "/a", "content": "" })),
        (
            "NotebookEdit",
            json!({ "notebook_path": "/a", "cell_id": "c", "new_source": "" }),
        ),
        (
            "NotebookEdit",
            json!({ "notebook_path": "/a", "edit_mode": "insert", "new_source": "x" }),
        ),
        (
            "NotebookEdit",
            json!({ "notebook_path": "/a", "edit_mode": "delete", "cell_id": "c" }),
        ),
        ("Read", json!({ "file_path": "/a" })),
        ("LS", json!({ "path": "/a" })),
        ("Glob", json!({ "pattern": "*" })),
        ("Grep", json!({ "pattern": "x", "path": "/a" })),
        (
            "WebFetch",
            json!({ "url": "https://example.com", "prompt": "Read" }),
        ),
        ("WebSearch", json!({ "query": "x" })),
        ("Agent", json!({ "description": "Look", "prompt": "Look" })),
        ("Skill", json!({ "skill": "tidy" })),
        // A tool of a server may take nothing.
        ("mcp__clock__now", json!({})),
        ("EnterPlanMode", json!({})),
    ] {
        let mut chat = Chat::new();
        chat.ask("Work");
        chat.begin();
        assert!(may_allow(&mut chat, name, input.clone()), "{name} {input}");
    }
}

#[test]
fn allowing_once_and_refusing_say_just_that() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.begin();
    let input = json!({ "file_path": "/a", "content": "text" });
    chat.permission("ask-1", "Write", input.clone(), json!({}));
    let RequestKind::Permission(asked) = &chat.conversation.requests()[0].kind else {
        panic!("no permission");
    };
    assert!(matches!(&asked.subjects[..], [Subject::Changes(changes)] if changes.len() == 1));
    assert_eq!(
        chat.choose("allow")["response"],
        json!({ "behavior": "allow", "decisionClassification": "user_temporary" })
    );
    chat.permission("ask-2", "Write", input, json!({}));
    let answer = chat.answer(Answer::Choice {
        choice: "refuse".into(),
        reason: Some("Not there".into()),
    });
    assert_eq!(answer["response"]["behavior"], "deny");
    assert_eq!(answer["response"]["message"], "Not there");
}

#[test]
fn an_answer_to_a_request_that_ended_is_refused() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.begin();
    chat.permission("ask-1", "Bash", json!({ "command": "make" }), json!({}));
    let ticket = chat.conversation.requests()[0].ticket();
    let answer = Answer::Choice {
        choice: "allow".into(),
        reason: None,
    };
    let action = chat.conversation.answer(ticket, answer).unwrap();
    chat.say(json!({ "type": "control_cancel_request", "request_id": "ask-1" }));
    // The withdrawal is taken before the answer.
    chat.say(json!({ "type": "new_kind", "content": "wait for it" }));
    chat.until(|chat| chat.items(None).len() == 2);
    chat.act(action);
    let mut withdrawn = false;
    while !withdrawn {
        let event = chat.events.recv_timeout(LIMIT).unwrap();
        withdrawn = matches!(&event, Event::AnswerRefused { error, .. }
            if *error.reason() == Reason::Withdrawn);
    }
}

#[test]
fn what_is_not_understood_can_only_be_refused() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.begin();
    let long = "x".repeat(9 * 1024 * 1024);
    let request = |id: &str, request: Value| json!({ "type": "control_request", "request_id": id, "request": request });
    for (message, is_error) in [
        (request("one", json!({ "subtype": "launch_rocket" })), true),
        (request("two", json!({ "subtype": "can_use_tool" })), true),
        (
            request(
                "three",
                json!({ "subtype": "can_use_tool", "tool_name": "Bash", "input": "make" }),
            ),
            true,
        ),
        (
            request(
                "four",
                json!({ "subtype": "elicitation", "message": "Who?" }),
            ),
            false,
        ),
        (
            request(
                "five",
                json!({ "subtype": "can_use_tool", "tool_name": "Write", "input": { "content": long } }),
            ),
            false,
        ),
    ] {
        let id = message["request_id"].clone();
        chat.say(message);
        chat.until(|chat| chat.needs_attention());
        let request = &chat.conversation.requests()[0];
        assert!(request
            .choices()
            .all(|choice| choice.effect == Effect::Refuse));
        let ticket = request.ticket();
        let allow = Answer::Choice {
            choice: "allow".into(),
            reason: None,
        };
        assert!(chat.conversation.answer(ticket, allow.clone()).is_err());
        // Not even past the model.
        let id = id.as_str().unwrap();
        chat.act(Action::Answer {
            request: id.into(),
            answer: allow,
        });
        while !matches!(
            chat.events.recv_timeout(LIMIT).unwrap(),
            Event::AnswerRefused { .. }
        ) {}
        let answer = chat.choose("refuse");
        assert_eq!(answer["request_id"], id);
        assert_eq!(answer["subtype"] == "error", is_error, "{id}");
        assert_ne!(answer["response"]["behavior"], "allow");
        if id == "four" {
            assert_eq!(answer["response"], json!({ "action": "decline" }));
        }
    }
}

#[test]
fn questions_are_answered_by_label_and_in_own_words() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.begin();
    let option = |label: &str| json!({ "label": label, "description": "words" });
    let input = json!({ "questions": [
        { "question": "Colour?", "header": "C", "multiSelect": false, "options": [option("Red"), option("Blue")] },
        { "question": "Fruit?", "header": "F", "multiSelect": true, "options": [option("Fig"), option("Plum")] },
    ] });
    chat.until(|chat| *chat.activity() == Activity::Working);
    chat.call("q-tool", "AskUserQuestion", input.clone());
    chat.permission("q", "AskUserQuestion", input.clone(), json!({}));
    let RequestKind::Questions(asked) = chat.conversation.requests()[0].kind.clone() else {
        panic!("no questions");
    };
    assert!(asked.can_skip && asked.questions.iter().all(|question| !question.required));
    let answer = chat.answer(Answer::Replies(vec![Reply {
        question: "1".into(),
        selected: vec!["0".into()],
        written: Some("dates".into()),
    }]));
    let sent = answer["response"]["updatedInput"].clone();
    assert_eq!(answer["response"]["behavior"], "allow");
    assert_eq!(sent["questions"], input["questions"]);
    assert_eq!(sent["answers"]["Fruit?"], "Fig, dates");
    assert_eq!(
        sent["annotations"],
        json!({ "Colour?": { "unanswered": "skipped" } })
    );
    chat.returned("q-tool", json!("The user answered"), sent, json!({}));
    chat.until(|chat| {
        chat.item(&"q-tool".into())
            .is_some_and(|item| item.state.is_finished())
    });
    let ItemKind::Question(record) = &chat.item("q-tool").kind else {
        panic!("no question");
    };
    assert_eq!(record.questions.len(), 2);
    assert_eq!(
        record.replies,
        [Reply {
            question: "1".into(),
            selected: vec!["0".into()],
            written: Some("dates".into())
        }]
    );
    assert!(!record.skipped);
}

#[test]
fn a_plan_waits_for_its_approval() {
    let mut chat = Chat::new();
    chat.ask("Plan");
    chat.begin();
    let input = json!({ "plan": "# Do it", "planFilePath": "/plan.md" });
    chat.call("plan-1-tool", "ExitPlanMode", input.clone());
    chat.permission("plan-1", "ExitPlanMode", input, json!({}));
    let request = &chat.conversation.requests()[0];
    assert!(matches!(&request.kind,
        RequestKind::Plan(plan) if plan.text.as_str() == "# Do it" && plan.incomplete.is_none()));
    assert_eq!(chat.choose("allow")["response"]["behavior"], "allow");
    chat.system("status", json!({ "permissionMode": "acceptEdits" }));
    chat.returned(
        "plan-1-tool",
        json!("approved"),
        json!({ "plan": "# Do it" }),
        json!({}),
    );
    chat.until(|chat| {
        chat.item(&"plan-1-tool".into())
            .is_some_and(|item| item.state.is_finished())
    });
    assert_eq!(chat.texts()[1], "plan: # Do it");
    let mode = chat.conversation.option(OptionKind::Permission).unwrap();
    assert_eq!(mode.current, Some("acceptEdits".into()));

    // Without its text it cannot be approved.
    chat.permission("plan-2", "ExitPlanMode", json!({}), json!({}));
    let request = &chat.conversation.requests()[0];
    assert!(request
        .choices()
        .all(|choice| choice.effect != Effect::Allow));
}

// --- Tasks ---------------------------------------------------------------

#[test]
fn a_subagent_has_its_own_conversation() {
    let mut chat = Chat::new();
    let sent = chat.ask("Delegate");
    chat.begin();
    chat.call(
        "agent",
        "Agent",
        json!({ "description": "Look", "prompt": "Look around" }),
    );
    let started = |run: &str| {
        json!({ "task_id": "a1", "run_id": run, "tool_use_id": "agent", "task_type": "local_agent",
            "description": "Look", "prompt": "Look around" })
    };
    chat.system("task_started", started("r1"));
    let own = json!({ "agent_id": "a1", "parent_tool_use_id": "agent" });
    let text = |role: &str, uuid: &str, block: Value| {
        with(
            json!({ "type": role, "uuid": uuid, "message": { "id": uuid, "content": [block] } }),
            own.clone(),
        )
    };
    chat.say(text(
        "user",
        "s0",
        json!({ "type": "text", "text": "Look around" }),
    ));
    chat.say(text(
        "assistant",
        "s1",
        json!({ "type": "tool_use", "id": "inner", "name": "Bash", "input": { "command": "ls" } }),
    ));
    chat.say(json!({
        "type": "control_request", "request_id": "ask",
        "request": { "subtype": "can_use_tool", "tool_name": "Bash", "input": { "command": "ls" },
            "tool_use_id": "inner", "agent_id": "a1" },
    }));
    chat.until(|chat| chat.needs_attention());
    let task: TaskId = "a1".into();
    let request = &chat.conversation.requests()[0];
    assert_eq!(request.task, Some(task.clone()));
    assert_eq!(request.item, Some("inner".into()));
    chat.choose("allow");
    chat.say(text(
        "user",
        "s2",
        json!({ "type": "tool_result", "tool_use_id": "inner", "content": "files" }),
    ));
    chat.say(text(
        "assistant",
        "s3",
        json!({ "type": "text", "text": "Found" }),
    ));
    chat.until(|chat| chat.items(Some(&"a1".into())).len() == 2);
    assert_eq!(chat.tool("agent").task, Some(task.clone()));
    chat.system(
        "task_updated",
        json!({ "task_id": "a1", "patch": { "status": "completed", "end_time": 5000 } }),
    );
    chat.system(
        "task_notification",
        json!({ "task_id": "a1", "status": "completed", "summary": "Found it" }),
    );
    chat.returned(
        "agent",
        json!([{ "type": "text", "text": "noise" }]),
        json!({ "status": "completed", "agentId": "a1", "content": [{ "type": "text", "text": "Found it" }] }),
        json!({}),
    );
    chat.finish(json!({ "user_message_uuids": [sent["uuid"]] }));
    chat.idle(Outcome::Completed);
    let known = chat.conversation.task(&task).unwrap();
    assert_eq!(known.state, TaskState::Done);
    assert_eq!(known.prompt, Some("Look around".into()));
    assert_eq!(known.result, Some("Found it".into()));
    assert!(!known.can_stop);
    assert_eq!(chat.tool("agent").output.head(), "Found it");
    assert_eq!(chat.texts().len(), 2, "its steps are not in the main list");

    // Going on later, it is another task.
    chat.system("task_started", started("r2"));
    chat.say(text(
        "assistant",
        "s4",
        json!({ "type": "text", "text": "More" }),
    ));
    chat.until(|chat| chat.items(Some(&"a1/r2".into())).len() == 1);
    assert_eq!(
        chat.conversation.task(&task).unwrap().state,
        TaskState::Done
    );
}

/// The name, model and effort of a task, and whether it is in the background.
fn facts(chat: &Conversation, id: &str) -> (Option<String>, Option<String>, Option<String>, bool) {
    let task = chat.task(&id.into()).expect("a known task");
    let own = |text: &Option<Text>| text.as_ref().map(|text| text.as_str().to_owned());
    let (name, model) = (own(&task.name), own(&task.model));
    (name, model, own(&task.effort), task.background)
}

fn told(
    name: &str,
    model: &str,
    effort: &str,
    background: bool,
) -> (Option<String>, Option<String>, Option<String>, bool) {
    let own = |text: &str| (!text.is_empty()).then(|| text.to_owned());
    (own(name), own(model), own(effort), background)
}

#[test]
fn a_subagent_has_its_name_model_effort_and_place() {
    let mut chat = Chat::new();
    chat.ask("Delegate");
    chat.begin();
    chat.call(
        "one",
        "Agent",
        json!({ "description": "Look", "prompt": "Look around", "subagent_type": "reviewer",
            "effort": "high", "run_in_background": false }),
    );
    let started = |run: &str, background: bool| {
        json!({ "task_id": "a1", "run_id": run, "tool_use_id": "one", "task_type": "local_agent",
            "description": "Look", "prompt": "Look around", "subagent_type": "reviewer",
            "is_backgrounded": background, "spawn_depth": 1 })
    };
    chat.system("task_started", started("r1", false));
    chat.until(|chat| !chat.tasks().is_empty());
    let known = facts(&chat.conversation, "a1");
    assert_eq!(known, told("reviewer", "", "high", false));

    let said = |agent: &str, uuid: &str, model: &str| {
        json!({ "type": "assistant", "uuid": uuid, "agent_id": agent, "parent_tool_use_id": "one",
            "subagent_type": "reviewer", "task_description": "Look",
            "message": { "id": uuid, "model": model, "content": [{ "type": "text", "text": "Found" }] } })
    };
    chat.say(said("a1", "s1", "claude-small-1"));
    chat.until(|chat| chat.tasks()[0].model.is_some());
    let known = facts(&chat.conversation, "a1");
    assert_eq!(known, told("reviewer", "Small", "high", false));
    // What the program wrote itself names no model.
    chat.say(said("a1", "s2", "<synthetic>"));
    chat.system(
        "task_updated",
        json!({ "task_id": "a1", "run_id": "r1", "patch": { "is_backgrounded": true } }),
    );
    chat.until(|chat| chat.tasks()[0].background);
    chat.system(
        "task_updated",
        json!({ "task_id": "a1", "run_id": "r1", "patch": { "status": "completed", "end_time": 5000 } }),
    );
    chat.until(|chat| chat.tasks()[0].state == TaskState::Done);
    let known = facts(&chat.conversation, "a1");
    assert_eq!(known, told("reviewer", "Small", "high", true));

    // Going on, it keeps its effort. Its model is told again.
    chat.system("task_started", started("r2", true));
    chat.until(|chat| chat.tasks().len() == 2);
    let known = facts(&chat.conversation, "a1/r2");
    assert_eq!(known, told("reviewer", "", "high", true));

    // One whose beginning was not reported, on a model that only the entry for
    // the default has.
    chat.say(said("a2", "s3", "claude-big-1"));
    chat.until(|chat| {
        chat.task(&"a2".into())
            .is_some_and(|task| task.model.is_some())
    });
    let known = facts(&chat.conversation, "a2");
    assert_eq!(known, told("reviewer", "claude-big-1", "", false));
}

#[test]
fn the_result_of_a_call_tells_what_the_beginning_did_not() {
    let mut chat = Chat::new();
    chat.ask("Delegate");
    chat.begin();
    // A fork works with the effort of the main agent, whatever the call says.
    for (call, kind, result) in [
        (
            "one",
            "general-purpose",
            json!({ "status": "completed", "agentId": "one-agent",
            "agentType": "general-purpose", "resolvedModel": "claude-small-1",
            "content": [{ "type": "text", "text": "Found" }] }),
        ),
        (
            "two",
            "fork",
            json!({ "status": "async_launched", "isAsync": true, "agentId": "two-agent",
            "description": "Look", "resolvedModel": "claude-other-1", "prompt": "Look around",
            "outputFile": "/tmp/two" }),
        ),
    ] {
        chat.call(
            call,
            "Agent",
            json!({ "description": "Look", "prompt": "Look around",
            "subagent_type": kind, "effort": "low" }),
        );
        // As versions before the fields wrote it.
        chat.system(
            "task_started",
            json!({ "task_id": format!("{call}-agent"),
            "tool_use_id": call, "task_type": "local_agent", "description": "Look" }),
        );
        chat.returned(
            call,
            json!([{ "type": "text", "text": "noise" }]),
            result,
            json!({}),
        );
    }
    chat.until(|chat| chat.tasks().len() == 2 && chat.tasks()[1].background);
    let known = facts(&chat.conversation, "one-agent");
    assert_eq!(known, told("general-purpose", "Small", "low", false));
    let known = facts(&chat.conversation, "two-agent");
    assert_eq!(known, told("", "claude-other-1", "", true));
}

#[test]
fn a_background_command_goes_on_and_can_be_watched_and_stopped() {
    let mut chat = Chat::new();
    let sent = chat.ask("Serve");
    chat.begin();
    chat.call(
        "bash",
        "Bash",
        json!({ "command": "serve", "run_in_background": true }),
    );
    chat.system(
        "task_started",
        json!({ "task_id": "b1", "tool_use_id": "bash", "task_type": "local_bash",
        "description": "Serve it", "is_backgrounded": true }),
    );
    chat.returned(
        "bash",
        json!("Command running in background with ID: b1."),
        json!({ "backgroundTaskId": "b1" }),
        json!({}),
    );
    // One in the foreground is no task.
    chat.call("short", "Bash", json!({ "command": "sleep 4" }));
    chat.system(
        "task_started",
        json!({ "task_id": "b2", "tool_use_id": "short", "task_type": "local_bash",
        "description": "Wait", "is_backgrounded": false }),
    );
    chat.returned("short", json!("ok"), json!({}), json!({}));
    chat.finish(json!({ "user_message_uuids": [sent["uuid"]] }));
    chat.idle(Outcome::Completed);
    assert_eq!(chat.conversation.tasks().len(), 1);
    let task: TaskId = "b1".into();
    let known = chat.conversation.task(&task).unwrap();
    assert_eq!(known.kind, TaskKind::Command("serve".into()));
    assert!(known.can_stop && known.state == TaskState::Running);
    assert!(known.background);
    assert_eq!(chat.state("bash"), Some(ItemState::Running));

    chat.act(Action::Follow {
        task: task.clone(),
        open: true,
    });
    for (output, truncated) in [("one\n", false), ("one\ntwo\n", false)] {
        let asked = chat.hear();
        assert_eq!(
            asked["request"],
            json!({ "subtype": "get_task_output", "task_id": "b1" })
        );
        chat.respond(
            &asked,
            json!({ "output": output, "total_bytes": output.len(), "truncated": truncated }),
        );
        chat.until(|chat| chat.tasks()[0].output.head() == output);
    }
    let asked = chat.hear();
    chat.respond(
        &asked,
        json!({ "output": "end\n", "total_bytes": 900, "truncated": true }),
    );
    chat.until(|chat| chat.tasks()[0].output.head() == "end\n");
    chat.act(Action::Follow {
        task: task.clone(),
        open: false,
    });

    let stop = chat.conversation.stop_task(&task).unwrap();
    chat.act(stop);
    let mut asked = chat.hear();
    if asked["request"]["subtype"] == "get_task_output" {
        asked = chat.hear();
    }
    assert_eq!(
        asked["request"],
        json!({ "subtype": "stop_task", "task_id": "b1" })
    );
    chat.system(
        "task_updated",
        json!({ "task_id": "b1", "patch": { "status": "killed" } }),
    );
    chat.until(|chat| chat.tasks()[0].state == TaskState::Stopped);
    assert_eq!(chat.state("bash"), Some(ItemState::Interrupted));
}

// --- Settings ------------------------------------------------------------

#[test]
fn settings_change_when_the_program_says_so() {
    let mut chat = Chat::new();
    let set = |chat: &mut Chat, kind, value: &str| {
        let action = chat.conversation.set_option(kind, &value.into()).unwrap();
        chat.act(action);
        chat.hear()
    };
    let current = |chat: &Chat, kind| chat.conversation.option(kind).unwrap().current.clone();

    let asked = set(&mut chat, OptionKind::Model, "small");
    assert_eq!(
        asked["request"],
        json!({ "subtype": "set_model", "model": "small" })
    );
    chat.respond(&asked, json!({ "model": "claude-small-1" }));
    let asked = chat.hear();
    chat.respond(&asked, settings("claude-small-1", Value::Null));
    chat.until(|chat| chat.option(OptionKind::Model).unwrap().current == Some("small".into()));
    assert!(chat
        .conversation
        .option(OptionKind::Effort)
        .unwrap()
        .values
        .is_empty());

    let asked = set(&mut chat, OptionKind::Model, "default");
    chat.respond_error(&asked, "not allowed");
    chat.until(|chat| chat.option(OptionKind::Model).unwrap().refused().is_some());
    assert_eq!(current(&chat, OptionKind::Model), Some("small".into()));

    let asked = set(&mut chat, OptionKind::Permission, "plan");
    assert_eq!(
        asked["request"],
        json!({ "subtype": "set_permission_mode", "mode": "plan" })
    );
    chat.respond(&asked, json!({ "mode": "plan" }));
    chat.until(|chat| chat.option(OptionKind::Permission).unwrap().current == Some("plan".into()));

    let asked = set(&mut chat, OptionKind::Permission, "acceptEdits");
    chat.respond(&asked, json!({ "mode": "plan" }));
    chat.until(|chat| {
        chat.option(OptionKind::Permission)
            .unwrap()
            .refused()
            .is_some()
    });
    assert_eq!(current(&chat, OptionKind::Permission), Some("plan".into()));
}

#[test]
fn an_effort_that_does_not_take_effect_is_refused() {
    let mut chat = Chat::new();
    for (in_use, refused) in [("xhigh", false), ("low", true)] {
        let value = if refused { "xhigh" } else { in_use };
        let action = chat
            .conversation
            .set_option(OptionKind::Effort, &value.into())
            .unwrap();
        chat.act(action);
        let asked = chat.hear();
        assert_eq!(
            asked["request"],
            json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": value } })
        );
        chat.respond(&asked, Value::Null);
        let asked = chat.hear();
        chat.respond(&asked, settings("claude-big-1", json!(in_use)));
        chat.until(|chat| {
            let effort = chat.option(OptionKind::Effort).unwrap();
            effort.changing().is_none() && effort.refused().is_some() == refused
        });
        let effort = chat.conversation.option(OptionKind::Effort).unwrap();
        assert_eq!(effort.current, Some(in_use.into()));
    }
}

#[test]
fn command_aliases_and_terminal_only_lists_follow_claude() {
    let mut chat = Chat::start(|_| {});
    chat.greet(json!({ "commands": [
        { "name": "compact", "description": "Shorten", "builtin": true, "aliases": ["summarize"] },
        { "name": "doctor", "description": "Check", "builtin": true, "aliases": ["checkup"] },
    ] }));
    chat.until(|chat| chat.typed("/checkup") == Typed::OnlyThere && chat.commands().len() == 1);
    let known = chat.conversation.commands();
    assert_eq!(known.len(), 1);
    assert_eq!(known[0].name.as_str(), "compact");
    assert_eq!(known[0].aliases, [Text::from("summarize")]);
    assert_eq!(chat.conversation.typed("/summarize"), Typed::Message);
    assert_eq!(chat.conversation.typed("/checkup"), Typed::OnlyThere);
    assert_eq!(chat.conversation.typed("/hologram"), Typed::Message);
    chat.system(
        "init",
        json!({ "model": "claude-big-1", "permissionMode": "default",
            "cwd": chat.home.path().join("work"), "skills": [],
            "terminal_slash_commands": ["hologram"] }),
    );
    chat.until(|chat| chat.typed("/hologram") == Typed::OnlyThere);
    assert_eq!(chat.conversation.typed("/checkup"), Typed::OnlyThere);
    assert_eq!(chat.conversation.typed("/summarize"), Typed::Message);
}

#[test]
fn custom_commands_are_commands_and_skills_are_skills() {
    let mut chat = Chat::start(|_| {});
    let long = "word ".repeat(100);
    chat.greet(json!({ "commands": [
        {
            "name": "compact", "description": "Shorten", "builtin": true,
            "aliases": [" summarize "],
        },
        {
            "name": "make", "description": "  Make\n  it  ", "argumentHint": "  [what]  ",
            "builtin": false, "aliases": [" mk "],
        },
        { "name": "tidy", "description": "Tidy up", "builtin": false },
        { "name": "long", "description": long, "builtin": false },
        { "name": "two words", "description": "No", "builtin": false },
    ] }));
    chat.system(
        "init",
        json!({
            "model": "claude-big-1", "permissionMode": "default",
            "cwd": chat.home.path().join("work"),
            "skills": ["tidy"],
            "slash_commands": ["compact", "make", "tidy", "long"],
        }),
    );
    chat.until(|conversation| {
        conversation
            .commands()
            .iter()
            .any(|command| command.name.as_str() == "make" && command.kind == CommandKind::Command)
    });
    let commands = chat.conversation.commands();
    let names: Vec<_> = commands
        .iter()
        .map(|command| (command.name.as_str(), command.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("compact", CommandKind::Command),
            ("make", CommandKind::Command),
            ("tidy", CommandKind::Skill),
            ("long", CommandKind::Command),
        ]
    );
    let find = |name: &str| {
        commands
            .iter()
            .find(|command| command.name.as_str() == name)
            .unwrap()
    };
    assert_eq!(find("compact").aliases[0].as_str(), "summarize");
    assert_eq!(find("make").description.as_str(), "Make it");
    assert_eq!(
        find("make").hint.as_ref().map(|hint| hint.as_str()),
        Some("[what]")
    );
    assert_eq!(find("make").aliases[0].as_str(), "mk");
    let long = find("long").description.as_str();
    assert!(long.chars().count() <= 300 && long.chars().count() > 250);
    assert!(!long.contains('\n'));
}

#[test]
fn a_conversation_without_a_name_gets_one_from_its_first_message() {
    let mut chat = Chat::new();
    // Too little for a name: the next message is asked about.
    for (text, title) in [("Hm", json!(null)), ("Fix the parser", json!("Parser fix"))] {
        let sent = chat.ask(text);
        chat.begin();
        while chat.naming.is_empty() {
            let message = chat.hear_all();
            if message["request"]["subtype"] == "generate_session_title" {
                chat.naming.push(message);
            }
        }
        let asked = chat.naming.remove(0);
        assert_eq!(asked["request"]["description"], text);
        assert_eq!(asked["request"]["persist"], true);
        chat.respond(&asked, json!({ "title": title }));
        chat.fate(&sent, "completed");
        chat.finish(json!({}));
        chat.idle(Outcome::Completed);
    }
    assert_eq!(chat.conversation.title().unwrap().as_str(), "Parser fix");
    assert_eq!(chat.conversation.first_prompt().unwrap().as_str(), "Hm");
    // One that has a name is left alone.
    let sent = chat.ask("Go on");
    chat.begin();
    chat.fate(&sent, "completed");
    chat.finish(json!({}));
    chat.idle(Outcome::Completed);
    let sent = chat.ask("And on");
    assert!(chat.naming.is_empty());
    chat.begin();
    chat.fate(&sent, "completed");
    chat.finish(json!({}));
    chat.idle(Outcome::Completed);
    // Another conversation has none, also when an earlier answer comes late.
    let reset = |chat: &mut Chat, id: &str| {
        chat.system("conversation_reset", json!({ "new_conversation_id": id }));
        chat.until(|chat| chat.id() == Some(&id.into()) && chat.title().is_none());
    };
    let asked = |chat: &mut Chat| {
        while chat.naming.is_empty() {
            let message = chat.hear_all();
            if message["request"]["subtype"] == "generate_session_title" {
                chat.naming.push(message);
            }
        }
        chat.naming.remove(0)
    };
    reset(&mut chat, "another");
    let sent = chat.ask("Write a poem");
    chat.begin();
    let late = asked(&mut chat);
    chat.fate(&sent, "completed");
    chat.finish(json!({}));
    chat.idle(Outcome::Completed);
    reset(&mut chat, "third");
    chat.respond(&late, json!({ "title": "Poem" }));
    chat.ask("Draw a map");
    chat.begin();
    let now = asked(&mut chat);
    assert_eq!(now["request"]["description"], "Draw a map");
    assert_eq!(chat.conversation.title(), None);
    chat.respond(&now, json!({ "title": "Map" }));
    chat.until(|chat| chat.title() == Some(&"Map".into()));
}

#[test]
fn title_folder_commands_and_a_new_beginning_are_reported() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.begin();
    chat.system("session_title_changed", json!({ "title": "A name" }));
    let other = chat.home.path().join("other");
    std::fs::create_dir(&other).unwrap();
    chat.system(
        "init",
        json!({ "model": "claude-big-1", "permissionMode": "plan", "cwd": other,
        "skills": [], "terminal_slash_commands": ["compact"] }),
    );
    chat.system(
        "compact_boundary",
        json!({ "uuid": "c", "content": "Shortened" }),
    );
    chat.until(|chat| chat.item(&"c".into()).is_some());
    assert_eq!(chat.conversation.title(), Some(&"A name".into()));
    assert_eq!(chat.conversation.directory(), Some(&other.into()));
    assert_eq!(chat.conversation.commands().len(), 1);
    chat.system("commands_changed", json!({ "commands": [] }));
    chat.system(
        "conversation_reset",
        json!({ "new_conversation_id": "another" }),
    );
    chat.until(|chat| chat.id() == Some(&"another".into()) && chat.items(None).is_empty());
    assert!(chat.conversation.commands().is_empty());
    chat.say(json!({ "type": "hologram", "content": "?" }));
    chat.say(json!({ "type": "heartbeat", "count": 3 }));
    chat.system("wave", json!({ "content": "?" }));
    chat.until(|chat| chat.items(None).len() == 2);
    assert_eq!(chat.texts(), ["unknown: hologram", "unknown: wave"]);
}

// --- The end -------------------------------------------------------------

#[cfg(unix)]
fn is_running(pid: u32) -> bool {
    let output = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let state = String::from_utf8(output.stdout).unwrap();
    !state.trim().is_empty() && !state.trim().starts_with('Z')
}

#[test]
fn closing_lets_an_idle_program_end_by_itself() {
    let mut chat = Chat::new();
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

#[cfg(unix)]
#[test]
fn closing_stops_an_answer_and_ends_what_runs_in_the_background() {
    let mut chat = Chat::new();
    chat.ask("Work");
    chat.begin();
    chat.permission("ask-1", "Bash", json!({ "command": "make" }), json!({}));
    chat.order("child");
    let child = chat.hear().as_u64().unwrap() as u32;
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
    assert_eq!(chat.hear()["request"]["subtype"], "interrupt");
    assert_eq!(chat.hear(), "end of input");
    assert!(closing.join().unwrap() < Duration::from_millis(1500));
    assert!(!is_running(child));
}

#[cfg(unix)]
#[test]
fn a_program_that_is_left_at_work_goes_on_with_what_it_was_given() {
    let mut chat = Chat::new();
    assert!(chat.connection.as_ref().unwrap().can_leave());
    chat.ask("Work");
    chat.begin();
    chat.order("child");
    let child = chat.hear().as_u64().unwrap() as u32;
    let id = chat.conversation.enqueue(text_prompt("And then this"));
    let action = chat.conversation.prompt_now(id).unwrap();
    chat.act(action);
    let connection = chat.connection.take().unwrap();
    let began = Instant::now();
    connection.leave_at_work(LIMIT);
    assert!(began.elapsed() < LIMIT / 4);
    let next = chat.hear();
    assert_eq!(next["message"]["content"][0]["text"], "And then this");
    assert_eq!(chat.hear(), "end of input", "nothing interrupts it");
    assert!(is_running(child));
    // It is still read, and ends when it is done.
    chat.order("child");
    let other = chat.hear().as_u64().unwrap() as u32;
    chat.order("exit 0");
    for child in [child, other] {
        assert!(is_running(child));
        std::process::Command::new("kill")
            .arg(child.to_string())
            .status()
            .unwrap();
    }
}

#[cfg(unix)]
#[test]
fn a_program_that_ignores_everything_is_ended_by_force() {
    let home = tempfile::tempdir().unwrap();
    let script = home.path().join("deaf");
    std::fs::write(
        &script,
        "#!/bin/sh\ntrap '' TERM\nsleep 60 &\necho $$ $! > ../pids\nwhile :; do sleep 1; done\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    for drops in [false, true] {
        let pids = home.path().join("pids");
        let _ = std::fs::remove_file(&pids);
        let (open, _listener) = open_with(home.path(), |open| open.program = script.clone());
        let connection = claude::open(open, channel().0, Arc::new(|_| {})).unwrap();
        let deadline = Instant::now() + LIMIT;
        let pids = loop {
            let text = std::fs::read_to_string(&pids).unwrap_or_default();
            if text.ends_with('\n') {
                break text;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        };
        let began = Instant::now();
        if drops {
            drop(connection);
            assert!(began.elapsed() < Duration::from_millis(700));
        } else {
            connection.close(Duration::from_secs(1));
            assert!(began.elapsed() < Duration::from_millis(1500));
        }
        for pid in pids.split_whitespace() {
            assert!(!is_running(pid.parse().unwrap()));
        }
    }
}

// --- The stored conversation ----------------------------------------------

/// Writes a transcript line by line.
struct Store {
    home: tempfile::TempDir,
    lines: Vec<Value>,
    last: Option<String>,
}

impl Store {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("claude/projects/project")).unwrap();
        Self {
            home,
            lines: Vec::new(),
            last: None,
        }
    }

    fn beside(&self) -> std::path::PathBuf {
        self.home
            .path()
            .join("claude/projects/project")
            .join(RESUMED)
    }

    /// Adds a line after `parent`.
    fn after(&mut self, parent: Option<&str>, uuid: &str, line: Value) {
        self.lines.push(with(
            json!({ "uuid": uuid, "parentUuid": parent, "isSidechain": false,
                "timestamp": "2026-01-02T03:04:05.678Z" }),
            line,
        ));
        self.last = Some(uuid.to_owned());
    }

    fn add(&mut self, uuid: &str, line: Value) {
        let last = self.last.clone();
        self.after(last.as_deref(), uuid, line);
    }

    fn user(&mut self, uuid: &str, content: impl Into<Value>) {
        let content: Value = content.into();
        self.add(
            uuid,
            json!({ "type": "user", "message": { "role": "user", "content": content } }),
        );
    }

    fn text(&mut self, uuid: &str, text: &str) {
        self.add(uuid, answer(uuid, json!({ "type": "text", "text": text })));
    }

    fn write(&self) {
        let text: String = self.lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(self.beside().with_extension("jsonl"), text).unwrap();
    }

    fn open(self) -> Chat {
        self.write();
        Chat::resumed(self.home)
    }
}

fn answer(message: &str, block: Value) -> Value {
    json!({ "type": "assistant", "message": { "id": message, "role": "assistant", "content": [block] } })
}

fn called(id: &str, name: &str, input: Value) -> Value {
    json!({ "type": "tool_use", "id": id, "name": name, "input": input })
}

fn result(call: &str, content: &str, result: Value) -> Value {
    json!({
        "type": "user", "toolUseResult": result,
        "message": { "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": call, "content": content },
        ] },
    })
}

#[test]
fn a_resumed_conversation_shows_its_history_first() {
    let mut store = Store::new();
    store.lines.push(json!({ "type": "session-owner" }));
    store.user("u1", "Hello");
    store.add(
        "x1",
        json!({ "type": "attachment", "attachment": { "type": "environment" } }),
    );
    store.text("a1", "Hi");
    store.add(
        "m1",
        json!({ "type": "user", "isMeta": true, "message": { "content": "caveat" } }),
    );
    store.user("u2", "<command-name>/compact</command-name>\n<command-message>compact</command-message>\n<command-args>all of it</command-args>");
    store.add("s1", json!({ "type": "system", "subtype": "local_command", "content": "<local-command-stdout>Done</local-command-stdout>" }));
    store.after(None, "c1", json!({ "type": "system", "subtype": "compact_boundary", "content": "Compacted", "logicalParentUuid": "s1" }));
    store.add(
        "c2",
        json!({ "type": "user", "isCompactSummary": true, "message": { "content": "summary" } }),
    );
    store.user("b1", "<bash-input>ls</bash-input>");
    store.user(
        "b2",
        "<bash-stdout>files</bash-stdout><bash-stderr></bash-stderr>",
    );
    store.user("u3", json!([
        { "type": "text", "text": "<system-reminder>secret</system-reminder>" },
        { "type": "text", "text": "Again" },
        { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AQID" } },
    ]));
    store.add(
        "t1",
        answer("t1", json!({ "type": "thinking", "thinking": "" })),
    );
    store.add("q1", json!({ "type": "attachment", "attachment": { "type": "queued_command", "prompt": "And this", "commandMode": "prompt" } }));
    store.add(
        "e1",
        with(
            answer("e1", json!({ "type": "text", "text": "Overloaded" })),
            json!({ "error": "server_error" }),
        ),
    );
    store.user("i1", "[Request interrupted by user]");
    store
        .lines
        .push(json!({ "type": "ai-title", "aiTitle": "Made by the program" }));
    store
        .lines
        .push(json!({ "type": "custom-title", "customTitle": "Given" }));
    let chat = store.open();
    assert_eq!(
        chat.texts(),
        [
            "user: Hello",
            "answer: Hi",
            "user: /compact all of it",
            "notice: Done",
            "notice: Compacted",
            "tool: files Done",
            "user: Again",
            "user: And this",
            "notice: Overloaded",
        ]
    );
    assert_eq!(chat.conversation.title(), Some(&"Given".into()));
    assert_eq!(chat.conversation.older(None), Older::No);
    let kinds: Vec<_> = chat
        .seen
        .iter()
        .take(3)
        .map(|event| match event {
            Event::Opened(_) => "opened",
            Event::Activity(Activity::Loading) => "loading",
            Event::History { parent: None, .. } => "history",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["opened", "loading", "history"]);
}

#[test]
fn older_items_come_page_by_page() {
    let mut store = Store::new();
    for turn in 0..60 {
        store.user(&format!("u{turn}"), format!("Question {turn}"));
        store.text(&format!("a{turn}"), &format!("Answer {turn}"));
    }
    let mut chat = store.open();
    assert_eq!(chat.texts().len(), 40);
    assert_eq!(chat.texts()[0], "user: Question 40");
    // Its name and its beginning may be in what is not loaded.
    assert_eq!(chat.conversation.first_prompt(), None);
    chat.ask("Go on");
    chat.begin();
    assert!(chat.naming.is_empty());
    chat.load_all();
    assert_eq!(
        chat.conversation.first_prompt().unwrap().as_str(),
        "Question 0"
    );
    let expected: Vec<_> = (0..60)
        .flat_map(|turn| {
            [
                format!("user: Question {turn}"),
                format!("answer: Answer {turn}"),
            ]
        })
        .chain(["user: Go on".to_owned()])
        .collect();
    assert_eq!(chat.texts(), expected);
}

#[test]
fn only_the_branch_in_use_is_shown_with_its_parallel_calls() {
    let mut store = Store::new();
    store.user("u1", "One");
    store.text("left", "Left behind");
    store.after(
        Some("u1"),
        "a1",
        answer("m", called("t1", "Bash", json!({ "command": "a" }))),
    );
    store.add(
        "a2",
        answer("m", called("t2", "Bash", json!({ "command": "b" }))),
    );
    store.add(
        "a3",
        answer("m", called("t3", "Bash", json!({ "command": "c" }))),
    );
    store.after(Some("a1"), "r1", result("t1", "first", json!({})));
    store.after(Some("a2"), "r2", result("t2", "second", json!({})));
    store.after(
        Some("a3"),
        "r3",
        with(
            result("t3", "no", json!("Error")),
            json!({ "permissionDecision": { "decision": "reject" } }),
        ),
    );
    // The answer goes on after the first result only.
    store.after(
        Some("r1"),
        "a4",
        answer("n", json!({ "type": "text", "text": "Done" })),
    );
    store.add(
        "a5",
        answer("o", called("t4", "Bash", json!({ "command": "d" }))),
    );
    let chat = store.open();
    assert_eq!(
        chat.texts(),
        [
            "user: One",
            "tool: first Done",
            "tool: second Done",
            "tool:  Refused",
            "answer: Done",
            "tool:  Interrupted",
        ]
    );
}

#[test]
fn a_missing_parent_does_not_hide_what_is_before_it() {
    let mut store = Store::new();
    store.user("u1", "One");
    store.text("a1", "First");
    store.after(
        Some("lost"),
        "u2",
        json!({ "type": "user", "message": { "content": "Two" } }),
    );
    store.lines.push(json!("not an object"));
    let chat = store.open();
    assert_eq!(chat.texts(), ["user: One", "answer: First", "user: Two"]);
}

#[test]
fn lines_of_any_length_are_passed() {
    let mut store = Store::new();
    let long = |length: usize| "x".repeat(length);
    store.user("u1", "One");
    store.add(
        "a1",
        answer("a1", called("big", "Read", json!({ "file_path": "/a" }))),
    );
    let mut line = result("big", &long(9 * 1024 * 1024), json!({}));
    // As the program writes it: the call before its result.
    line["message"] = json!({ "content": [{ "tool_use_id": "big", "type": "tool_result", "content": long(9 * 1024 * 1024) }] });
    store.add("r1", line);
    store.text("a2", &long(9 * 1024 * 1024));
    store.text("a3", &long(300_000));
    let mut chat = store.open();
    chat.load_all();
    let texts = chat.texts();
    assert_eq!(texts.len(), 4);
    assert_eq!(texts[0], "user: One");
    assert_eq!(texts[1], "tool: The result is too large to show. Done");
    assert_eq!(texts[2], "unknown: Message over 8 MB");
    assert_eq!(texts[3].len(), "answer: ".len() + 300_000);
}

#[test]
fn stored_subagents_and_commands_are_tasks() {
    let mut store = Store::new();
    store.user("u1", "One");
    let agent = json!({ "description": "Look", "prompt": "Look around" });
    store.add("a1", answer("a1", called("t1", "Agent", agent.clone())));
    store.add("r1", result("t1", "noise", json!({ "status": "completed", "agentId": "one", "content": [{ "type": "text", "text": "Found" }] })));
    store.add(
        "a2",
        answer(
            "a2",
            called(
                "t2",
                "Bash",
                json!({ "command": "serve", "description": "Serve" }),
            ),
        ),
    );
    store.add(
        "r2",
        result("t2", "running", json!({ "backgroundTaskId": "two" })),
    );
    store.add("a3", answer("a3", called("t3", "Agent", agent)));
    store.user("n1", "<task-notification>\n<task-id>two</task-id>\n<status>failed</status>\n<summary>It failed</summary>\n</task-notification>");
    store.add(
        "n2",
        json!({ "type": "attachment", "attachment": {
            "type": "queued_command", "commandMode": "task-notification",
            "prompt": "<task-notification>\n<task-id>two</task-id>\n<status>stopped</status>\n</task-notification>",
        } }),
    );
    let subagents = store.beside().join("subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    std::fs::write(
        subagents.join("agent-three.meta.json"),
        json!({ "toolUseId": "t3" }).to_string(),
    )
    .unwrap();
    let mut own = String::new();
    let mut parent = Value::Null;
    for (uuid, line) in [
        (
            "s1",
            json!({ "type": "user", "message": { "content": "Look around" } }),
        ),
        (
            "s2",
            answer("s2", json!({ "type": "text", "text": "I look" })),
        ),
    ] {
        own += &format!(
            "{}\n",
            with(
                line,
                json!({ "uuid": uuid, "parentUuid": parent, "isSidechain": true })
            )
        );
        parent = uuid.into();
    }
    std::fs::write(subagents.join("agent-one.jsonl"), own).unwrap();
    let mut chat = store.open();
    let states: Vec<_> = chat
        .conversation
        .tasks()
        .iter()
        .map(|task| (task.id.as_str().to_owned(), task.state, task.can_stop))
        .collect();
    assert_eq!(
        states,
        [
            ("one".to_owned(), TaskState::Done, false),
            ("two".to_owned(), TaskState::Stopped, false),
            ("three".to_owned(), TaskState::Lost, false),
        ]
    );
    let one: TaskId = "one".into();
    let task = chat.conversation.task(&one).unwrap();
    assert_eq!(task.result, Some("Found".into()));
    assert!(task.started.is_some());
    assert_eq!(chat.state("t2"), Some(ItemState::Interrupted));
    assert_eq!(chat.state("t3"), Some(ItemState::Interrupted));

    assert!(chat.conversation.items(Some(&one)).is_empty());
    chat.act(Action::Follow {
        task: one.clone(),
        open: true,
    });
    chat.until(|chat| chat.items(Some(&"one".into())).len() == 1);
    // The program looked after the lost one.
    chat.system(
        "task_notification",
        json!({ "task_id": "three", "status": "stopped" }),
    );
    chat.until(|chat| chat.task(&"three".into()).unwrap().state == TaskState::Stopped);
}

#[test]
fn a_stored_subagent_has_its_name_model_effort_and_place() {
    let mut store = Store::new();
    store.user("u1", "One");
    let agent = |more: Value| {
        with(
            json!({ "description": "Look", "prompt": "Look around" }),
            more,
        )
    };
    let calls = [
        // What its own file says counts more than how it began.
        (
            "one",
            agent(json!({ "run_in_background": false, "effort": "low" })),
            json!({ "status": "completed", "agentId": "one", "agentType": "general-purpose",
                "resolvedModel": "claude-big-1", "content": [{ "type": "text", "text": "Found" }] }),
        ),
        // Without a file of its own.
        (
            "two",
            agent(json!({ "subagent_type": "explorer", "effort": "low" })),
            json!({ "status": "async_launched", "isAsync": true, "agentId": "two",
                "resolvedModel": "claude-small-1" }),
        ),
        // Only the description says what it was.
        (
            "three",
            agent(json!({})),
            json!({ "status": "async_launched", "agentId": "three" }),
        ),
        // Nothing says it.
        (
            "four",
            agent(json!({ "model": "opus" })),
            json!({ "status": "completed", "agentId": "four" }),
        ),
    ];
    for (id, input, ended) in calls {
        store.add(&format!("a-{id}"), answer(id, called(id, "Agent", input)));
        store.add(&format!("r-{id}"), result(id, "noise", ended));
    }
    store.add(
        "a-five",
        answer(
            "five",
            called("five", "Agent", agent(json!({ "run_in_background": true }))),
        ),
    );
    let subagents = store.beside().join("subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    let write = |name: &str, text: String| std::fs::write(subagents.join(name), text).unwrap();
    let line = |uuid: &str, model: &str, effort: &str| {
        let said = answer(uuid, json!({ "type": "text", "text": "I look" }));
        let mut line = with(
            said,
            json!({ "uuid": uuid, "isSidechain": true, "agentId": "one", "effort": effort }),
        );
        line["message"]["model"] = model.into();
        format!("{line}\n")
    };
    write(
        "agent-one.jsonl",
        line("s1", "claude-big-1", "high")
            + &line("s2", "claude-small-1", "medium")
            + &line("s3", "<synthetic>", "high"),
    );
    for (id, kind) in [("three", "planner"), ("five", "planner")] {
        let about = json!({ "agentType": kind, "description": "Look", "toolUseId": id,
            "spawnDepth": 1, "model": "claude-small-1" });
        write(&format!("agent-{id}.meta.json"), about.to_string());
    }
    let chat = store.open();
    let known = |id: &str| facts(&chat.conversation, id);
    assert_eq!(
        known("one"),
        told("general-purpose", "Small", "medium", false)
    );
    assert_eq!(known("two"), told("explorer", "Small", "low", true));
    assert_eq!(known("three"), told("planner", "Small", "", true));
    assert_eq!(known("four"), told("", "", "", false));
    assert_eq!(known("five"), told("planner", "Small", "", true));
}

#[cfg(unix)]
#[test]
fn links_out_of_the_data_directory_are_not_followed() {
    use std::os::unix::fs::symlink;
    let mut store = Store::new();
    store.user("u1", "One");
    store.add(
        "a1",
        answer("a1", called("t1", "Bash", json!({ "command": "yes" }))),
    );
    let text = "<persisted-output>\nOutput too large (1KB). Full output saved to: /x/out.txt\n";
    store.add("r1", result("t1", text, json!({})));
    let results = store.beside().join("tool-results");
    std::fs::create_dir_all(&results).unwrap();
    let outside = store.home.path().join("outside");
    std::fs::write(&outside, "outside").unwrap();
    symlink(&outside, results.join("out.txt")).unwrap();
    let chat = store.open();
    assert_eq!(chat.texts().len(), 2);
    assert!(!chat.tool("t1").output.head().contains("outside"));

    let store = Store::new();
    let line = json!({ "type": "user", "uuid": "u", "message": { "content": "outside" } });
    let outside = store.home.path().join("outside.jsonl");
    std::fs::write(&outside, format!("{line}\n")).unwrap();
    symlink(&outside, store.beside().with_extension("jsonl")).unwrap();
    let chat = Chat::resumed(store.home);
    assert!(chat.texts().is_empty());
}

// --- Privacy -------------------------------------------------------------

#[test]
fn no_content_reaches_debug_or_an_error() {
    const MARKER: &str = "MARKER-0451";
    let mut store = Store::new();
    store.user("u1", MARKER);
    store.add(
        "a1",
        answer(
            "a1",
            called(
                "t0",
                "Bash",
                json!({ "command": MARKER, "description": MARKER }),
            ),
        ),
    );
    store.add(
        "r1",
        result("t0", MARKER, json!({ "backgroundTaskId": MARKER })),
    );
    store
        .lines
        .push(json!({ "type": "custom-title", "customTitle": MARKER }));
    let mut chat = store.open();
    chat.ask(MARKER);
    chat.begin();
    chat.piece(json!({ "type": "message_start", "message": { "id": MARKER } }));
    chat.piece(json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": MARKER } }));
    chat.piece(json!({ "type": "content_block_delta", "index": 0, "delta": { "text": MARKER } }));
    chat.call("t1", MARKER, json!({ MARKER: MARKER }));
    chat.returned("t1", json!(MARKER), json!({}), json!({ "is_error": true }));
    chat.permission("ask", MARKER, json!({ "x": MARKER }), json!({
        "blocked_path": MARKER, "decision_reason": MARKER,
        "permission_suggestions": [{ "type": "addDirectories", "directories": [MARKER], "destination": "session" }],
    }));
    chat.system("task_started", json!({ "task_id": MARKER, "task_type": "local_agent", "description": MARKER, "prompt": MARKER, "subagent_type": MARKER }));
    chat.system("informational", json!({ "content": MARKER }));
    chat.say(json!({ "type": MARKER, "content": MARKER }));
    chat.until(|chat| chat.items(None).len() == 7);
    let action = chat
        .conversation
        .set_option(OptionKind::Model, &"small".into())
        .unwrap();
    chat.act(action);
    let asked = chat.hear();
    chat.respond_error(&asked, MARKER);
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

#[test]
fn rules_that_the_program_leaves_out_are_told_once() {
    let mut chat = Chat::new();
    chat.order(
        "errors Ignoring 2 permissions.allow entries from .claude/settings.json: this workspace \
         has not been trusted. Run Claude Code interactively here once.",
    );
    // It is read beside the messages.
    std::thread::sleep(Duration::from_millis(200));
    for text in ["One", "Two"] {
        let sent = chat.ask(text);
        chat.begin();
        chat.finish(json!({ "user_message_uuids": [sent["uuid"]] }));
        chat.idle(Outcome::Completed);
    }
    let told = |item: &&Item| matches!(&item.kind, ItemKind::Notice(notice) if notice.text.as_str().contains("allow rules"));
    assert_eq!(chat.conversation.items(None).iter().filter(told).count(), 1);
}

/// The interface works on the conversation: it is read along, and nothing is
/// started or sent.
#[test]
fn a_conversation_of_the_running_interface_is_read_along() {
    let mut store = Store::new();
    store.user("u1", "Old");
    store.add(
        "a1",
        answer("a1", called("t1", "Bash", json!({ "command": "old" }))),
    );
    store.user("u2", "Now");
    store.add(
        "a2",
        answer("a2", called("t2", "Bash", json!({ "command": "sleep 9" }))),
    );
    store.write();
    let (events, seen) = std::sync::mpsc::channel();
    let open = made_chat::Open {
        program: "/nowhere/claude".into(),
        arguments: Vec::new(),
        folder: store.home.path().to_path_buf(),
        environment: vec![(
            "CLAUDE_CONFIG_DIR".into(),
            store.home.path().join("claude").into(),
        )],
        conversation: Some(RESUMED.into()),
        branch: None,
        options: Vec::new(),
    };
    let connection = made_chat::claude::watch(open, events, std::sync::Arc::new(|_| {})).unwrap();
    let mut conversation = made_chat::Conversation::new();
    let until = |conversation: &mut made_chat::Conversation,
                 done: &dyn Fn(&made_chat::Conversation) -> bool| {
        while !done(conversation) {
            let event = seen.recv_timeout(std::time::Duration::from_secs(10));
            conversation.apply(event.expect("it is reported"));
        }
    };
    let states = |conversation: &made_chat::Conversation| -> Vec<ItemState> {
        let tools = conversation.items(None).iter();
        tools
            .filter(|item| matches!(item.kind, ItemKind::Tool(_)))
            .map(|item| item.state)
            .collect()
    };
    until(&mut conversation, &|it| it.is_working());
    assert_eq!(
        states(&conversation),
        [ItemState::Interrupted, ItemState::Running]
    );
    let refused = connection.send(made_chat::Action::Stop);
    assert!(refused.is_err(), "it only reads");

    store.add("r2", result("t2", "slept", json!({ "stdout": "slept" })));
    store.text("a3", "Finished");
    store.write();
    until(&mut conversation, &|it| it.items(None).len() == 5);
    assert_eq!(
        states(&conversation),
        [ItemState::Interrupted, ItemState::Done]
    );
    assert!(conversation.is_working(), "the owner tells the end");
    connection.close(std::time::Duration::from_secs(2));
}

/// A command in the background goes on after the answer that started it, as
/// long as the same interface runs.
#[test]
fn background_work_of_the_running_interface_is_known() {
    // All entries of `Store` were written at 1767323045 s.
    let since = |started: u64, ending: &[(&str, &str)], stopped: bool| {
        let mut store = Store::new();
        store.user("u1", "Serve");
        let input = json!({ "command": "serve", "run_in_background": true });
        store.add("a1", answer("a1", called("t1", "Bash", input)));
        store.add(
            "r1",
            result("t1", "running", json!({ "backgroundTaskId": "b1" })),
        );
        store.text("a2", "It serves");
        store.user("u2", "Thanks");
        store.text("a3", "Fine");
        for (uuid, text) in ending {
            store.user(uuid, *text);
        }
        if stopped {
            let stop = called("t2", "TaskStop", json!({ "task_id": "b1" }));
            store.add("a4", answer("a4", stop));
            store.add("r4", result("t2", "stopped", json!({})));
        }
        let sessions = store.home.path().join("claude/sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let process = json!({ "sessionId": RESUMED, "startedAt": started * 1000 });
        std::fs::write(sessions.join("1.json"), process.to_string()).unwrap();
        store.write();
        store
    };
    let open = |store: &Store| made_chat::Open {
        program: "/nowhere/claude".into(),
        arguments: Vec::new(),
        folder: store.home.path().to_path_buf(),
        environment: vec![(
            "CLAUDE_CONFIG_DIR".into(),
            store.home.path().join("claude").into(),
        )],
        conversation: Some(RESUMED.into()),
        branch: None,
        options: Vec::new(),
    };
    let runs = |store: &Store| made_chat::claude::look(&open(store)).unwrap().runs;
    let end = "<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n</task-notification>";
    let mut store = since(1_767_323_000, &[], false);
    assert!(runs(&store));
    assert!(!runs(&since(1_767_323_100, &[], false)), "an older one's");
    assert!(!runs(&since(1_767_323_000, &[("n1", end)], false)));
    assert!(
        !runs(&since(1_767_323_000, &[], true)),
        "the agent ended it"
    );

    let (events, seen) = std::sync::mpsc::channel();
    let connection =
        made_chat::claude::watch(open(&store), events, std::sync::Arc::new(|_| {})).unwrap();
    let mut conversation = made_chat::Conversation::new();
    let mut until = |state: TaskState| {
        while conversation.tasks().first().map(|task| task.state) != Some(state) {
            let event = seen.recv_timeout(Duration::from_secs(10));
            conversation.apply(event.expect("it is reported"));
        }
    };
    until(TaskState::Running);
    store.user("n1", end);
    store.write();
    until(TaskState::Done);
    connection.close(Duration::from_secs(2));
}

// --- How an answer was made ----------------------------------------------

#[test]
fn a_stored_answer_tells_what_wrote_it_without_the_time_of_its_tools() {
    let mut store = Store::new();
    let at = |second: u32| format!("2026-01-02T03:04:{second:02}.000Z");
    let part = |message: &str, second: u32, block: Value| {
        with(
            answer(message, block),
            json!({ "timestamp": at(second), "effort": "medium", "message": {
                "id": message, "model": "unlisted-1", "usage": { "output_tokens": 90 } } }),
        )
    };
    store.user("u1", "Go");
    store.lines.last_mut().unwrap()["timestamp"] = at(0).into();
    let text = |text: &str| json!({ "type": "text", "text": text });
    let mut first = part("m", 2, text("I look"));
    first["message"]["content"] = json!([text("I look")]);
    store.add("a1", first);
    let mut look = part("m", 3, json!({}));
    look["message"]["content"] = json!([called("t1", "Bash", json!({ "command": "a" }))]);
    store.add("a2", look);
    store.add(
        "r1",
        with(
            result("t1", "done", json!({})),
            json!({ "timestamp": at(40) }),
        ),
    );
    let mut last = part("n", 46, json!({}));
    last["message"]["content"] = json!([text("Done")]);
    store.add("a3", last);
    let chat = store.open();
    let made: Vec<_> = chat
        .conversation
        .items(None)
        .iter()
        .map(|item| item.made.clone())
        .collect();
    let told = |seconds| {
        Some(made_chat::Made {
            model: Some("unlisted-1".into()),
            effort: Some("medium".into()),
            written: Some((90, Duration::from_secs(seconds))),
        })
    };
    // Once for each request, at its last item.
    assert_eq!(made, [None, None, told(3), told(6)]);
}

#[test]
fn a_live_answer_tells_what_wrote_it() {
    let mut chat = Chat::new();
    chat.ask("Hello");
    chat.begin();
    chat.piece(json!({ "type": "message_start",
        "message": { "id": "m", "model": "unlisted-1" } }));
    chat.piece(json!({ "type": "content_block_start", "index": 0,
        "content_block": { "type": "text", "text": "Hi" } }));
    chat.piece(json!({ "type": "content_block_stop", "index": 0 }));
    chat.piece(json!({ "type": "message_delta", "usage": { "output_tokens": 7 } }));
    chat.piece(json!({ "type": "message_stop" }));
    chat.until(|chat| {
        chat.item(&"m:0".into())
            .is_some_and(|item| item.made.is_some())
    });
    let made = chat
        .conversation
        .item(&"m:0".into())
        .unwrap()
        .made
        .clone()
        .unwrap();
    assert_eq!(made.model.as_deref(), Some("unlisted-1"));
    assert_eq!(made.written.unwrap().0, 7);
}

#[test]
fn a_look_back_finds_files_before_the_loaded_items() {
    let mut store = Store::new();
    store.user("u", "Make a page");
    store.text("a", "It is [here](page.html).");
    for turn in 0..60 {
        store.user(&format!("u{turn}"), "And?");
        store.text(&format!("a{turn}"), "Nothing new.");
    }
    let mut chat = store.open();
    assert_eq!(chat.texts().len(), 40);
    let action = chat.conversation.look_back().unwrap();
    assert!(chat.conversation.look_back().is_none(), "once");
    chat.act(action);
    chat.until(|chat| matches!(chat.earlier(), made_chat::Earlier::Found { .. }));
    let made_chat::Earlier::Found { items, whole } = chat.conversation.earlier() else {
        unreachable!()
    };
    assert!(*whole);
    let found: Vec<_> = items.iter().map(described).collect();
    assert_eq!(found, ["answer: It is [here](page.html)."]);
    // It loads nothing, and older items still come in their order.
    assert_eq!(chat.texts().len(), 40);
    chat.load_all();
    assert_eq!(chat.texts().len(), 122);
}

#[test]
fn a_look_from_outside_needs_no_program() {
    let mut store = Store::new();
    store.user("u", "Make a page");
    store.text("a", "It is [here](page.html).");
    store.write();
    let (mut open, listener) = open_with(store.home.path(), |open| {
        open.conversation = Some(RESUMED.into());
    });
    let found = claude::look(&open).unwrap();
    assert!(found.whole);
    let items: Vec<_> = found.items.iter().map(described).collect();
    assert_eq!(items, ["answer: It is [here](page.html)."]);

    open.conversation = Some("not-stored".into());
    assert!(claude::look(&open).is_none());
    listener.set_nonblocking(true).unwrap();
    assert!(listener.accept().is_err(), "it started the program");
}

// --- The task list ----------------------------------------------------------

fn task_lists(chat: &Chat) -> Vec<Vec<(String, StepState)>> {
    let items = chat.conversation.items(None).iter();
    let lists = items.filter_map(|item| match &item.kind {
        ItemKind::Plan(plan) => Some(&plan.steps),
        _ => None,
    });
    lists
        .map(|steps| {
            let steps = steps.iter();
            steps
                .map(|step| (step.text.as_str().to_owned(), step.state))
                .collect()
        })
        .collect()
}

fn created(id: &str, subject: &str) -> Value {
    json!({ "task": { "id": id, "subject": subject } })
}

#[test]
fn the_calls_of_the_task_list_show_as_one_list() {
    let mut chat = Chat::new();
    chat.begin();
    chat.piece(json!({ "type": "message_start", "message": { "id": "message-1" } }));
    for (index, id) in ["c1", "c2"].into_iter().enumerate() {
        let call = json!({ "type": "tool_use", "id": id, "name": "TaskCreate", "input": {} });
        chat.piece(json!({ "type": "content_block_start", "index": index, "content_block": call }));
    }
    chat.call("c1", "TaskCreate", json!({ "subject": "red" }));
    chat.call("c2", "TaskCreate", json!({ "subject": "blue" }));
    chat.returned("c1", "ok".into(), created("1", "red"), json!({}));
    chat.returned("c2", "ok".into(), created("2", "blue"), json!({}));
    let input = json!({ "taskId": "1", "status": "in_progress" });
    chat.call("c3", "TaskUpdate", input);
    let done = json!({ "success": true, "taskId": "1" });
    chat.returned("c3", "ok".into(), done, json!({}));
    chat.call("c4", "TaskList", json!({}));
    chat.returned("c4", "all".into(), json!({ "tasks": [] }), json!({}));
    chat.call("c5", "TaskUpdate", json!({ "taskId": "7" }));
    chat.returned("c5", "No".into(), json!({}), json!({ "is_error": true }));
    chat.until(|chat| chat.items(None).len() == 2);
    let list = [
        ("red".to_owned(), StepState::Running),
        ("blue".to_owned(), StepState::Open),
    ];
    assert_eq!(task_lists(&chat), [list]);
    // What failed is told.
    assert_eq!(chat.conversation.items(None)[1].state, ItemState::Failed);
}

#[test]
fn a_resumed_conversation_goes_on_with_its_task_list() {
    let mut store = Store::new();
    store.user("u1", "Go");
    let call = |id: &str, name: &str, input: Value| answer(id, called(id, name, input));
    store.add("c1", call("c1", "TaskCreate", json!({ "subject": "red" })));
    store.add("r1", result("c1", "ok", created("1", "red")));
    store.add("c2", call("c2", "TaskCreate", json!({ "subject": "blue" })));
    store.add("r2", result("c2", "ok", created("2", "blue")));
    store.user("u2", "Go on");
    let input = json!({ "taskId": "1", "status": "completed" });
    store.add("c3", call("c3", "TaskUpdate", input));
    let done = json!({ "success": true, "taskId": "1" });
    store.add("r3", result("c3", "ok", done));
    let mut chat = store.open();
    let list = |red, blue| vec![("red".to_owned(), red), ("blue".to_owned(), blue)];
    let mut lists = vec![
        list(StepState::Open, StepState::Open),
        list(StepState::Done, StepState::Open),
    ];
    assert_eq!(task_lists(&chat), lists);

    chat.begin();
    let input = json!({ "taskId": "2", "status": "completed" });
    chat.call("c4", "TaskUpdate", input);
    let done = json!({ "success": true, "taskId": "2" });
    chat.returned("c4", "ok".into(), done, json!({}));
    lists[1] = list(StepState::Done, StepState::Done);
    chat.until(|chat| {
        let last = chat.items(None).back().unwrap();
        matches!(&last.kind, ItemKind::Plan(plan)
            if plan.steps.iter().all(|step| step.state == StepState::Done))
    });
    assert_eq!(task_lists(&chat), lists);
}

#[test]
fn what_is_stored_already_does_not_change_the_task_list_twice() {
    let mut store = Store::new();
    store.user("u1", "Go");
    let create = |id: &str, subject: &str| {
        let input = json!({ "subject": subject });
        answer(id, called(id, "TaskCreate", input))
    };
    store.add("c1", create("c1", "red"));
    store.add("r1", result("c1", "ok", created("1", "red")));
    // So many that the first page has no list, and the file is read for it
    // with the first live call.
    for number in 0..300 {
        store.text(&format!("t{number}"), "More");
    }
    let before = store.lines.len();
    store.add("c2", create("c2", "blue"));
    store.add("r2", result("c2", "ok", created("2", "blue")));
    let later = store.lines.split_off(before);
    let path = store.beside().with_extension("jsonl");
    let mut chat = store.open();
    assert!(task_lists(&chat).is_empty());
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    for line in later {
        std::io::Write::write_all(&mut file, format!("{line}\n").as_bytes()).unwrap();
    }
    chat.begin();
    chat.call("c2", "TaskCreate", json!({ "subject": "blue" }));
    chat.returned("c2", "ok".into(), created("2", "blue"), json!({}));
    let list = ["red", "blue"].map(|text| (text.to_owned(), StepState::Open));
    chat.until(|chat| matches!(chat.items(None).back().unwrap().kind, ItemKind::Plan(_)));
    assert_eq!(task_lists(&chat), [list]);
}

#[test]
fn another_conversation_begins_without_the_tasks_of_the_last() {
    let mut chat = Chat::new();
    chat.begin();
    // The one with the first number is gone, and the second not over.
    chat.call("c1", "TaskCreate", json!({ "subject": "old" }));
    chat.returned("c1", "ok".into(), created("2", "old"), json!({}));
    chat.until(|chat| chat.items(None).len() == 1);
    let id = json!({ "new_conversation_id": "another" });
    chat.system("conversation_reset", id);
    for (call, id, subject) in [("c2", "1", "red"), ("c3", "2", "blue")] {
        chat.call(call, "TaskCreate", json!({ "subject": subject }));
        chat.returned(call, "ok".into(), created(id, subject), json!({}));
    }
    let list = ["red", "blue"].map(|text| (text.to_owned(), StepState::Open));
    chat.until(|chat| {
        let last = chat.items(None).back();
        last.is_some_and(|item| matches!(&item.kind, ItemKind::Plan(it) if it.steps.len() == 2))
    });
    assert_eq!(task_lists(&chat), [list]);
}

#[test]
fn a_list_that_is_written_whole_is_one_list_too() {
    let mut chat = Chat::new();
    chat.begin();
    chat.piece(json!({ "type": "message_start", "message": { "id": "message-1" } }));
    for (index, (id, status)) in [("w1", "in_progress"), ("w2", "completed")]
        .into_iter()
        .enumerate()
    {
        let call = json!({ "type": "tool_use", "id": id, "name": "TodoWrite", "input": {} });
        chat.piece(json!({ "type": "content_block_start", "index": index, "content_block": call }));
        let todos = json!([{ "content": "red", "status": status }]);
        chat.call(id, "TodoWrite", json!({ "todos": todos }));
        chat.returned(id, "ok".into(), json!({}), json!({}));
    }
    chat.until(|chat| {
        let last = chat.items(None).back();
        last.is_some_and(
            |item| matches!(&item.kind, ItemKind::Plan(it) if it.steps[0].state == StepState::Done),
        )
    });
    assert_eq!(task_lists(&chat), [[("red".to_owned(), StepState::Done)]]);
}

#[test]
fn a_task_list_is_followed_while_the_interface_works() {
    let mut store = Store::new();
    store.user("u1", "Go");
    let call = |id: &str, name: &str, input: Value| answer(id, called(id, name, input));
    store.add("c1", call("c1", "TaskCreate", json!({ "subject": "red" })));
    store.add("r1", result("c1", "ok", created("1", "red")));
    store.write();
    let (events, seen) = std::sync::mpsc::channel();
    let open = made_chat::Open {
        program: "/nowhere/claude".into(),
        arguments: Vec::new(),
        folder: store.home.path().to_path_buf(),
        environment: vec![(
            "CLAUDE_CONFIG_DIR".into(),
            store.home.path().join("claude").into(),
        )],
        conversation: Some(RESUMED.into()),
        branch: None,
        options: Vec::new(),
    };
    let connection = made_chat::claude::watch(open, events, std::sync::Arc::new(|_| {})).unwrap();
    let mut conversation = made_chat::Conversation::new();
    let mut until = |length: usize, states: &[StepState]| loop {
        let items = conversation.items(None);
        let lists = items.iter().filter_map(|item| match &item.kind {
            ItemKind::Plan(plan) => Some(plan.steps.iter().map(|step| step.state).collect()),
            _ => None,
        });
        let lists: Vec<Vec<_>> = lists.collect();
        assert!(lists.len() < 2, "{lists:?}");
        if items.len() == length && lists == [states] {
            break;
        }
        let event = seen.recv_timeout(std::time::Duration::from_secs(10));
        conversation.apply(event.expect("it is reported"));
    };
    until(2, &[StepState::Open]);
    let done = json!({ "success": true, "taskId": "1" });
    let mut texts = 0;
    let mut write_texts = |store: &mut Store, count: usize| {
        for _ in 0..count {
            texts += 1;
            store.text(&format!("t{texts}"), "More");
        }
        store.write();
        texts
    };
    for (id, status, state) in [
        ("c2", "in_progress", StepState::Running),
        ("c3", "completed", StepState::Done),
    ] {
        let input = json!({ "taskId": "1", "status": status });
        store.add(id, call(id, "TaskUpdate", input));
        store.add(&format!("r-{id}"), result(id, "ok", done.clone()));
        until(2 + write_texts(&mut store, 90), &[state]);
    }
    // The newest page begins later and later, and its first list is still
    // that of the answer before.
    store.user("u2", "Go on");
    for _ in 0..3 {
        until(3 + write_texts(&mut store, 12), &[StepState::Done]);
    }
    connection.close(std::time::Duration::from_secs(2));
}
