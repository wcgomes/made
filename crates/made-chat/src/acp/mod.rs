//! Agents that speak the Agent Client Protocol, version 1, as a child process
//! with one JSON message per line.
//!
//! - `session`: the engine, which follows the conversation while it runs
//! - `calls`: tool calls as items, from everything said about each
//! - `requests`: permissions, forms, questions and plans, with the answers
//! - `options`: model, effort, modes, commands and skills
//! - `beside`: commands of the program outside of the conversation
//! - `watch`: when to ask for the MCP servers, for all connections
//! - [`grok`] and [`antigravity`]: what each agent adds or does differently
//!
//! The common parts know the protocol only and name no agent. What differs is
//! behind [`Agent`], which also puts the messages that an agent has beyond the
//! protocol into the words of [`Extra`].
//!
//! Made declares neither files nor terminals of its own, so an agent works
//! with its own tools, settings and sign-in, none of which Made reads or
//! changes.

pub mod antigravity;
mod beside;
mod calls;
pub mod grok;
mod options;
mod requests;
mod session;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{channel, Sender};
use std::time::SystemTime;

use serde_json::{json, Value};

use crate::{
    ChatError, CommandKind, Connection, Event, ImageLimits, Lasts, NoticeKind, Open, OptionKind,
    OptionValue, Outlet, OwnFunctions, PlanStep, ProviderUsage, Question, Reply, RequestKind,
    Server, ServerId, TaskKind, TaskState, Text, ToolUse, Waker,
};

/// What one agent adds to the protocol or does differently.
trait Agent: Send {
    /// The oldest version whose messages the connection was made for.
    fn needed(&self) -> &'static str;

