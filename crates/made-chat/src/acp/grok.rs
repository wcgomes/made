//! Grok Build: its published program with `agent stdio`.
//!
//! Beyond the protocol it asks questions and submits plans with requests of
//! its own, tells about subagents and background commands, may go on by itself
//! when one of those ends, and takes the permission mode as an argument or a
//! notification. It does not say which permission mode the user configured.

mod mode;
mod usage;

pub use mode::permission_in_use;

use std::path::Path;
use std::process::Command;
use std::sync::mpsc::Sender;
use std::time::{Duration, SystemTime};

use serde_json::{json, Map, Value};

use super::requests::Form;
use super::session::words;
use super::{
    calls, content_text, flag, is_settled, list, string, text_block, Agent, Change, Extra, Output,
    Query, Role, Started,
};
use crate::{
    Answer, Branching, ChatError, Choice, CommandKind, Connection, Effect, EscapeTwice, Event,
    FileRule, Function, ImageLimits, Incomplete, Lasts, NoticeKind, Open, OptionKind, OptionValue,
    OwnCommand, OwnFunctions, PlanApproval, Question, QuestionOption, Questions, Reply,
    RequestKind, Server, ServerId, ServerState, TakingBack, TaskKind, TaskState, Text, ToolUse,
    Waker, Written,
};

/// The oldest version whose messages the connection was made for.
pub const NEEDED: &str = "1.0.116";

/// The program makes larger images smaller itself.
const IMAGES: ImageLimits = ImageLimits {
    bytes: 5_000_000,
    per_prompt: 5,
    media_types: &["image/png", "image/jpeg", "image/webp"],
};

/// Permission modes: the program's name, the shown one, the name in the
/// message that changes it, and whether commands run without asking. One
/// without a message can only be chosen at the start.
const PERMISSIONS: [(&str, &str, Option<&str>, bool); 5] = [
    ("default", "Ask", Some("ask"), false),
    ("auto", "Auto", Some("auto"), true),
    (
        "bypassPermissions",
        "Always approve",
        Some("always-approve"),
        true,
    ),
    ("acceptEdits", "Accept edits", None, false),
    ("dontAsk", "Do not ask", None, false),
];

const OWN: [OwnCommand; 3] = [
    OwnCommand {
        function: Function::TakeBack,
        name: "rewind",
        aliases: &["undo"],
        takes_name: false,
    },
    // What may follow it, a separate working copy or a first task, is only in
    // its own interface.
    OwnCommand {
        function: Function::Branch,
        name: "fork",
        aliases: &[],
        takes_name: false,
    },
    OwnCommand {
        function: Function::Servers,
        name: "mcps",
        aliases: &["connectors"],
        takes_name: false,
    },
];

const ESCAPE_TWICE: Duration = Duration::from_millis(800);

const APPROVE: &str = "approve";
const REVISE: &str = "revise";
const LEAVE: &str = "leave";

/// Opens a conversation with Grok Build. See [`Connection`].
///
/// # Errors
///
/// Fails with [`crate::Reason::NotStarted`] when the program cannot be
/// started.
pub fn open(
    mut open: Open,
    events: Sender<Event>,
    waker: Waker,
) -> Result<Box<dyn Connection>, ChatError> {
    for (kind, value) in &mut open.options {
        // One list in the terminal, two settings here.
        if *kind == OptionKind::Permission && value.as_str() == "plan" {
            *kind = OptionKind::Mode;
        }
    }
    let permission = open
        .options
        .iter()
        .filter(|(kind, _)| *kind == OptionKind::Permission)
        .find_map(|(_, value)| PERMISSIONS.iter().find(|(id, ..)| *id == value.as_str()))
        .map(|(id, ..)| *id);
    let mut command = Command::new(&open.program);
    if let Some(mode) = permission {
        command.args(["--permission-mode", mode]);
    }
    command
        // Without it the work happens in a process that other windows share
        // and that outlives this one.
        .args(["agent", "--no-leader"])
        .args(&open.arguments)
        .arg("stdio");
    super::open(Box::new(Grok { permission }), command, open, events, waker)
}

struct Grok {
    /// The permission mode of the start.
    permission: Option<&'static str>,
}

/// Something about a tool call or message that the protocol has no place for.
fn about<'a>(value: &'a Value, key: &str) -> &'a Value {
    let meta = value.get("_meta").unwrap_or(&Value::Null);
    meta.get(key).unwrap_or(&Value::Null)
}

