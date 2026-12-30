//! Antigravity: its published program with `acp`.
//!
//! It asks questions with the protocol's forms and tells nothing beyond the
//! protocol. So a background command or subagent is a call that takes long, in
//! an answer that ends after it, and a plan is a file that the agent asks
//! about in its answer.

mod usage;

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::Sender;

use serde_json::{json, Value};

use super::{
    beside, calls, flag, is_settled, list, string, text_block, Agent, Output, Query, Role,
};
use crate::{
    Branching, ChatError, CommandKind, Connection, EscapeTwice, Event, Function, ImageLimits, Open,
    OwnCommand, OwnFunctions, PlanStep, Question, QuestionOption, Server, ServerId, ServerState,
    StepState, Text, ToolUse, Waker, Written,
};

/// The oldest version whose messages the connection was made for.
pub const NEEDED: &str = "1.6.4";

const IMAGES: ImageLimits = ImageLimits {
    bytes: 5_000_000,
    per_prompt: 5,
    media_types: &["image/png", "image/jpeg", "image/webp"],
};

/// The commands of the program itself. It lists skills beside them without
/// saying which is which.
const COMMANDS: [&str; 11] = [
    "goal", "compact", "schedule", "browser", "plan", "grill-me", "teamwork", "learn", "boost",
    "swarm", "usage",
];

const OWN: [OwnCommand; 2] = [
    OwnCommand {
        function: Function::Branch,
        name: "fork",
        aliases: &["branch"],
        takes_name: false,
    },
    OwnCommand {
        function: Function::Servers,
        name: SERVERS,
        aliases: &[],
        takes_name: false,
    },
];

const SERVERS: &str = "mcp";

/// The columns in the program's list of servers.
const TABLE: [&str; 4] = ["NAME", "TYPE", "STATUS", "COMMAND/URL"];
const NO_SERVERS: &str = "No MCP servers configured.";

/// Taking back works in the terminal only, and so does branching in a version
/// without a request for it.
const ONLY_THERE: [&str; 4] = ["rewind", "undo", "fork", "branch"];

/// Nothing to see, but the message no longer begins with `/`: the program
/// looks past blanks and empty parts for a command.
const PLAIN: char = '\u{200b}';

/// Opens a conversation with Antigravity. See [`Connection`].
///
/// # Errors
///
/// Fails with [`crate::Reason::NotStarted`] when the program cannot be
/// started.
pub fn open(
    open: Open,
    events: Sender<Event>,
    waker: Waker,
) -> Result<Box<dyn Connection>, ChatError> {
    let mut command = Command::new(&open.program);
    command.arg("acp").args(&open.arguments);
    super::open(Box::<Antigravity>::default(), command, open, events, waker)
}

#[derive(Default)]
struct Antigravity {
    /// Which servers were on when the conversation opened. It keeps them until
    /// it is opened again.
    began: Option<HashMap<ServerId, bool>>,
}

fn name(call: &Value) -> &str {
    string(call, "name")
        .or_else(|| string(call, "title"))
        .unwrap_or("Unknown tool")
}

impl Agent for Antigravity {
    fn usage_no_update(&self) -> (&'static str, &'static str) {
        ("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
    }

    /// Before it, the command and the agent contend for the same write locks.
    fn usage_needed(&self) -> &'static str {
        "1.6.5"
    }

    fn usage_model(&self, model: &str) -> bool {
        let model = model.to_ascii_lowercase();
        model.starts_with("gemini-") || model.starts_with("claude-") || model.starts_with("gpt-oss")
    }

    fn provider_usage(&self, value: &Value, model: Option<&str>) -> Option<crate::ProviderUsage> {
        usage::read(value, model)
    }