    /// The version in the answer to `initialize`.
    fn version<'a>(&self, hello: &'a Value) -> Option<&'a str>;

    fn images(&self) -> ImageLimits;

    /// The read-only usage command must never install an update.
    fn usage_no_update(&self) -> (&'static str, &'static str);

    fn usage_args(&self) -> &'static [&'static str] {
        &["usage", "--json"]
    }

    /// The oldest version whose usage command does not disturb the agent.
    fn usage_needed(&self) -> &'static str {
        self.needed()
    }

    /// Whether a reading from the supported usage source may apply to this model.
    fn usage_model(&self, model: &str) -> bool;

    /// A usage extension on the same connection as the conversation, when supported.
    fn usage_method(&self) -> Option<&'static str> {
        None
    }

    fn usage_scope_check(&self) -> Option<beside::UsageScopeCheck> {
        None
    }

    fn session_usage(&self, _value: &Value) -> Option<ProviderUsage> {
        None
    }

    /// What the agent's own CLI reports for the effective billing scope.
    fn provider_usage(&self, value: &Value, model: Option<&str>) -> Option<ProviderUsage>;

    /// Whether loading failed because there is no such conversation.
    fn is_missing(&self, error: &Value) -> bool;

    /// The blocks for a message that begins with `/` and is no command.
    fn plain(&self, text: &str) -> Vec<Value>;

    /// A message of the user in the history, as the user wrote it.
    fn written<'a>(&self, text: &'a str) -> &'a str {
        text
    }

    /// What a tool call does, from all that is known about it.
    fn role(&self, call: &Value) -> Role;

    /// Whether the input of a tool that works with files lacks the file or
    /// what changes in it. An empty text that is there is content.
    fn lacks_file(&self, call: &Value) -> bool;

    /// What a call put out, where the protocol's own fields do not say it.
    fn output(&self, call: &Value) -> Output {
        Output::from_content(call)
    }

    /// The replies in the call of a question that has ended. `None` when the
    /// user did not want to answer.
    fn replies(&self, _call: &Value, _questions: &[Question]) -> Option<Vec<Reply>> {
        Some(Vec::new())
    }

    /// Whether a failed call is one that the user or a rule refused.
    fn is_refused(&self, _call: &Value) -> bool {
        false
    }

    /// The property of a form that takes an answer in own words to another.
    fn written_for<'a>(&self, _property: &'a str) -> Option<&'a str> {
        None
    }

    fn lasts(&self, _choice: &str) -> Lasts {
        Lasts::Always
    }

    /// Whether refusing takes a reason, sent as `_meta.followup_message`.
    fn takes_reason(&self) -> bool {
        false
    }

    /// The session that asks, when it is not the one of the message.
    fn asks<'a>(&self, _params: &'a Value) -> Option<&'a str> {
        None
    }

    /// A request beyond the protocol. `None` for one that is not known.
    fn request(&self, _method: &str, _params: &Value) -> Option<(requests::Form, RequestKind)> {
        None
    }

    /// A message beyond the protocol.
    fn extra(&self, _method: &str, _params: &Value) -> Extra {
        Extra::Nothing
    }

    /// A message of the user in the history that the agent wrote itself.
    fn is_synthetic(&self, _update: &Value) -> bool {
        false
    }

    /// The number of the user's message in the history.
    fn message_number(&self, _update: &Value) -> Option<u64> {
        None
    }

    /// The answer that a message belongs to.
    fn turn<'a>(&self, _params: &'a Value) -> Option<&'a str> {
        None
    }

    /// The title in the answer to `session/load`.
    fn title<'a>(&self, _loaded: &'a Value) -> Option<&'a str> {
        None
    }

    fn skips_approvals(&self, _mode: &str) -> bool {
        false
    }

    /// Settings that the agent does not report: the kind, the value in use
    /// at the beginning and the values.
    fn settings(&self) -> Vec<(OptionKind, Option<String>, Vec<OptionValue>)> {
        Vec::new()
    }

    /// How a setting of [`Agent::settings`] is changed.
    fn set(&self, _option: OptionKind, _value: &str) -> Option<Change> {
        None
    }

    /// `None` for a command that does not belong into the chat.
    fn command(&self, command: &Value) -> Option<CommandKind>;

    /// Whether a call says that the agent goes on while its subagent works.
    fn is_background(&self, _call: &Value) -> bool {
        false
    }

    /// The request that ends a task; `None` where there is none.
    fn stop_task(
        &self,
        _session: &str,
        _kind: &TaskKind,
        _task: &str,
    ) -> Option<(&'static str, Value)> {
        None
    }

    /// What it offers beside the conversation, from the answer to
    /// `initialize`.
    fn own(&self, hello: &Value) -> OwnFunctions;

    /// The request for the messages that can be taken back.
    fn points(&self, _session: &str) -> Option<(&'static str, Value)> {
        None
    }

    /// The request that takes back the message with this number and all later
    /// ones, and leaves files as they are.
    fn rewind(&self, _session: &str, _number: u64) -> Option<(&'static str, Value)> {
        None
    }

    /// The request that copies the conversation.
    fn fork(&self, session: &str, folder: &Path) -> (&'static str, Value);

    /// The new conversation in the answer to [`Agent::fork`].
    fn forked<'a>(&self, answer: &'a Value) -> Option<&'a str> {
        string(answer, "sessionId")
    }

    /// Whether the agent also opens the copy in this process and can close it.
    fn closes_branch(&self, _hello: &Value) -> bool {
        false
    }

    /// The tokens in use that come with an update, where the protocol's own
    /// message does not say it.
    fn used(&self, _params: &Value) -> Option<u64> {
        None
    }

    /// How it is asked for the MCP servers.
    fn servers(&self, session: &str) -> Query;

    /// How it is told to turn one on or off.
    fn switch(&self, session: &str, server: &ServerId, on: bool) -> Option<Query>;

    /// The servers in the answer to [`Agent::servers`]. `None` when it is no
    /// list.
    fn listed(&mut self, answer: &Value) -> Option<Vec<Server>>;

    /// The list is what the user's settings say, not how the conversation is.
    fn lists_settings(&self) -> bool {
        false
    }

    /// When an update of the history was made.
    fn moment(&self, _params: &Value) -> Option<SystemTime> {
        None
    }

    /// The size of the context of each model, from the answer that opened the
    /// session.
    fn sizes(&self, _opened: &Value) -> Vec<(String, u64)> {
        Vec::new()
    }
}

/// What a tool call is in the conversation.
enum Role {
    Tool {
        what: ToolUse,
        description: Option<Text>,
        /// The parts of the input that `what` and the changes say.
        told: &'static [&'static str],
    },
    Question(Vec<Question>),
    /// A plan submitted for approval, once its text is known.
    Plan(Option<Text>),
    /// The whole list of tasks as it is after the call.
    Steps(Vec<PlanStep>),
    /// Something else shows it, unless it fails.
    Hidden(ToolUse),
}

/// What a call put out so far.
#[derive(Default)]
struct Output {
    text: Option<String>,
    exit_code: Option<i32>,
    /// It goes on as this task.
    task: Option<String>,
}

impl Output {
    fn from_content(call: &Value) -> Self {
        Self {
            text: is_settled(call).then(|| content_text(call)).flatten(),
            ..Self::default()
        }
    }
}