/// The names under which its tools take a file or folder.
const PATHS: [&str; 4] = ["file_path", "target_file", "path", "target_directory"];

fn name(call: &Value) -> &str {
    string(about(call, "x.ai/tool"), "name")
        .or_else(|| string(call, "title"))
        .unwrap_or("Unknown tool")
}

impl Agent for Grok {
    fn usage_no_update(&self) -> (&'static str, &'static str) {
        ("GROK_DISABLE_AUTOUPDATER", "1")
    }

    fn usage_args(&self) -> &'static [&'static str] {
        &["--no-leader", "usage", "--json"]
    }

    fn usage_model(&self, model: &str) -> bool {
        model.starts_with("grok-")
    }

    fn usage_method(&self) -> Option<&'static str> {
        Some("_x.ai/billing")
    }

    fn usage_scope_check(&self) -> Option<super::beside::UsageScopeCheck> {
        Some(usage::stock_route)
    }

    fn session_usage(&self, value: &Value) -> Option<crate::ProviderUsage> {
        usage::read_billing(value)
    }

    fn provider_usage(&self, value: &Value, model: Option<&str>) -> Option<crate::ProviderUsage> {
        usage::read(value, model)
    }

    fn needed(&self) -> &'static str {
        NEEDED
    }

    fn version<'a>(&self, hello: &'a Value) -> Option<&'a str> {
        about(hello, "agentVersion").as_str()
    }

    fn images(&self) -> ImageLimits {
        IMAGES
    }

    fn is_missing(&self, error: &Value) -> bool {
        error
            .get("data")
            .is_some_and(|data| string(data, "code") == Some("FS_NOT_FOUND"))
    }

    /// Only the first text decides whether a message is a command.
    fn plain(&self, text: &str) -> Vec<Value> {
        vec![text_block(""), text_block(text)]
    }

    fn role(&self, call: &Value) -> Role {
        let input = call.get("rawInput").unwrap_or(&Value::Null);
        let given = |key: &str| string(input, key);
        let path = || PATHS.iter().find_map(|key| given(key));
        let description = given("description").map(Text::from);
        let tool = |what, told| Role::Tool {
            what,
            description: None,
            told,
        };
        let name = name(call);
        match name {
            "run_terminal_command" => Role::Tool {
                what: ToolUse::Command {
                    command: given("command").unwrap_or_default().into(),
                    directory: None,
                },
                description,
                told: &["variant", "command", "description"],
            },
            "search_replace" => {
                let told = &["variant", "file_path", "old_string", "new_string"];
                tool(
                    ToolUse::Edit(path().map(Into::into).into_iter().collect()),
                    told,
                )
            }
            "read_file" => match path() {
                Some(path) => tool(
                    ToolUse::Read(path.into()),
                    &["variant", "target_file", "path"],
                ),
                None => calls::role(call, name),
            },
            "list_dir" => match path() {
                Some(path) => tool(ToolUse::List(path.into()), &["variant"]),
                None => calls::role(call, name),
            },
            "grep" => tool(
                ToolUse::Search {
                    pattern: given("pattern").unwrap_or_default().into(),
                    place: given("path").map(Into::into),
                },
                &["variant"],
            ),
            "web_search" => tool(
                ToolUse::WebSearch(given("query").unwrap_or_default().into()),
                &["variant"],
            ),
            "web_fetch" => tool(
                ToolUse::Fetch(given("url").unwrap_or_default().into()),
                &["variant", "url"],
            ),
            "spawn_subagent" => tool(
                ToolUse::Delegate(given("description").unwrap_or_default().into()),
                &["variant"],
            ),
            "ask_user_question" => Role::Question(questions(input)),
            "exit_plan_mode" => {
                let ready = call
                    .get("rawOutput")
                    .and_then(|output| output.get("PlanReady"));
                Role::Plan(ready.and_then(|ready| Some(string(ready, "plan_content")?.into())))
            }
            // The plan it changes comes as a plan.
            "todo_write" => Role::Hidden(ToolUse::Other(name.into())),
            _ => match calls::role(call, name) {
                Role::Tool {
                    what, description, ..
                } => Role::Tool {
                    what,
                    description,
                    told: &["variant"],
                },
                role => role,
            },
        }
    }

    fn lacks_file(&self, call: &Value) -> bool {
        let input = call.get("rawInput").unwrap_or(&Value::Null);
        let has = |key: &&str| string(input, key).is_some();
        let has_path = PATHS
            .iter()
            .any(|key| string(input, key).is_some_and(|path| !path.is_empty()));
        match name(call) {
            "search_replace" => !has_path || !["old_string", "new_string"].iter().all(has),
            "read_file" | "list_dir" => !has_path,
            _ => false,
        }
    }

    fn output(&self, call: &Value) -> Output {
        let raw = call.get("rawOutput").unwrap_or(&Value::Null);
        let own = |key: &str| string(raw, key).map(str::to_owned);
        match string(raw, "type").unwrap_or_default() {
            // The complete output so far, again and again.
            "Bash" => Output {
                text: content_text(call),
                exit_code: raw
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .filter(|_| is_settled(call))
                    .and_then(|code| i32::try_from(code).ok()),
                task: None,
            },
            "BackgroundTaskStarted" => Output {
                task: own("task_id"),
                ..Output::default()
            },
            "SubagentCompleted" => Output {
                text: own("output"),
                task: own("subagent_id"),
                ..Output::default()
            },
            "TaskOutput" => Output {
                text: raw
                    .get("Result")
                    .and_then(|result| string(result, "output"))
                    .map(str::to_owned),
                ..Output::default()
            },
            _ => Output {
                task: own("subagent_id"),
                ..Output::from_content(call)
            },
        }
    }

    fn replies(&self, call: &Value, questions: &[Question]) -> Option<Vec<Reply>> {
        let told = content_text(call).unwrap_or_default();
        if told.starts_with("User declined") {
            return None;
        }
        let replies = questions.iter().filter_map(|question| {
            let begin = format!("\"{}\"=\"", question.text.as_str());
            let (_, rest) = told.split_once(&begin)?;
            let (labels, rest) = rest.split_once('"')?;
            let labels: Vec<_> = labels.split(", ").collect();
            let selected = question
                .options
                .iter()
                .filter(|option| labels.contains(&option.label.as_str()))
                .map(|option| option.id.clone())
                .collect();
            let written = rest.strip_prefix(" user notes: ").map(|notes| {
                let end = [", \"", ". You can now continue"]
                    .iter()
                    .filter_map(|end| notes.find(end))
                    .min();
                notes[..end.unwrap_or(notes.len())].into()
            });
            Some(Reply {
                question: question.id.clone(),
                selected,
                written,
            })
        });
        Some(replies.collect())
    }

    fn is_refused(&self, call: &Value) -> bool {
        content_text(call)
            .is_some_and(|text| text.starts_with("Tool `") && text.contains("was not executed:"))
    }

    fn lasts(&self, choice: &str) -> Lasts {
        if choice == "allow-edits-session" {
            Lasts::Conversation
        } else {
            Lasts::Always
        }
    }

    fn takes_reason(&self) -> bool {
        true
    }

    fn asks<'a>(&self, params: &'a Value) -> Option<&'a str> {
        about(params.get("toolCall")?, "x.ai/requestingSessionId").as_str()
    }

    fn request(&self, method: &str, params: &Value) -> Option<(Form, RequestKind)> {
        match method {
            "_x.ai/ask_user_question" => ask(params),
            "_x.ai/exit_plan_mode" => Some(plan(params)),
            _ => None,
        }
    }

    fn extra(&self, method: &str, params: &Value) -> Extra {
        if method == "_x.ai/mcp_initialized" {
            return Extra::Servers(None);
        }
        if method == "_x.ai/mcp/server_status" {
            let why = string(params, "detail").or(string(params, "reason"));
            let name = string(params, "name");
            return Extra::Servers(name.map(|name| (name.into(), why.map(Text::from))));
        }
        if !matches!(
            method,
            "_x.ai/session_notification"
                | "_x.ai/session/update"
                | "_x.ai/task_backgrounded"
                | "_x.ai/task_completed"
        ) {
            return Extra::Nothing;
        }
        let update = params.get("update").unwrap_or(&Value::Null);
        let own = |key: &str| string(update, key).unwrap_or_default().to_owned();
        match string(update, "sessionUpdate").unwrap_or_default() {
            "task_backgrounded" => Extra::Started(Started {
                id: own("task_id"),
                call: string(update, "tool_call_id").map(str::to_owned),
                kind: TaskKind::Command(own("command").into()),
                description: own("description"),
                name: None,
                model: None,
                session: None,
                file: string(update, "output_file")
                    .filter(|path| !path.is_empty())
                    .map(Into::into),
            }),
            "task_completed" => {
                let task = update.get("task_snapshot").unwrap_or(&Value::Null);
                Extra::Ended {
                    task: string(task, "task_id").unwrap_or_default().to_owned(),
                    state: match task.get("exit_code").and_then(Value::as_i64) {
                        _ if flag(task, "explicitly_killed") => TaskState::Stopped,
                        Some(0) => TaskState::Done,
                        _ => TaskState::Failed,
                    },
                    output: string(task, "output").map(str::to_owned),
                    result: None,
                }
            }
            "subagent_spawned" => Extra::Started(Started {
                id: own("subagent_id"),
                call: None,
                kind: TaskKind::Subagent,
                description: own("description"),
                name: string(update, "subagent_type").map(Text::from),
                model: string(update, "model").map(Text::from),
                session: string(update, "child_session_id").map(str::to_owned),
                file: None,
            }),
            "subagent_finished" => Extra::Ended {
                task: own("subagent_id"),
                state: match string(update, "status") {
                    Some("completed") => TaskState::Done,
                    Some("cancelled") => TaskState::Stopped,
                    _ => TaskState::Failed,
                },
                output: None,
                result: string(update, "output")
                    .filter(|text| !text.is_empty())
                    .or_else(|| string(update, "error"))
                    .map(Text::from),
            },
            "interaction_resolved" => Extra::Resolved(own("tool_call_id")),
            "turn_completed" => Extra::TurnEnded {
                turn: own("prompt_id"),
                stopped: string(update, "stop_reason") == Some("cancelled"),
                error: update
                    .get("error")
                    .filter(|error| !error.is_null())
                    .map(|error| error.as_str().map_or_else(|| words(error), str::to_owned))
                    .map(Text::from),
            },
            "auto_compact_completed" => Extra::Notice(
                NoticeKind::Compaction,
                "Grok Build shortened the conversation it works from.".into(),
            ),
            kind if ["content", "message"]
                .iter()
                .any(|key| string(update, key).is_some()) =>
            {
                Extra::Unknown(kind.to_owned())
            }
            _ => Extra::Nothing,
        }
    }

    fn is_synthetic(&self, update: &Value) -> bool {
        about(update, "syntheticPrompt").as_bool() == Some(true)
    }

    fn message_number(&self, update: &Value) -> Option<u64> {
        about(update, "promptIndex").as_u64()
    }

    fn turn<'a>(&self, params: &'a Value) -> Option<&'a str> {
        about(params, "promptId").as_str()
    }

    fn own(&self, _hello: &Value) -> OwnFunctions {
        OwnFunctions {
            commands: &OWN,
            escape_twice: Some(EscapeTwice {
                within: Some(ESCAPE_TWICE),
            }),
            take_back: Some(TakingBack {
                chosen: true,
                files: FileRule::Stay,
                restorable: false,
                returns_unsent: false,
                ends_commands: false,
            }),
            branch: Some(Branching {
                before_message: false,
            }),
            only_there: vec!["tree".into()],
        }
    }

    fn points(&self, session: &str) -> Option<(&'static str, Value)> {
        Some(("_x.ai/rewind/points", json!({ "sessionId": session })))
    }

    /// Without `force` the program only says what it would do, and its own
    /// default also puts files back, which its interface never does.
    fn rewind(&self, session: &str, number: u64) -> Option<(&'static str, Value)> {
        let params = json!({
            "sessionId": session,
            "targetPromptIndex": number,
            "force": true,
            "mode": "conversation_only",
        });
        Some(("_x.ai/rewind/execute", params))
    }

    fn fork(&self, session: &str, folder: &Path) -> (&'static str, Value) {
        let params = json!({
            "sourceSessionId": session,
            "sourceCwd": folder,
            "newCwd": folder,
            "sessionKind": "fork",
        });
        ("_x.ai/session/fork", params)
    }

    fn forked<'a>(&self, answer: &'a Value) -> Option<&'a str> {
        string(answer, "newSessionId")
    }

    fn used(&self, params: &Value) -> Option<u64> {
        about(params, "totalTokens").as_u64()
    }

    fn servers(&self, session: &str) -> Query {
        Query::Ask("_x.ai/mcp/list", json!({ "sessionId": session }))
    }

    fn switch(&self, session: &str, server: &ServerId, on: bool) -> Option<Query> {
        let params = json!({
            "session_id": session, "server_name": server.as_str(), "enabled": on,
        });
        Some(Query::Ask("_x.ai/mcp/toggle", params))
    }

    fn listed(&mut self, answer: &Value) -> Option<Vec<Server>> {
        // Its own requests have their result in the protocol's.
        let list = answer.get("result").unwrap_or(answer).get("servers")?;
        Some(list.as_array()?.iter().filter_map(server).collect())
    }

    fn moment(&self, params: &Value) -> Option<SystemTime> {
        let since = Duration::from_millis(about(params, "agentTimestampMs").as_u64()?);
        SystemTime::UNIX_EPOCH.checked_add(since)
    }

    fn sizes(&self, opened: &Value) -> Vec<(String, u64)> {
        let models = opened.get("models").unwrap_or(&Value::Null);
        list(models, "availableModels")
            .iter()
            .filter_map(|model| {
                let size = about(model, "totalContextTokens").as_u64()?;
                Some((string(model, "modelId")?.to_owned(), size))
            })
            .collect()
    }

    fn title<'a>(&self, loaded: &'a Value) -> Option<&'a str> {
        string(about(loaded, "x.ai/sessionDetail"), "title")
    }

    fn settings(&self) -> Vec<(OptionKind, Option<String>, Vec<OptionValue>)> {
        let permissions = PERMISSIONS
            .iter()
            .filter(|(id, _, message, _)| message.is_some() || self.permission == Some(id))
            .map(|(id, name, _, skips_approvals)| OptionValue {
                skips_approvals: *skips_approvals,
                ..OptionValue::new(*id, *name)
            })
            .collect();
        let modes = vec![
            OptionValue::new("default", "Build"),
            OptionValue::new("plan", "Plan"),
        ];
        vec![
            (OptionKind::Mode, Some("default".to_owned()), modes),
            (
                OptionKind::Permission,
                self.permission.map(str::to_owned),
                permissions,
            ),
        ]
    }

    fn set(&self, option: OptionKind, value: &str) -> Option<Change> {
        match option {
            OptionKind::Mode => Some(Change::Ask("session/set_mode", json!({ "modeId": value }))),
            OptionKind::Permission => {
                let (.., mode, _) = PERMISSIONS.iter().find(|(id, ..)| *id == value)?;
                let mode = (*mode)?;
                Some(Change::Tell(
                    "_x.ai/yolo_mode_changed",
                    json!({
                        "yolo_mode": mode == "always-approve",
                        "auto_mode": mode == "auto",
                        "permission_mode": mode,
                    }),
                ))
            }
            OptionKind::Model | OptionKind::Effort => None,
        }
    }

    fn command(&self, command: &Value) -> Option<CommandKind> {
        // These turn approvals off, and the chat has a function for the others.
        if matches!(
            string(command, "name")?,
            "always-approve" | "auto" | "auto-review" | "yolo" | "mcps" | "connectors"
        ) {
            return None;
        }
        Some(if about(command, "path").is_string() {
            CommandKind::Skill
        } else {
            CommandKind::Command
        })
    }

    /// The input says it, or, before the program completed that, a note that
    /// the program itself adds.
    fn is_background(&self, call: &Value) -> bool {
        let told = |place: &str, key: &str| call.get(place)?.get(key)?.as_bool();
        told("rawInput", "run_in_background")
            .or_else(|| told("rawInput", "background"))
            .or_else(|| told("_meta", "subagentBackground"))
            .unwrap_or(false)
    }

    fn stop_task(
        &self,
        session: &str,
        kind: &TaskKind,
        task: &str,
    ) -> Option<(&'static str, Value)> {
        Some(match kind {
            TaskKind::Subagent => (
                "_x.ai/subagent/cancel",
                json!({ "sessionId": session, "subagentId": task }),
            ),
            TaskKind::Command(_) => (
                "_x.ai/task/kill",
                json!({ "sessionId": session, "taskId": task }),
            ),
        })
    }
}

