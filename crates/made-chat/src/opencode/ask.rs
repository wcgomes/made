//! Permissions and forms of the service as requests, and answers to them.

use std::path::Path;

use serde_json::{json, Value};

use super::content::{self, path, pretty, str_of};
use crate::{
    Access, Answer, Choice, Cover, Diff, Effect, FileChangeKind, Incomplete, Lasts, Permission,
    Question, QuestionOption, Questions, RequestKind, Subject, Text, Written,
};

const ONCE: &str = "once";
const ALWAYS: &str = "always";
const REFUSE: &str = "refuse";
const REFUSE_AND_STOP: &str = "refuse-and-stop";
const SKIP: &str = "skip";

/// What the agent reads when the user refuses without a reason. Without any
/// words the service stops the answer.
const REFUSED: &str = "The user refused this.";

/// The tool call that a permission is about, as far as it could be read.
pub(super) enum Call<'a> {
    Known(&'a Value),
    /// The permission names none.
    None,
    Unreadable(Incomplete),
}

/// A permission, with everything that it would allow.
///
/// The service names what it checked, such as the parts of a command that its
/// scanner found. What runs is the tool call, so that is what is shown.
pub(super) fn permission(asked: &Value, call: &Call, folder: &Path) -> RequestKind {
    let action = str_of(asked, "action").unwrap_or_default();
    let resources: Vec<&str> = strings(&asked["resources"]);
    // What the request itself has to name, for the actions that show it.
    let sent = asked["resources"].as_array().map_or(0, Vec::len);
    let is_named =
        !resources.is_empty() && resources.iter().all(|resource| !resource.trim().is_empty());
    let metadata = &asked["metadata"];
    let (known, mut incomplete) = match call {
        Call::Known(call) => (Some(*call), None),
        Call::None => (None, None),
        Call::Unreadable(why) => (None, Some(*why)),
    };
    let is_shown = matches!(
        action,
        "edit" | "read" | "glob" | "grep" | "websearch" | "webfetch" | "external_directory"
    );
    if resources.len() < sent || is_shown && !is_named {
        incomplete = incomplete.or(Some(Incomplete::Missing));
    }
    let input = known.map_or(&Value::Null, |call| &call["state"]["input"]);
    let name = known.and_then(|call| str_of(call, "name"));
    // A program of the agent that calls other tools: what those get is not
    // sent, only the program.
    let nested = name == Some("execute") && action != "execute";
    let command = (name == Some("shell"))
        .then(|| content::tool_use("shell", input, folder))
        .and_then(|used| match used {
            crate::ToolUse::Command { command, directory } if !command.trim().is_empty() => {
                Some(Subject::Command { command, directory })
            }
            _ => None,
        });

    // What it is called with is shown, except where the request itself says
    // what it is about.
    let is_blank = match input {
        // As a text it has not arrived completely.
        Value::Null | Value::String(_) => true,
        _ => nested && str_of(input, "code").is_none_or(|code| code.trim().is_empty()),
    };
    if known.is_some() && is_blank && (nested || !is_shown || action == "external_directory") {
        incomplete = incomplete.or(Some(Incomplete::Missing));
    }

    let mut subjects = Vec::new();
    let mut shown = false;
    let others = |label| Subject::Other {
        label,
        content: resources.join("\n").into(),
    };
    match action {
        "shell" => match command {
            Some(command) => subjects.push(command),
            None => {
                incomplete = incomplete.or(Some(Incomplete::Missing));
                subjects.extend(resources.iter().map(|part| Subject::Command {
                    command: (*part).into(),
                    directory: None,
                }));
            }
        },
        "edit" => {
            let mut changes = content::changes(&metadata["files"], folder);
            // The request names both places of a moved file, and its files only
            // the new one. They come in the order of the patch.
            let patched = content::patched_files(input);
            if patched.iter().any(|(_, to)| to.is_some()) {
                let agree = patched.len() == changes.len()
                    && patched.iter().zip(&changes).all(|((from, to), change)| {
                        change.path == path(folder, to.unwrap_or(from))
                    });
                if agree {
                    for ((from, to), change) in patched.iter().zip(&mut changes) {
                        if to.is_some() {
                            let from = path(folder, from);
                            change.kind = FileChangeKind::Moved { from };
                        }
                    }
                } else {
                    incomplete = incomplete.or(Some(Incomplete::Missing));
                }
            }
            let sent = metadata["files"].as_array().map_or(0, Vec::len);
            let is_whole =
                changes.len() == sent && changes.iter().all(|change| change.diff != Diff::Unknown);
            if !is_whole {
                incomplete = incomplete.or(Some(Incomplete::Missing));
            }
            if resources.iter().any(|named| {
                let named = path(folder, named);
                !changes.iter().any(|change| {
                    change.path == named
                        || matches!(&change.kind, FileChangeKind::Moved { from } if *from == named)
                })
            }) {
                incomplete = incomplete.or(Some(Incomplete::Missing));
                subjects.push(files(Access::Write, &resources, folder));
            }
            if !changes.is_empty() {
                subjects.push(Subject::Changes(changes));
                shown = true;
            }
        }
        "read" => subjects.push(files(Access::Read, &resources, folder)),
        "glob" => subjects.push(others("Find files")),
        "grep" => subjects.push(others("Search in files")),
        "websearch" => subjects.push(others("Search the web")),
        "webfetch" => {
            subjects.extend(resources.iter().map(|to| Subject::Address((*to).into())));
        }
        "external_directory" => {
            subjects.push(others("Folder outside the project"));
            match (command, known) {
                (Some(command), _) => subjects.push(command),
                (None, Some(call)) if !nested => {
                    if name == Some("shell") {
                        incomplete = incomplete.or(Some(Incomplete::Missing));
                    }
                    subjects.push(tool(call));
                }
                _ => {}
            }
        }
        _ => {
            if resources != ["*"] {
                subjects.push(others("For"));
            }
            match known {
                Some(call) if !nested => subjects.push(tool(call)),
                _ => {
                    incomplete = incomplete.or(Some(Incomplete::Missing));
                    subjects.push(Subject::Tool {
                        name: action.into(),
                        input: Text::default(),
                    });
                }
            }
        }
    }
    if let Some(program) = known.filter(|_| nested) {
        subjects.push(tool(program));
    }
    let further = metadata.as_object().is_some_and(|more| !more.is_empty());
    if further && !shown {
        subjects.push(Subject::Other {
            label: "Details",
            content: pretty(metadata),
        });
    }

    RequestKind::Permission(Permission {
        subjects,
        reason: str_of(asked, "message").map(Text::from),
        incomplete,
        choices: choices(action, &strings(&asked["save"])),
    })
}

