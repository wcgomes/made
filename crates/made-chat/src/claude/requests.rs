//! What Claude Code asks the user, and the answers in its own form.
//!
//! An answer allows something only when the user chose that, and names only
//! what came with the request: a suggestion goes back as it was sent.

use serde_json::{json, Value};

use super::options::{mode_name, skips_approvals};
use super::tools::{changes, flag, list, pretty, questions, rest, string};
use crate::{
    Access, Answer, Choice, ChoiceId, Cover, Effect, FilePath, Incomplete, Lasts, Permission,
    PlanApproval, Questions, Request, RequestKind, Subject, Text,
};

const ALLOW: &str = "allow";
const REFUSE: &str = "refuse";
/// Followed by the position in `permission_suggestions`.
const SUGGESTION: &str = "suggestion-";

/// What an answer to a request that waits is made from.
pub(super) struct Asked {
    /// The tool call it is about.
    pub tool: Option<String>,
    /// The subagent that asks, by Claude Code's identifier.
    pub agent: Option<String>,
    /// The choices that the user has, see [`Request::choices`].
    offered: Vec<ChoiceId>,
    form: Form,
}

enum Form {
    Permission {
        suggestions: Vec<Value>,
    },
    Questions {
        input: Value,
        asked: Questions,
        /// Single questions may be left open.
        each: bool,
    },
    /// A form or address of an MCP server.
    Elicitation,
    Unknown,
}

/// Reads a control request. `each` says that Claude Code accepts a question
/// without an answer.
pub(super) fn read(request: &Value, each: bool) -> (Asked, RequestKind) {
    let subtype = string(request, "subtype").unwrap_or_default();
    let own = |key| string(request, key).map(str::to_owned);
    let asked = |form| Asked {
        tool: own("tool_use_id"),
        agent: own("agent_id"),
        offered: Vec::new(),
        form,
    };
    let (Some(name), Some(input)) = (string(request, "tool_name"), request.get("input")) else {
        return unknown(asked(Form::Unknown), subtype);
    };
    if subtype != "can_use_tool" || !input.is_object() {
        return unknown(asked(Form::Unknown), subtype);
    }
    if name == "AskUserQuestion" {
        let questions = Questions {
            text: None,
            questions: questions(input, each),
            can_skip: true,
        };
        if questions.questions.is_empty() {
            return unknown(asked(Form::Unknown), name);
        }
        let form = Form::Questions {
            input: input.clone(),
            asked: questions.clone(),
            each,
        };
        return (asked(form), RequestKind::Questions(questions));
    }
    let suggestions = if flag(request, "suppress_always_allow_rule") {
        Vec::new()
    } else {
        list(request, "permission_suggestions").to_vec()
    };
    let mut choices = vec![Choice::new(ALLOW, Effect::Allow, Lasts::Once)];
    choices.extend(
        suggestions
            .iter()
            .enumerate()
            .filter_map(|(index, suggestion)| suggested(index, suggestion)),
    );
    choices.push(refusal(true));
    let kind = if name == "ExitPlanMode" {
        let text = string(input, "plan").unwrap_or_default();
        RequestKind::Plan(PlanApproval {
            text: text.into(),
            incomplete: text.trim().is_empty().then_some(Incomplete::Missing),
            choices,
        })
    } else {
        RequestKind::Permission(Permission {
            subjects: subjects(name, input, request),
            // Of the other tools it is a text of the program.
            reason: input
                .get("command")
                .and_then(|_| string(input, "description"))
                .map(Text::from),
            incomplete: lacks_content(name, input).then_some(Incomplete::Missing),
            choices,
        })
    };
    (asked(Form::Permission { suggestions }), kind)
}

/// A request that was too large to be read. Only its name may be known.
pub(super) fn too_large(name: Option<&str>, tool: Option<String>) -> (Asked, RequestKind) {
    let asked = Asked {
        tool,
        agent: None,
        offered: Vec::new(),
        form: Form::Permission {
            suggestions: Vec::new(),
        },
    };
    let kind = RequestKind::Permission(Permission {
        subjects: vec![Subject::Tool {
            name: name.unwrap_or("Unknown tool").into(),
            input: Text::default(),
        }],
        reason: None,
        incomplete: Some(Incomplete::TooLarge),
        choices: vec![refusal(true)],
    });
    (asked, kind)
}

fn unknown(mut asked: Asked, name: &str) -> (Asked, RequestKind) {
    if name == "elicitation" {
        asked.form = Form::Elicitation;
    }
    let kind = RequestKind::Unknown {
        name: name.into(),
        choices: vec![refusal(false)],
    };
    (asked, kind)
}

fn refusal(takes_reason: bool) -> Choice {
    let mut choice = Choice::new(REFUSE, Effect::Refuse, Lasts::Once);
    choice.takes_reason = takes_reason;
    choice
}

