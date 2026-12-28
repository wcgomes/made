//! What an agent asks the user, and the answers in its own form.
//!
//! An answer allows something only when the user chose an option that came with
//! the request. What Made does not understand can only be refused.

use serde_json::{json, Map, Value};

use super::calls::{changes, input};
use super::{content_text, list, rest, string, Agent, Role};
use crate::{
    Access, Answer, Choice, ChoiceId, Effect, Incomplete, Lasts, Permission, Question,
    QuestionOption, Questions, Request, RequestKind, Subject, TaskId, Text, ToolUse, Written,
};

/// The choice that Made adds where the agent sent none that refuses.
const CANCEL: &str = "made-cancel";

/// The result of a request, or `None` for the error that it is not supported.
type Reply = Option<Value>;

type Respond = Box<dyn Fn(&Answer) -> Option<Reply> + Send>;

/// How a request is answered.
pub(super) struct Form {
    /// `None` when the answer does not belong to the request.
    respond: Respond,
    /// For a request that ends because the answer is stopped.
    cancelled: Reply,
}

impl Form {
    pub(super) fn new(
        cancelled: Value,
        respond: impl Fn(&Answer) -> Option<Value> + Send + 'static,
    ) -> Self {
        Self {
            respond: Box::new(move |answer| respond(answer).map(Some)),
            cancelled: Some(cancelled),
        }
    }

    fn unknown(refused: Reply) -> Self {
        let reply = refused.clone();
        Self {
            respond: Box::new(move |answer| {
                matches!(answer, Answer::Choice { .. }).then(|| reply.clone())
            }),
            cancelled: refused,
        }
    }
}

/// A request that waits.
pub(super) struct Asked {
    /// The agent's identifier, a number or a text.
    id: Value,
    /// The call it is about.
    pub call: Option<String>,
    /// The subagent that asks.
    pub task: Option<TaskId>,
    pub kind: RequestKind,
    /// The choices that the user has, see [`Request::choices`].
    offered: Vec<ChoiceId>,
    form: Form,
}

impl Asked {
    pub(super) fn new(id: Value, request: &Request, call: Option<String>, form: Form) -> Self {
        Self {
            id,
            call,
            task: request.task.clone(),
            kind: request.kind.clone(),
            offered: request.choices().map(|choice| choice.id.clone()).collect(),
            form,
        }
    }

    /// The message for `answer`. `None` when the answer does not belong to
    /// this request, which then keeps waiting.
    pub(super) fn respond(&self, answer: &Answer) -> Option<Value> {
        if matches!(answer, Answer::Choice { choice, .. } if !self.offered.contains(choice)) {
            return None;
        }
        Some(message(&self.id, (self.form.respond)(answer)?))
    }

    pub(super) fn cancelled(&self) -> Value {
        message(&self.id, self.form.cancelled.clone())
    }

    /// What `answer` decides about a permission or plan.
    pub(super) fn effect(&self, answer: &Answer) -> Option<Effect> {
        let choices = match &self.kind {
            RequestKind::Permission(asked) => &asked.choices,
            RequestKind::Plan(plan) => &plan.choices,
            RequestKind::Questions(_) | RequestKind::Unknown { .. } => return None,
        };
        let Answer::Choice { choice, .. } = answer else {
            return None;
        };
        let known = choices.iter().find(|known| known.id == *choice)?;
        Some(known.effect)
    }
}

/// The response with a result, or with the error that Made does not know the
/// request.
pub(super) fn message(id: &Value, reply: Reply) -> Value {
    match reply {
        Some(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        None => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": "Made does not support this request." },
        }),
    }
}

/// A request that Made does not know.
pub(super) fn unknown(name: &str) -> (Form, RequestKind) {
    refusable(name, None)
}

fn refusable(name: &str, reply: Reply) -> (Form, RequestKind) {
    let kind = RequestKind::Unknown {
        name: name.into(),
        choices: vec![Choice::new("refuse", Effect::Refuse, Lasts::Once)],
    };
    (Form::unknown(reply), kind)
}