fn choices(action: &str, save: &[&str]) -> Vec<Choice> {
    let mut choices = vec![Choice::new(ONCE, Effect::Allow, Lasts::Once)];
    if !save.is_empty() {
        let mut always = Choice::new(ALWAYS, Effect::Allow, Lasts::Always);
        always.covers = save
            .iter()
            .map(|rule| Cover::Rule(format!("{action} {rule}").into()))
            .collect();
        always.stored = Some("OpenCode's saved permissions of this project".into());
        choices.push(always);
    }
    let mut refuse = Choice::new(REFUSE, Effect::Refuse, Lasts::Once);
    refuse.takes_reason = true;
    choices.push(refuse);
    choices.push(Choice::new(
        REFUSE_AND_STOP,
        Effect::RefuseAndStop,
        Lasts::Once,
    ));
    choices
}

fn strings(value: &Value) -> Vec<&str> {
    let all = value.as_array().map(Vec::as_slice).unwrap_or_default();
    all.iter().filter_map(Value::as_str).collect()
}

fn files(access: Access, named: &[&str], folder: &Path) -> Subject {
    Subject::Files {
        access,
        paths: named.iter().map(|named| path(folder, named)).collect(),
    }
}

fn tool(call: &Value) -> Subject {
    Subject::Tool {
        name: str_of(call, "name").unwrap_or_default().into(),
        input: pretty(&call["state"]["input"]),
    }
}