/// Whether the input lacks what the tool is about. A text that is there and
/// empty is the content of a file, but no command, path or address.
fn lacks_content(name: &str, input: &Value) -> bool {
    let blank = |key: &str| string(input, key).is_none_or(|text| text.trim().is_empty());
    let no_text = |value: &Value, key: &str| string(value, key).is_none();
    let no_edit = |edit: &Value| no_text(edit, "old_string") || no_text(edit, "new_string");
    match name {
        "Bash" | "PowerShell" => blank("command"),
        // It can also watch something else than a command.
        "Monitor" if input.get("command").is_none() => {
            rest(input, &["description", "persistent", "timeout_ms"]).is_none()
        }
        "Monitor" => blank("command"),
        "Edit" => blank("file_path") || no_edit(input),
        "MultiEdit" => {
            let edits = list(input, "edits");
            blank("file_path") || edits.is_empty() || edits.iter().any(no_edit)
        }
        "Write" => blank("file_path") || no_text(input, "content"),
        "NotebookEdit" => {
            let mode = string(input, "edit_mode");
            blank("notebook_path")
                || mode != Some("insert") && blank("cell_id")
                || mode != Some("delete") && no_text(input, "new_source")
        }
        "Read" => blank("file_path"),
        "LS" => blank("path"),
        "Glob" | "Grep" => blank("pattern"),
        "WebFetch" => blank("url"),
        "WebSearch" => blank("query"),
        "Agent" | "Task" => blank("prompt"),
        "Skill" => blank("skill"),
        "SandboxNetworkAccess" => input.as_object().is_none_or(|fields| fields.is_empty()),
        // Others may well have an empty input.
        _ => false,
    }
}

/// Everything that is asked for.
fn subjects(name: &str, input: &Value, request: &Value) -> Vec<Subject> {
    let other = |label, content| Subject::Other { label, content };
    let path = |key: &str| string(input, key).map(FilePath::from);
    let mut named = Vec::new();
    // The parts of the input that the first subject has.
    let (first, told): (_, &[&str]) = match name {
        "Bash" | "PowerShell" | "Monitor" if string(input, "command").is_some() => (
            Subject::Command {
                command: string(input, "command").unwrap_or_default().into(),
                directory: None,
            },
            &["command", "description"],
        ),
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            let changes = changes(name, input);
            named.extend(changes.iter().map(|change| change.path.clone()));
            let told: &[&str] = match name {
                "Edit" => &["file_path", "old_string", "new_string"],
                "MultiEdit" => &["file_path", "edits"],
                "Write" => &["file_path", "content"],
                _ => &["notebook_path", "new_source"],
            };
            (Subject::Changes(changes), told)
        }
        "Read" | "LS" | "Glob" | "Grep" if path("file_path").or(path("path")).is_some() => {
            named.extend(path("file_path").or(path("path")));
            let files = Subject::Files {
                access: Access::Read,
                paths: named.clone(),
            };
            (files, &["file_path", "path"])
        }
        "WebFetch" if string(input, "url").is_some() => (
            Subject::Address(string(input, "url").unwrap_or_default().into()),
            &["url"],
        ),
        _ => {
            let tool = Subject::Tool {
                name: name.into(),
                input: pretty(input),
            };
            (tool, &[])
        }
    };
    let mut subjects = vec![first];
    if !matches!(subjects[0], Subject::Tool { .. }) {
        subjects.extend(rest(input, told).map(|rest| other("Further input", rest)));
    }
    if flag(input, "dangerouslyDisableSandbox") {
        subjects.push(other("Protection", "Runs outside the sandbox".into()));
    }
    if let Some(path) = path_of(request).filter(|path| !named.contains(path)) {
        let path = path.to_string_lossy().into_owned();
        subjects.push(other("Path that needs approval", path.into()));
    }
    for (key, label) in [
        ("decision_reason", "Why it is asked"),
        ("prompt_question", "What is allowed"),
        ("prompt_detail", "Details"),
    ] {
        if let Some(text) = string(request, key).filter(|text| !text.is_empty()) {
            subjects.push(other(label, text.into()));
        }
    }
    subjects
}

fn path_of(request: &Value) -> Option<FilePath> {
    string(request, "blocked_path")
        .filter(|path| !path.is_empty())
        .map(FilePath::from)
}