/// A permission for `call`, which is all that is known about it.
pub(super) fn permission(agent: &dyn Agent, call: &Value, params: &Value) -> (Form, RequestKind) {
    let (subjects, incomplete) = subjects(agent, call);
    let reason = match agent.role(call) {
        Role::Tool { description, .. } => description,
        _ => None,
    }
    .or_else(|| content_text(call).map(Text::from))
    .filter(|text| !text.trim().is_empty());
    permitted(
        Permission {
            subjects,
            reason,
            incomplete,
            choices: Vec::new(),
        },
        agent,
        list(params, "options"),
    )
}

/// A permission that was too large to be read. It can only be refused.
pub(super) fn too_large(
    agent: &dyn Agent,
    name: Option<&str>,
    options: &Value,
) -> (Form, RequestKind) {
    permitted(
        Permission {
            subjects: vec![Subject::Tool {
                name: name.unwrap_or("Unknown tool").into(),
                input: Text::default(),
            }],
            reason: None,
            incomplete: Some(Incomplete::TooLarge),
            choices: Vec::new(),
        },
        agent,
        options.as_array().map_or(&[], Vec::as_slice),
    )
}

fn permitted(mut asked: Permission, agent: &dyn Agent, options: &[Value]) -> (Form, RequestKind) {
    let cancelled = json!({ "outcome": { "outcome": "cancelled" } });
    asked.choices = options
        .iter()
        .filter_map(|option| choice(agent, option))
        .collect();
    if asked
        .choices
        .iter()
        .all(|choice| choice.effect == Effect::Allow)
    {
        // Without an answer that refuses, only stopping does.
        let cancel = Choice::new(CANCEL, Effect::RefuseAndStop, Lasts::Once);
        asked.choices.push(cancel);
    }
    let form = Form::new(cancelled.clone(), move |answer| {
        let Answer::Choice { choice, reason } = answer else {
            return None;
        };
        if choice.as_str() == CANCEL {
            return Some(cancelled.clone());
        }
        let mut reply = json!({
            "outcome": { "outcome": "selected", "optionId": choice.as_str() },
        });
        if let Some(reason) = reason.as_ref().filter(|reason| !reason.trim().is_empty()) {
            reply["_meta"] = json!({ "followup_message": reason.as_str() });
        }
        Some(reply)
    });
    (form, RequestKind::Permission(asked))
}

fn choice(agent: &dyn Agent, option: &Value) -> Option<Choice> {
    let id = string(option, "optionId")?;
    let (effect, lasting) = match string(option, "kind")? {
        "allow_once" => (Effect::Allow, false),
        "allow_always" => (Effect::Allow, true),
        "reject_once" => (Effect::Refuse, false),
        "reject_always" => (Effect::Refuse, true),
        _ => return None,
    };
    let lasts = if lasting {
        agent.lasts(id)
    } else {
        Lasts::Once
    };
    let mut choice = Choice::new(id, effect, lasts);
    // Only the agent's words say what a lasting choice covers.
    choice.label = string(option, "name").filter(|_| lasting).map(Text::from);
    choice.takes_reason = effect == Effect::Refuse && !lasting && agent.takes_reason();
    Some(choice)
}

/// Whether the input did not say what the tool does. An agent's role has an
/// empty text then.
fn lacks_text(what: &ToolUse) -> bool {
    match what {
        ToolUse::Command { command: text, .. }
        | ToolUse::Fetch(text)
        | ToolUse::WebSearch(text)
        | ToolUse::Search { pattern: text, .. } => text.trim().is_empty(),
        _ => false,
    }
}

/// Whether a change came without its file or its new text. Without an earlier
/// text the file is new.
fn lacks_change(call: &Value) -> bool {
    list(call, "content")
        .iter()
        .filter(|part| string(part, "type") == Some("diff"))
        .any(|part| {
            string(part, "path").is_none_or(str::is_empty) || string(part, "newText").is_none()
        })
}