/// A server, without what starts it, which is there too.
fn server(told: &Value) -> Option<Server> {
    let name = string(told, "name").filter(|name| !name.is_empty())?;
    let session = told.get("session").unwrap_or(&Value::Null);
    let is_off = session.get("enabled").and_then(Value::as_bool) == Some(false);
    let state = match string(session, "status") {
        _ if is_off => ServerState::Off,
        Some("ready") => ServerState::Connected,
        Some("initializing") => ServerState::Connecting,
        Some("needsauth" | "setuprequired") => ServerState::NeedsSignIn,
        Some("unavailable") => ServerState::Failed,
        _ => ServerState::On,
    };
    let mut server = Server::new(name, state);
    let tools = session.get("tools").and_then(Value::as_array);
    server.tools = tools
        .map(Vec::len)
        .filter(|_| state == ServerState::Connected);
    Some(server)
}

/// The questions of a call or request. Their positions name them.
fn questions(input: &Value) -> Vec<Question> {
    let option = |(index, option): (usize, &Value)| {
        let label = string(option, "label").unwrap_or_default();
        let mut shown = QuestionOption::new(index.to_string(), label);
        let parts: Vec<_> = ["description", "preview"]
            .iter()
            .filter_map(|key| string(option, key))
            .filter(|text| !text.is_empty())
            .collect();
        shown.description = (!parts.is_empty()).then(|| parts.join("\n").into());
        shown
    };
    list(input, "questions")
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let options = list(question, "options").iter().enumerate();
            let text = string(question, "question").unwrap_or_default();
            let mut shown = Question::new(index.to_string(), text, options.map(option).collect());
            shown.multiple = flag(question, "multiSelect");
            shown.written = Written::Text;
            shown.required = false;
            shown
        })
        .collect()
}