/// A form. One that this release cannot show and answer completely, such as
/// one with a condition or a link, is an unknown request.
pub(super) fn form(form: &Value) -> RequestKind {
    let fields = form["fields"].as_array().map(Vec::as_slice);
    let questions: Option<Vec<Question>> =
        fields.unwrap_or_default().iter().map(question).collect();
    let title = str_of(form, "title").unwrap_or_default();
    match questions {
        Some(questions) if !questions.is_empty() => RequestKind::Questions(Questions {
            text: (!is_question(form) && !title.is_empty()).then(|| title.into()),
            questions,
            can_skip: true,
        }),
        _ => RequestKind::Unknown {
            name: if title.is_empty() { "form" } else { title }.into(),
            choices: vec![Choice::new(SKIP, Effect::Refuse, Lasts::Once)],
        },
    }
}

/// Whether the agent's own question tool made the form.
fn is_question(form: &Value) -> bool {
    form["metadata"]["kind"] == "question"
}

fn question(field: &Value) -> Option<Question> {
    let has = |key: &str| match &field[key] {
        Value::Null | Value::Bool(false) => false,
        Value::Array(list) => !list.is_empty(),
        _ => true,
    };
    if has("when") || has("hidden") {
        return None;
    }
    let options: Vec<QuestionOption> = field["options"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|option| {
            let value = str_of(option, "value")?;
            let mut known = QuestionOption::new(value, str_of(option, "label").unwrap_or(value));
            known.description = str_of(option, "description").map(Text::from);
            Some(known)
        })
        .collect::<Option<_>>()?;
    let key = str_of(field, "key")?;
    let title = str_of(field, "title");
    let text = str_of(field, "description").or(title).unwrap_or(key);
    let mut question = Question::new(key, text, options);
    question.header = title.filter(|title| *title != text).map(Text::from);
    question.required = field["required"] == true;
    let own_words = question.options.is_empty() || field["custom"] == true;
    match str_of(field, "type")? {
        "string" if own_words => question.written = Written::Text,
        "string" => {}
        "multiselect" => {
            question.multiple = true;
            if own_words {
                question.written = Written::Text;
            }
        }
        "number" | "integer" => question.written = Written::Number,
        "boolean" => {
            question.options = vec![
                QuestionOption::new("true", "Yes"),
                QuestionOption::new("false", "No"),
            ];
        }
        _ => return None,
    }
    Some(question)
}

/// What to send for an answer.
pub(super) enum Send {
    Post(Value),
    /// Cancel the form, with what the agent reads about it.
    Cancel(&'static str),
}

/// `None` when the request does not offer the answer.
pub(super) fn answer(request: &Value, given: &Answer) -> Option<Send> {
    match given {
        Answer::Choice { choice, reason } => Some(Send::Post(match choice.as_str() {
            ONCE => json!({ "decision": "once" }),
            ALWAYS => json!({ "decision": "always" }),
            REFUSE => {
                let reason = reason.as_deref().map(str::trim).unwrap_or_default();
                let reason = if reason.is_empty() { REFUSED } else { reason };
                json!({ "decision": "reject", "message": reason })
            }
            REFUSE_AND_STOP => json!({ "decision": "reject" }),
            SKIP => return Some(Send::Cancel(content::SKIPPED)),
            _ => return None,
        })),
        Answer::Skip => Some(Send::Cancel(content::SKIPPED)),
        Answer::Replies(replies) => {
            let mut answer = serde_json::Map::new();
            for reply in replies {
                let key = reply.question.as_str();
                let field = request["fields"]
                    .as_array()?
                    .iter()
                    .find(|field| field["key"] == key)?;
                let mut given: Vec<&str> = reply.selected.iter().map(|id| id.as_str()).collect();
                let written = reply.written.as_deref().filter(|text| !text.is_empty());
                given.extend(written);
                let Some(last) = given.last() else {
                    continue;
                };
                let value = match str_of(field, "type")? {
                    "multiselect" => json!(given),
                    "boolean" => json!(*last == "true"),
                    // The service says what is wrong with one that is none.
                    "number" | "integer" => {
                        serde_json::from_str(last.trim()).unwrap_or_else(|_| json!(last))
                    }
                    _ => json!(last),
                };
                answer.insert(key.to_owned(), value);
            }
            Some(Send::Post(json!({ "answer": answer })))
        }
    }
}