    fn needed(&self) -> &'static str {
        NEEDED
    }

    fn version<'a>(&self, hello: &'a Value) -> Option<&'a str> {
        string(hello.get("agentInfo")?, "version")
    }

    fn images(&self) -> ImageLimits {
        IMAGES
    }

    fn is_missing(&self, error: &Value) -> bool {
        error.get("code").and_then(Value::as_i64) == Some(-32002)
    }

    fn plain(&self, text: &str) -> Vec<Value> {
        vec![text_block(&format!("{PLAIN}{text}"))]
    }

    fn written<'a>(&self, text: &'a str) -> &'a str {
        text.strip_prefix(PLAIN).unwrap_or(text)
    }

    fn role(&self, call: &Value) -> Role {
        let input = call.get("rawInput").unwrap_or(&Value::Null);
        let given = |key: &str| string(input, key);
        let name = name(call);
        let description = given("toolSummary").map(Text::from);
        let (what, told): (_, &[&str]) = match name {
            "run_command" => (
                ToolUse::Command {
                    command: given("CommandLine").unwrap_or_default().into(),
                    directory: given("Cwd").map(Into::into),
                },
                &["CommandLine", "Cwd", "WaitMsBeforeAsync", "toolSummary"],
            ),
            "read_file" if given("Path").is_some() => (
                ToolUse::Read(given("Path").unwrap_or_default().into()),
                &["Path", "toolSummary"],
            ),
            "write_file" | "edit_file" if given("Path").is_some() => (
                ToolUse::Edit(vec![given("Path").unwrap_or_default().into()]),
                &[
                    "Path",
                    "Content",
                    "Overwrite",
                    "Target",
                    "Replacement",
                    "toolSummary",
                ],
            ),
            "invoke_subagent" => {
                let role = given("Role").or(given("TypeName")).unwrap_or(name);
                (ToolUse::Delegate(role.into()), &[])
            }
            "ask_question" => return Role::Question(questions(input)),
            "update_steps" => return Role::Steps(steps(input)),
            _ => return calls::role(call, name),
        };
        Role::Tool {
            what,
            description,
            told,
        }
    }

    fn lacks_file(&self, call: &Value) -> bool {
        let input = call.get("rawInput").unwrap_or(&Value::Null);
        let texts: &[&str] = match name(call) {
            "read_file" => &[],
            "write_file" => &["Content"],
            "edit_file" => &["Target", "Replacement"],
            _ => return false,
        };
        string(input, "Path").is_none_or(str::is_empty)
            || texts.iter().any(|key| string(input, key).is_none())
    }

    /// Of a command the program tells the time and the exit code in words
    /// before the output.
    fn output(&self, call: &Value) -> Output {
        let raw = call.get("rawOutput").unwrap_or(&Value::Null);
        let exit_code = raw.get("exit_code").and_then(Value::as_i64);
        let Some(told) = string(raw, "output").filter(|_| exit_code.is_some()) else {
            return Output::from_content(call);
        };
        let text = match told.split_once("\n\nCommand output:\n") {
            Some((head, output)) if head.contains("Command exited with code") => output,
            _ if told.trim_end().ends_with("No output from the command.") => "",
            _ => told,
        };
        Output {
            text: Some(text.to_owned()),
            exit_code: exit_code
                .filter(|_| is_settled(call))
                .and_then(|code| i32::try_from(code).ok()),
            task: None,
        }
    }

    fn is_refused(&self, call: &Value) -> bool {
        string(call, "rawOutput").is_some_and(|text| text.contains("user denied permission"))
    }

    fn written_for<'a>(&self, property: &'a str) -> Option<&'a str> {
        property.strip_suffix("_other")
    }

    fn skips_approvals(&self, mode: &str) -> bool {
        mode == "auto"
    }

    fn command(&self, command: &Value) -> Option<CommandKind> {
        let name = string(command, "name").filter(|name| *name != SERVERS)?;
        Some(if COMMANDS.contains(&name) {
            CommandKind::Command
        } else {
            CommandKind::Skill
        })
    }

    /// Copying is the only one of them that the program lets a client use.
    fn own(&self, hello: &Value) -> OwnFunctions {
        if !session_can(hello, "fork") {
            return OwnFunctions {
                commands: &OWN[1..],
                escape_twice: Some(EscapeTwice { within: None }),
                only_there: ONLY_THERE.map(Text::from).to_vec(),
                ..OwnFunctions::default()
            };
        }
        OwnFunctions {
            commands: &OWN,
            escape_twice: Some(EscapeTwice { within: None }),
            take_back: None,
            branch: Some(Branching {
                before_message: false,
            }),
            only_there: ONLY_THERE[..2].iter().map(|name| (*name).into()).collect(),
        }
    }

    fn fork(&self, session: &str, folder: &Path) -> (&'static str, Value) {
        let params = json!({ "sessionId": session, "cwd": folder, "mcpServers": [] });
        ("session/fork", params)
    }

    fn closes_branch(&self, hello: &Value) -> bool {
        session_can(hello, "close")
    }

    fn servers(&self, _session: &str) -> Query {
        Query::Run(["mcp", "list"].map(str::to_owned).to_vec())
    }

    fn switch(&self, _session: &str, server: &ServerId, on: bool) -> Option<Query> {
        let name = server.as_str();
        // The program would take it for an option.
        if name.starts_with('-') {
            return None;
        }
        let verb = if on { "enable" } else { "disable" };
        Some(Query::Run(["mcp", verb, name].map(str::to_owned).to_vec()))
    }

    fn lists_settings(&self) -> bool {
        true
    }

    fn listed(&mut self, answer: &Value) -> Option<Vec<Server>> {
        let mut list = servers(beside::text(answer)?)?;
        let is_on = |server: &Server| server.state == ServerState::On;
        let began = self.began.get_or_insert_with(|| {
            let states = list.iter().map(|server| (server.id.clone(), is_on(server)));
            states.collect()
        });
        for server in &mut list {
            let was_on = began.get(&server.id).copied().unwrap_or(false);
            server.after_reopening = is_on(server) != was_on;
        }
        Some(list)
    }
}