fn ask(params: &Value) -> Option<(Form, RequestKind)> {
    let questions = questions(params);
    if questions.is_empty() {
        return None;
    }
    let asked = questions.clone();
    let cancelled = json!({ "outcome": "cancelled" });
    let form = Form::new(cancelled.clone(), move |answer| match answer {
        Answer::Skip => Some(cancelled.clone()),
        Answer::Replies(replies) => {
            let mut answers = Map::new();
            let mut notes = Map::new();
            for reply in replies {
                let question = asked.iter().find(|asked| asked.id == reply.question)?;
                let text = question.text.as_str().to_owned();
                let mut labels: Vec<_> = question
                    .options
                    .iter()
                    .filter(|option| reply.selected.contains(&option.id))
                    .map(|option| option.label.as_str())
                    .collect();
                let written = reply.written.as_ref();
                if let Some(written) = written.filter(|written| !written.trim().is_empty()) {
                    notes.insert(text.clone(), json!({ "notes": written.as_str() }));
                    if labels.is_empty() {
                        labels.push("Other");
                    }
                }
                if !labels.is_empty() {
                    answers.insert(text, json!(labels));
                }
            }
            Some(json!({ "outcome": "accepted", "answers": answers, "annotations": notes }))
        }
        Answer::Choice { .. } => None,
    });
    let kind = RequestKind::Questions(Questions {
        text: None,
        questions,
        can_skip: true,
    });
    Some((form, kind))
}