/// Everything that is asked for.
fn subjects(agent: &dyn Agent, call: &Value) -> (Vec<Subject>, Option<Incomplete>) {
    let name = string(call, "name")
        .or_else(|| string(call, "title"))
        .unwrap_or("Unknown tool");
    let whole = || Subject::Tool {
        name: name.into(),
        input: input(call),
    };
    let changes = changes(call);
    let given = call.get("rawInput").unwrap_or(&Value::Null);
    let is_empty = match given {
        Value::Null => true,
        Value::Object(fields) => fields.is_empty(),
        Value::Array(parts) => parts.is_empty(),
        Value::String(text) => text.trim().is_empty(),
        _ => false,
    };
    let role = agent.role(call);
    let lacks = lacks_change(call)
        || matches!(&role, Role::Tool { what, .. } if lacks_text(what))
        || changes.is_empty() && agent.lacks_file(call);
    let (first, told) = match role {
        Role::Tool { what, told, .. } => match what {
            ToolUse::Command { command, directory } => {
                (Subject::Command { command, directory }, told)
            }
            _ if !changes.is_empty() => (Subject::Changes(changes), told),
            ToolUse::Read(path) if !told.is_empty() => {
                let (access, paths) = (Access::Read, vec![path]);
                (Subject::Files { access, paths }, told)
            }
            ToolUse::Fetch(address) if !told.is_empty() => (Subject::Address(address), told),
            _ => (whole(), &[][..]),
        },
        _ => (whole(), &[][..]),
    };
    let is_whole = matches!(first, Subject::Tool { .. });
    let incomplete = (lacks || is_whole && is_empty).then_some(Incomplete::Missing);
    let mut subjects = vec![first];
    if is_whole {
        if let Some(title) = string(call, "title").filter(|title| *title != name) {
            subjects.push(Subject::Other {
                label: "What the agent calls it",
                content: title.into(),
            });
        }
    } else if let Some(content) = rest(given, told) {
        let label = "Further input";
        subjects.push(Subject::Other { label, content });
    }
    (subjects, incomplete)
}

/// How the value of a field is written in the answer.
#[derive(Clone, Copy)]
enum Kind {
    Text,
    Number,
    Integer,
    Flag,
    List,
}

/// A field of a form.
struct Field {
    name: String,
    kind: Kind,
    /// The field that takes an answer in own words.
    written: Option<String>,
}

/// A form of `elicitation/create`.
pub(super) fn form(agent: &dyn Agent, params: &Value) -> (Form, RequestKind) {
    let declined = json!({ "action": "decline" });
    let message = string(params, "message").unwrap_or_default();
    let read = (string(params, "mode").unwrap_or("form") == "form")
        .then(|| fields(agent, params.get("requestedSchema")?))
        .flatten();
    let Some((fields, questions)) = read.filter(|(fields, _)| !fields.is_empty()) else {
        let name = if message.is_empty() {
            "elicitation/create"
        } else {
            message
        };
        return refusable(name, Some(declined));
    };
    let asked = questions
        .iter()
        .any(|question| question.text.as_str() == message);
    let kind = RequestKind::Questions(Questions {
        text: (!asked && !message.trim().is_empty()).then(|| message.into()),
        questions,
        can_skip: true,
    });
    let form = Form::new(json!({ "action": "cancel" }), move |answer| match answer {
        Answer::Skip => Some(declined.clone()),
        Answer::Replies(replies) => {
            let mut content = Map::new();
            for reply in replies {
                let name = reply.question.as_str();
                let field = fields.iter().find(|field| field.name == name)?;
                let mut chosen = reply.selected.iter().map(|option| option.as_str());
                let written = reply.written.as_ref().map(|text| text.as_str());
                let written = written.filter(|text| !text.is_empty());
                let value = match field.kind {
                    Kind::List => {
                        let chosen: Vec<_> = chosen.collect();
                        (!chosen.is_empty()).then(|| json!(chosen))
                    }
                    Kind::Flag => chosen.next().map(|option| json!(option == "true")),
                    Kind::Number => match written {
                        Some(text) => Some(json!(text.trim().parse::<f64>().ok()?)),
                        None => None,
                    },
                    Kind::Integer => match written {
                        Some(text) => Some(json!(text.trim().parse::<i64>().ok()?)),
                        None => None,
                    },
                    Kind::Text => chosen
                        .next()
                        .or(written.filter(|_| field.written.is_none()))
                        .map(Value::from),
                };
                if let Some(value) = value {
                    content.insert(name.to_owned(), value);
                }
                if let (Some(own), Some(text)) = (&field.written, written) {
                    content.insert(own.clone(), text.into());
                }
            }
            Some(json!({ "action": "accept", "content": content }))
        }
        Answer::Choice { .. } => None,
    });
    (form, kind)
}