/// Whether the program has this request for sessions.
fn session_can(hello: &Value, what: &str) -> bool {
    let capabilities = hello.get("agentCapabilities");
    capabilities
        .and_then(|all| all.get("sessionCapabilities")?.get(what))
        .is_some_and(|can| !can.is_null())
}

/// The servers in the program's table. What starts each is there too, and is
/// left out. `None` when the table is not as it is known.
fn servers(text: &str) -> Option<Vec<Server>> {
    let fields = |line: &str| -> Vec<String> {
        let fields = line.split("  ").map(str::trim);
        let fields = fields.filter(|field| !field.is_empty());
        fields.map(str::to_owned).collect()
    };
    let mut lines = text.lines().map(str::trim);
    if text.trim() == NO_SERVERS {
        return Some(Vec::new());
    }
    lines.find(|line| fields(line) == TABLE)?;
    let rows = lines.take_while(|line| !line.is_empty());
    let server = |row: &str| {
        let row = fields(row);
        let state = match row.get(2)?.as_str() {
            "enabled" => ServerState::On,
            "disabled" => ServerState::Off,
            _ => return None,
        };
        Some(Server::new(row[0].as_str(), state))
    };
    rows.map(server).collect()
}

/// The list of tasks of a call.
fn steps(input: &Value) -> Vec<PlanStep> {
    let step = |step: &Value| PlanStep {
        text: string(step, "title").unwrap_or_default().into(),
        state: match string(step, "status") {
            Some("in_progress") => StepState::Running,
            Some("done" | "completed") => StepState::Done,
            Some("cancelled" | "skipped") => StepState::Dropped,
            _ => StepState::Open,
        },
    };
    list(input, "steps").iter().map(step).collect()
}

/// The questions of a call. A form with fields follows, except in the history.
fn questions(input: &Value) -> Vec<Question> {
    list(input, "questions")
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let options = list(question, "options")
                .iter()
                .filter_map(Value::as_str)
                .enumerate()
                .map(|(index, label)| QuestionOption::new((index + 1).to_string(), label));
            let text = string(question, "question").unwrap_or_default();
            let id = format!("q{}", index + 1);
            let mut shown = Question::new(id, text, options.collect());
            shown.multiple = flag(question, "is_multi_select");
            shown.written = Written::Text;
            shown.required = false;
            shown
        })
        .collect()
}