/// What a message beyond the protocol says.
enum Extra {
    Nothing,
    /// Something new, by its name.
    Unknown(String),
    Started(Started),
    Ended {
        task: String,
        state: TaskState,
        output: Option<String>,
        result: Option<Text>,
    },
    /// The request about this call has ended.
    Resolved(String),
    /// An answer has ended, one that Made asked for or another.
    TurnEnded {
        turn: String,
        stopped: bool,
        error: Option<Text>,
    },
    Notice(NoticeKind, Text),
    /// Something about the MCP servers is new; which one, and what it says
    /// about it.
    Servers(Option<(ServerId, Option<Text>)>),
}

/// A task that began.
struct Started {
    id: String,
    /// The call that started it, where the agent says so.
    call: Option<String>,
    kind: TaskKind,
    description: String,
    /// The definition of a subagent, and the identifier of its model.
    name: Option<Text>,
    model: Option<Text>,
    /// The session of a subagent.
    session: Option<String>,
    /// Where the output of a command goes.
    file: Option<PathBuf>,
}

/// How a setting beyond the protocol is changed.
enum Change {
    /// The agent answers.
    Ask(&'static str, Value),
    /// The agent only takes note.
    Tell(&'static str, Value),
}

/// How an agent is asked for something that the protocol has no words for.
#[derive(Clone)]
enum Query {
    /// In the conversation.
    Ask(&'static str, Value),
    /// With these arguments for its program, beside the conversation.
    Run(Vec<String>),
}

/// Starts `command` and opens the conversation with it.
fn open(
    agent: Box<dyn Agent>,
    mut command: Command,
    open: Open,
    events: Sender<Event>,
    waker: Waker,
) -> Result<Box<dyn Connection>, ChatError> {
    command
        .current_dir(&open.folder)
        .envs(open.environment.iter().map(|(name, value)| (name, value)));
    // Launch arguments can override the account or backend. The side command
    // shares the program, folder and environment, without forwarding flags
    // that only make sense for an interactive agent launch.
    let usage_enabled = open.arguments.is_empty();
    let start = session::Start {
        folder: open.folder,
        conversation: open.conversation.map(|id| id.as_str().to_owned()),
        options: open.options,
        usage_enabled,
    };
    let outlet = Outlet::new(events, waker);
    let (inputs, inbox) = channel();
    let beside = beside::Beside::new(&command, inputs.clone());
    let (process, connection) = crate::process::launch(&mut command, inputs)?;
    crate::process::start("made-chat", move || {
        session::run(agent, start, outlet, process, beside, inbox);
    })?;
    Ok(connection)
}

/// Whether `version` is at least `needed`.
fn is_supported(version: &str, needed: &str) -> bool {
    let numbers = |version: &str| -> Option<[u64; 3]> {
        let plain = version.split(['-', '+', ' ']).next()?;
        let mut parts = plain.split('.').map(|part| part.parse().ok());
        Some([parts.next()??, parts.next()??, parts.next()??])
    };
    numbers(version) >= numbers(needed)
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// When a reported quota renews, in Unix seconds. Some CLI versions use the
/// epoch as a placeholder for a window with no known reset.
fn quota_reset(value: &Value, key: &str) -> Option<u64> {
    let time = crate::text::moment(string(value, key)?)?;
    let seconds = time.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs();
    (seconds > 0).then_some(seconds)
}

fn text_block(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

/// Whether the agent said that a call ended.
fn is_settled(call: &Value) -> bool {
    matches!(string(call, "status"), Some("completed" | "failed"))
}

/// The texts in the content of a call.
fn content_text(call: &Value) -> Option<String> {
    let texts: Vec<_> = list(call, "content")
        .iter()
        .filter_map(|part| string(part.get("content")?, "text"))
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n"))
}

/// An input as readable text.
fn pretty(input: &Value) -> Text {
    match input {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        input => serde_json::to_string_pretty(input).unwrap_or_default(),
    }
    .into()
}

/// The parts of `input` that are not in `told`, when they say anything.
fn rest(input: &Value, told: &[&str]) -> Option<Text> {
    let Some(input) = input.as_object() else {
        return (!input.is_null()).then(|| pretty(input));
    };
    let rest: serde_json::Map<_, _> = input
        .iter()
        .filter(|(key, value)| {
            !told.contains(&key.as_str()) && !matches!(value, Value::Null | Value::Bool(false))
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    (!rest.is_empty()).then(|| pretty(&rest.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_by_number() {
        for (version, supported) in [
            ("1.6.4", true),
            ("1.6.10", true),
            ("1.10.0", true),
            ("2.0.0-beta.1", true),
            ("1.6.3", false),
            ("1.5.99", false),
            ("", false),
            ("new", false),
        ] {
            assert_eq!(is_supported(version, "1.6.4"), supported, "{version}");
        }
    }
}