fn plan(params: &Value) -> (Form, RequestKind) {
    let text = string(params, "planContent").unwrap_or_default();
    let mut revise = Choice::new(REVISE, Effect::Refuse, Lasts::Once);
    revise.takes_reason = true;
    let mut leave = Choice::new(LEAVE, Effect::RefuseAndStop, Lasts::Once);
    leave.label = Some("Drop the plan and leave plan mode".into());
    let kind = RequestKind::Plan(PlanApproval {
        text: text.into(),
        incomplete: text.trim().is_empty().then_some(Incomplete::Missing),
        choices: vec![
            Choice::new(APPROVE, Effect::Allow, Lasts::Once),
            revise,
            leave,
        ],
    });
    let form = Form::new(json!({ "outcome": "cancelled" }), |answer| {
        let Answer::Choice { choice, reason } = answer else {
            return None;
        };
        match choice.as_str() {
            APPROVE => Some(json!({ "outcome": "approved" })),
            REVISE => {
                let mut reply = json!({ "outcome": "cancelled" });
                if let Some(reason) = reason.as_ref().filter(|text| !text.trim().is_empty()) {
                    reply["feedback"] = reason.as_str().into();
                }
                Some(reply)
            }
            LEAVE => Some(json!({ "outcome": "abandoned" })),
            _ => None,
        }
    });
    (form, kind)
}