/// The choice of one suggestion, when all of what it does is understood.
fn suggested(index: usize, suggestion: &Value) -> Option<Choice> {
    let known = |fields: &[&str]| {
        suggestion
            .as_object()
            .is_some_and(|all| all.keys().all(|key| fields.contains(&key.as_str())))
    };
    let texts = |key: &str| -> Option<Vec<String>> {
        list(suggestion, key)
            .iter()
            .map(|text| text.as_str().map(str::to_owned))
            .collect()
    };
    let covers: Vec<Cover> = match string(suggestion, "type")? {
        "addRules"
            if string(suggestion, "behavior") == Some("allow")
                && known(&["type", "rules", "behavior", "destination"]) =>
        {
            list(suggestion, "rules")
                .iter()
                .map(|rule| {
                    let tool = string(rule, "toolName")?;
                    let text = match rule.get("ruleContent") {
                        None | Some(Value::Null) => tool.to_owned(),
                        Some(content) => format!("{tool}({})", content.as_str()?),
                    };
                    Some(Cover::Rule(text.into()))
                })
                .collect::<Option<_>>()?
        }
        "addDirectories" if known(&["type", "directories", "destination"]) => texts("directories")?
            .iter()
            .map(|folder| Cover::Folder(folder.as_str().into()))
            .collect(),
        "setMode" if known(&["type", "mode", "destination"]) => {
            let mode = string(suggestion, "mode")?;
            vec![Cover::Mode {
                name: mode_name(mode)?.into(),
                skips_approvals: skips_approvals(mode),
            }]
        }
        _ => return None,
    };
    if covers.is_empty() {
        return None;
    }
    let (lasts, stored) = match string(suggestion, "destination")? {
        "session" | "cliArg" => (Lasts::Conversation, None),
        "userSettings" => (Lasts::Always, Some("your user settings")),
        "projectSettings" => (
            Lasts::Always,
            Some("the project's settings, shared with others"),
        ),
        "localSettings" => (Lasts::Always, Some("your own settings for this project")),
        _ => return None,
    };
    let mut choice = Choice::new(format!("{SUGGESTION}{index}"), Effect::Allow, lasts);
    choice.covers = covers;
    choice.stored = stored.map(Text::from);
    Some(choice)
}

impl Asked {
    /// Notes what `request` offers, the only choices that are answered.
    pub(super) fn offer(&mut self, request: &Request) {
        self.offered = request.choices().map(|choice| choice.id.clone()).collect();
    }

    /// The body of the control response for `answer`. `None` when the answer
    /// does not belong to this request, which then keeps waiting.
    pub(super) fn respond(&self, answer: &Answer) -> Option<Result<Value, &'static str>> {
        if matches!(answer, Answer::Choice { choice, .. } if !self.offered.contains(choice)) {
            return None;
        }
        match (&self.form, answer) {
            (Form::Permission { suggestions }, Answer::Choice { choice, reason }) => {
                let choice = choice.as_str();
                if choice == ALLOW {
                    return Some(Ok(json!({
                        "behavior": "allow",
                        "decisionClassification": "user_temporary",
                    })));
                }
                if choice == REFUSE {
                    let reason = reason.as_ref().filter(|reason| !reason.trim().is_empty());
                    return Some(Ok(denied(
                        reason.map_or("The user refused this.", |reason| reason.as_str()),
                    )));
                }
                let index: usize = choice.strip_prefix(SUGGESTION)?.parse().ok()?;
                let suggestion = suggestions.get(index)?;
                let offered = suggested(index, suggestion)?;
                let lasting = offered.lasts == Lasts::Always;
                Some(Ok(json!({
                    "behavior": "allow",
                    "updatedPermissions": [suggestion],
                    "decisionClassification":
                        if lasting { "user_permanent" } else { "user_temporary" },
                })))
            }
            (Form::Questions { input, asked, each }, Answer::Replies(_) | Answer::Skip) => {
                let replies = match answer {
                    Answer::Replies(replies) => replies.as_slice(),
                    _ if *each => &[],
                    _ => return Some(Ok(denied("The user did not want to answer."))),
                };
                let mut answers = serde_json::Map::new();
                let mut notes = serde_json::Map::new();
                for question in &asked.questions {
                    let text = question.text.as_str().to_owned();
                    let reply = replies.iter().find(|reply| reply.question == question.id);
                    let mut parts: Vec<&str> = Vec::new();
                    if let Some(reply) = reply {
                        let labels = question
                            .options
                            .iter()
                            .filter(|option| reply.selected.contains(&option.id));
                        parts.extend(labels.map(|option| option.label.as_str()));
                        parts.extend(reply.written.iter().map(|text| text.as_str()));
                        parts.retain(|part| !part.is_empty());
                    }
                    if parts.is_empty() {
                        notes.insert(text.clone(), json!({ "unanswered": "skipped" }));
                        parts.push("The user skipped this question");
                    }
                    answers.insert(text, parts.join(", ").into());
                }
                let mut input = input.clone();
                input["answers"] = answers.into();
                if !notes.is_empty() {
                    input["annotations"] = notes.into();
                }
                Some(Ok(json!({ "behavior": "allow", "updatedInput": input })))
            }
            (Form::Elicitation, Answer::Choice { choice, .. }) if choice.as_str() == REFUSE => {
                Some(Ok(json!({ "action": "decline" })))
            }
            (Form::Unknown, Answer::Choice { choice, .. }) if choice.as_str() == REFUSE => {
                Some(Err("Made does not support this request."))
            }
            _ => None,
        }
    }
}

fn denied(message: &str) -> Value {
    json!({
        "behavior": "deny",
        "message": message,
        "decisionClassification": "user_reject",
    })
}