/// The fields of a schema as questions. `None` when one of them cannot be
/// shown.
fn fields(agent: &dyn Agent, schema: &Value) -> Option<(Vec<Field>, Vec<Question>)> {
    let properties = schema.get("properties")?.as_object()?;
    let required = list(schema, "required");
    let mut fields = Vec::new();
    let mut questions = Vec::new();
    // The field that `name` takes own words for.
    let own = |name: &str| -> Option<&String> {
        let (other, _) = properties.get_key_value(agent.written_for(name)?)?;
        Some(other)
    };
    for (name, property) in properties {
        if own(name).is_some() {
            continue;
        }
        let written = properties
            .keys()
            .find(|other| own(other) == Some(name))
            .cloned();
        let items = property.get("items").unwrap_or(&Value::Null);
        let options = options(property)?;
        let kind = match string(property, "type")? {
            "string" => Kind::Text,
            "number" => Kind::Number,
            "integer" => Kind::Integer,
            "boolean" => Kind::Flag,
            "array" => Kind::List,
            _ => return None,
        };
        let options = match kind {
            Kind::List => self::options(items)?,
            Kind::Flag => vec![
                QuestionOption::new("true", "Yes"),
                QuestionOption::new("false", "No"),
            ],
            Kind::Number | Kind::Integer if !options.is_empty() => return None,
            _ => options,
        };
        if matches!(kind, Kind::List) && options.is_empty() {
            return None;
        }
        let title = string(property, "title").filter(|title| !title.is_empty());
        let description = string(property, "description").filter(|text| !text.is_empty());
        let text = description.or(title).unwrap_or(name);
        let mut question = Question::new(name.as_str(), text, options);
        question.header = title.filter(|title| *title != text).map(Text::from);
        question.multiple = matches!(kind, Kind::List);
        question.required = required.iter().any(|field| field.as_str() == Some(name));
        question.written = match kind {
            Kind::Number | Kind::Integer => Written::Number,
            Kind::Text if question.options.is_empty() || written.is_some() => Written::Text,
            Kind::List if written.is_some() => Written::Text,
            _ => Written::No,
        };
        questions.push(question);
        fields.push(Field {
            name: name.clone(),
            kind,
            written,
        });
    }
    Some((fields, questions))
}

/// The values that a property offers. `None` when they are of another kind
/// than text.
fn options(property: &Value) -> Option<Vec<QuestionOption>> {
    let titled = ["oneOf", "anyOf"]
        .iter()
        .find_map(|key| property.get(key)?.as_array());
    if let Some(titled) = titled {
        return titled
            .iter()
            .map(|option| {
                let value = string(option, "const")?;
                let label = string(option, "title").unwrap_or(value);
                let mut shown = QuestionOption::new(value, label);
                shown.description = string(option, "description").map(Text::from);
                Some(shown)
            })
            .collect();
    }
    let names = list(property, "enumNames");
    list(property, "enum")
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let value = value.as_str()?;
            let label = names.get(index).and_then(Value::as_str).unwrap_or(value);
            Some(QuestionOption::new(value, label))
        })
        .collect()
}
