//! What Codex asks the user, and the answers in its own form.
//!
//! An answer allows something only when the user chose that, and names only
//! what came with the request: a decision goes back as it was sent.

use serde_json::{json, Map, Value};

use super::content::{list, pretty, questions, string};
use crate::{
    Access, Answer, Choice, ChoiceId, Cover, Diff, Effect, FileChange, FilePath, Incomplete, Lasts,
    Permission, PlanApproval, Question, QuestionOption, Questions, Reply, Request, RequestKind,
    Subject, Text, Written,
};

const ALLOW: &str = "allow";
const REFUSE: &str = "refuse";

/// What an answer to a request that waits is made from.
pub(super) struct Asked {
    /// The conversation that asks, a subagent's own included.
    pub thread: String,
    /// The item it is about, by Codex's identifier.
    pub item: Option<String>,
    pub optional: bool,
    /// The choices that the user has, see [`Request::choices`].
    offered: Vec<ChoiceId>,
    form: Form,
}

enum Form {
    /// The decisions by the identifiers of their choices.
    Decision(Vec<(String, Value)>),
    /// Permissions that go back as they came when they are granted.
    Permissions(Value),
    /// Questions that Codex waits for.
    Input(Vec<Question>),
    /// Questions in a message; the answer is a message too.
    Message(Vec<Question>),
    /// The call of a server's tool, with what each choice keeps.
    ServerTool(Vec<(String, Option<Value>)>),
    /// A form of a server.
    Fields(Vec<(Question, Field)>),
    /// A plan. Nobody waits for the answer.
    Plan,
    Unknown,
}

#[derive(Clone, Copy)]
enum Field {
    Text,
    Integer,
    Number,
    Boolean,
    One,
    Several,
}

/// What an answer means for the engine.
pub(super) enum Response {
    Result(Value),
    /// Refuses a request that Made does not know.
    Error(&'static str),
    /// Goes to the agent as a message of the user.
    Replies(Vec<Reply>),
    /// Leave planning and carry the plan out.
    Implement,
    /// Stay in planning, perhaps with words about the plan.
    Plan(Option<Text>),
    Nothing,
}

/// A server's tool call that runs, which its request does not repeat.
pub(super) struct Call<'a> {
    pub server: &'a str,
    pub tool: &'a str,
    pub arguments: &'a Value,
}

/// Reads a request. `changes` finds the file changes of an item, and `calls`
/// are the tools of servers that run in the same conversation.
pub(super) fn read(
    method: &str,
    params: &Value,
    thread: &str,
    changes: impl Fn(&str) -> Vec<FileChange>,
    calls: &[Call<'_>],
) -> (Asked, RequestKind) {
    let asked = |form| Asked {
        thread: thread.to_owned(),
        item: string(params, "itemId").map(str::to_owned),
        optional: false,
        offered: Vec::new(),
        form,
    };
    match method {
        "item/commandExecution/requestApproval" => {
            let (choices, decisions) = decisions(params);
            let (subjects, incomplete) = command(params);
            let permission = Permission {
                subjects,
                reason: string(params, "reason").map(Text::from),
                incomplete,
                choices,
            };
            let form = Form::Decision(decisions);
            (asked(form), RequestKind::Permission(permission))
        }
        "item/fileChange/requestApproval" => {
            let changes = string(params, "itemId").map(changes).unwrap_or_default();
            let is_known = |change: &FileChange| change.diff != Diff::Unknown;
            let is_whole = !changes.is_empty() && changes.iter().all(is_known);
            let incomplete = (!is_whole).then_some(Incomplete::Missing);
            let mut subjects = vec![Subject::Changes(changes)];
            if let Some(root) = string(params, "grantRoot") {
                subjects.push(Subject::Files {
                    access: Access::Write,
                    paths: vec![root.into()],
                });
            }
            let (choices, decisions) = decisions(params);
            let permission = Permission {
                subjects,
                reason: string(params, "reason").map(Text::from),
                incomplete,
                choices,
            };
            let form = Form::Decision(decisions);
            (asked(form), RequestKind::Permission(permission))
        }
        "item/permissions/requestApproval" => {
            let wanted = params.get("permissions").cloned().unwrap_or_default();
            let mut subjects = Vec::new();
            permissions(&wanted, &mut subjects);
            let permission = Permission {
                incomplete: subjects.is_empty().then_some(Incomplete::Missing),
                subjects,
                reason: string(params, "reason").map(Text::from),
                choices: vec![
                    Choice::new(ALLOW, Effect::Allow, Lasts::Once),
                    Choice::new(REFUSE, Effect::Refuse, Lasts::Once),
                ],
            };
            let form = Form::Permissions(wanted);
            (asked(form), RequestKind::Permission(permission))
        }
        "item/tool/requestUserInput" => {
            let questions: Vec<_> = list(params, "questions").iter().map(question).collect();
            let mut asked = asked(Form::Input(questions.clone()));
            asked.optional = params.get("isBlocking") == Some(&Value::Bool(false));
            let kind = RequestKind::Questions(Questions {
                text: None,
                questions,
                can_skip: true,
            });
            (asked, kind)
        }
        "mcpServer/elicitation/request" => server(params, &asked, calls)
            .unwrap_or_else(|| unknown(asked(Form::Unknown), "Request of a server")),
        _ => unknown(asked(Form::Unknown), method),
    }
}

/// A request over the limit of one message can only be refused.
pub(super) fn too_large(method: &str, thread: &str, item: Option<String>) -> (Asked, RequestKind) {
    let asked = |form| Asked {
        thread: thread.to_owned(),
        item,
        optional: false,
        offered: Vec::new(),
        form,
    };
    let form = match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            Form::Decision(vec![(REFUSE.to_owned(), "decline".into())])
        }
        "item/permissions/requestApproval" => Form::Permissions(Value::Null),
        _ => return unknown(asked(Form::Unknown), method),
    };
    let permission = Permission {
        subjects: Vec::new(),
        reason: None,
        incomplete: Some(Incomplete::TooLarge),
        choices: vec![Choice::new(REFUSE, Effect::Refuse, Lasts::Once)],
    };
    (asked(form), RequestKind::Permission(permission))
}

fn unknown(asked: Asked, name: &str) -> (Asked, RequestKind) {
    let kind = RequestKind::Unknown {
        name: name.into(),
        choices: vec![Choice::new(REFUSE, Effect::Refuse, Lasts::Once)],
    };
    (asked, kind)
}

/// The questions that came with a message.
pub(super) fn message(thread: &str, item: &str, message: &Value) -> (Asked, RequestKind) {
    let questions = questions(message);
    let asked = Asked {
        thread: thread.to_owned(),
        item: Some(item.to_owned()),
        optional: true,
        offered: Vec::new(),
        form: Form::Message(questions.clone()),
    };
    let kind = RequestKind::Questions(Questions {
        text: None,
        questions,
        can_skip: true,
    });
    (asked, kind)
}

/// A plan that was written in planning mode. Codex leaves the question what
/// comes next to its interface.
pub(super) fn plan(
    thread: &str,
    item: &str,
    text: Text,
    skips_approvals: bool,
) -> (Asked, RequestKind) {
    let mut implement = Choice::new(ALLOW, Effect::Allow, Lasts::Conversation);
    implement.covers.push(Cover::Mode {
        name: "Default".into(),
        skips_approvals,
    });
    let mut stay = Choice::new(REFUSE, Effect::Refuse, Lasts::Once);
    stay.takes_reason = true;
    let asked = Asked {
        thread: thread.to_owned(),
        item: Some(item.to_owned()),
        optional: true,
        offered: Vec::new(),
        form: Form::Plan,
    };
    let kind = RequestKind::Plan(PlanApproval {
        incomplete: text.trim().is_empty().then_some(Incomplete::Missing),
        text,
        choices: vec![implement, stay],
    });
    (asked, kind)
}

/// The decisions that came with a request. Refusing so that the answer goes
/// on is always possible, although Codex does not always list it.
fn decisions(params: &Value) -> (Vec<Choice>, Vec<(String, Value)>) {
    let sent: Vec<Value> = match params.get("availableDecisions") {
        Some(Value::Array(sent)) => sent.clone(),
        _ => vec!["accept".into()],
    };
    let mut choices = Vec::new();
    let mut decisions = Vec::new();
    for (index, decision) in sent.iter().enumerate() {
        if let Some((id, choice)) = decided(index, decision) {
            decisions.push((id, decision.clone()));
            choices.push(choice);
        }
    }
    if !decisions.iter().any(|(id, _)| id == REFUSE) {
        decisions.push((REFUSE.to_owned(), "decline".into()));
        let at = choices
            .iter()
            .position(|choice| choice.effect == Effect::RefuseAndStop)
            .unwrap_or(choices.len());
        choices.insert(at, Choice::new(REFUSE, Effect::Refuse, Lasts::Once));
    }
    (choices, decisions)
}

fn decided(index: usize, decision: &Value) -> Option<(String, Choice)> {
    let make = |id: &str, effect, lasts| Some((id.to_owned(), Choice::new(id, effect, lasts)));
    match decision {
        Value::String(name) => match name.as_str() {
            "accept" => make(ALLOW, Effect::Allow, Lasts::Once),
            "acceptForSession" => make("session", Effect::Allow, Lasts::Conversation),
            "decline" => make(REFUSE, Effect::Refuse, Lasts::Once),
            "cancel" => make("cancel", Effect::RefuseAndStop, Lasts::Once),
            _ => None,
        },
        Value::Object(_) => {
            let id = format!("decision-{index}");
            if let Some(rule) = decision
                .get("acceptWithExecpolicyAmendment")
                .map(|rule| list(rule, "execpolicy_amendment"))
            {
                let words: Option<Vec<_>> = rule.iter().map(Value::as_str).collect();
                let words = words.filter(|words| !words.is_empty())?;
                let mut choice = Choice::new(id.as_str(), Effect::Allow, Lasts::Always);
                let words: Vec<_> = words.iter().map(|word| quoted(word)).collect();
                choice.covers.push(Cover::Rule(words.join(" ").into()));
                choice.stored = Some("your Codex rules".into());
                return Some((id, choice));
            }
            let rule = decision
                .get("applyNetworkPolicyAmendment")?
                .get("network_policy_amendment")?;
            let effect = match string(rule, "action")? {
                "allow" => Effect::Allow,
                "deny" => Effect::Refuse,
                _ => return None,
            };
            let mut choice = Choice::new(id.as_str(), effect, Lasts::Always);
            choice
                .covers
                .push(Cover::Host(string(rule, "host")?.into()));
            choice.stored = Some("your Codex rules".into());
            Some((id, choice))
        }
        _ => None,
    }
}

/// A word of a rule so that its end can be seen.
fn quoted(word: &str) -> String {
    if word.is_empty() || word.contains(|c: char| c.is_whitespace() || c == '"') {
        format!("{word:?}")
    } else {
        word.to_owned()
    }
}

fn command(params: &Value) -> (Vec<Subject>, Option<Incomplete>) {
    let mut subjects = Vec::new();
    let directory = string(params, "cwd").map(FilePath::from);
    let is_input = string(params, "kind") == Some("writeStdin");
    let sent = params.get("command").filter(|command| !command.is_null());
    let command = sent
        .and_then(Value::as_str)
        // What is written to a running command may be an empty line.
        .filter(|command| !command.is_empty() && (is_input || !command.trim().is_empty()));
    let mut lacks = sent.is_some() && command.is_none();
    if let Some(command) = command {
        subjects.push(if is_input {
            Subject::Other {
                label: "Input for a running command",
                content: command.into(),
            }
        } else {
            Subject::Command {
                command: command.into(),
                directory,
            }
        });
    }
    if let Some(network) = params
        .get("networkApprovalContext")
        .filter(|network| network.is_object())
    {
        let host = string(network, "host").unwrap_or_default();
        lacks |= host.trim().is_empty();
        let address = match string(network, "protocol") {
            Some(protocol) => format!("{protocol}://{host}"),
            None => host.to_owned(),
        };
        subjects.push(Subject::Address(address.into()));
    }
    let incomplete = (lacks || subjects.is_empty()).then_some(Incomplete::Missing);
    if let Some(more) = params.get("additionalPermissions") {
        permissions(more, &mut subjects);
    }
    (subjects, incomplete)
}

/// What a profile of permissions allows. What is not understood is shown as
/// it came.
fn permissions(profile: &Value, subjects: &mut Vec<Subject>) {
    let mut rest = profile.as_object().cloned().unwrap_or_default();
    let is_set = |value: &Value| {
        !value.is_null()
            && value.as_array().is_none_or(|list| !list.is_empty())
            && value.as_object().is_none_or(|fields| !fields.is_empty())
    };
    if let Some(Value::Object(mut files)) = rest.remove("fileSystem") {
        for (key, access) in [("read", Access::Read), ("write", Access::Write)] {
            let paths: Option<Vec<FilePath>> = files
                .get(key)
                .and_then(Value::as_array)
                .map(|paths| paths.iter().map(|path| path.as_str().map(FilePath::from)))
                .and_then(Iterator::collect);
            if let Some(paths) = paths {
                files.remove(key);
                if !paths.is_empty() {
                    subjects.push(Subject::Files { access, paths });
                }
            }
        }
        files.retain(|_, value| is_set(value));
        // The entries repeat the paths where Codex sends both.
        if !files.is_empty() {
            subjects.push(Subject::Other {
                label: "Access to files",
                content: pretty(&Value::Object(files)),
            });
        }
    }
    if let Some(network) = rest.remove("network").filter(is_set) {
        let only_enabled = network == json!({ "enabled": true });
        subjects.push(Subject::Other {
            label: "Internet access",
            content: if only_enabled {
                "All addresses".into()
            } else {
                pretty(&network)
            },
        });
    }
    rest.retain(|_, value| is_set(value));
    if !rest.is_empty() {
        subjects.push(Subject::Other {
            label: "Further permissions",
            content: pretty(&Value::Object(rest)),
        });
    }
}

fn question(asked: &Value) -> Question {
    let options: Vec<_> = list(asked, "options")
        .iter()
        .enumerate()
        .map(|(index, option)| {
            let label = string(option, "label").unwrap_or_default();
            let mut read = QuestionOption::new(index.to_string(), label);
            read.description = string(option, "description")
                .filter(|text| !text.is_empty())
                .map(Text::from);
            read
        })
        .collect();
    let is = |key| asked.get(key) == Some(&Value::Bool(true));
    let mut question = Question::new(
        string(asked, "id").unwrap_or_default(),
        string(asked, "question").unwrap_or_default(),
        options,
    );
    question.header = string(asked, "header")
        .filter(|text| !text.is_empty())
        .map(Text::from);
    question.written = if is("isSecret") {
        Written::Secret
    } else if is("isOther") || question.options.is_empty() {
        Written::Text
    } else {
        Written::No
    };
    question.required = false;
    question
}

/// What a server asks: to run one of its tools, or a form.
fn server(
    params: &Value,
    asked: &impl Fn(Form) -> Asked,
    calls: &[Call<'_>],
) -> Option<(Asked, RequestKind)> {
    let words = string(params, "message").unwrap_or_default();
    let about = params.get("_meta").unwrap_or(&Value::Null);
    let schema = params.get("requestedSchema").unwrap_or(&Value::Null);
    let has_fields = schema
        .get("properties")
        .and_then(Value::as_object)
        .is_some_and(|fields| !fields.is_empty());
    match string(about, "codex_approval_kind") {
        Some("mcp_tool_call") if !has_fields => {}
        Some(_) => return None,
        None if string(params, "mode") == Some("form") => return form(words, schema, asked),
        None => return None,
    }

    let server = string(params, "serverName").unwrap_or_default();
    let mut running = calls.iter().filter(|call| call.server == server);
    let call = running.next().filter(|_| running.next().is_none());
    let input = about
        .get("tool_params")
        .filter(|input| !input.is_null())
        .or(call.map(|call| call.arguments));
    let title = string(about, "tool_title").or(call.map(|call| call.tool));
    let mut choices = vec![Choice::new(ALLOW, Effect::Allow, Lasts::Once)];
    let mut kept = vec![(ALLOW.to_owned(), None)];
    let persist = about.get("persist").unwrap_or(&Value::Null);
    for (name, lasts) in [("session", Lasts::Conversation), ("always", Lasts::Always)] {
        let offered = persist.as_str() == Some(name)
            || list(about, "persist")
                .iter()
                .any(|value| value.as_str() == Some(name));
        if offered {
            let mut choice = Choice::new(name, Effect::Allow, lasts);
            choice.covers.push(Cover::Rule(
                format!("{server}: {}", title.unwrap_or("this tool")).into(),
            ));
            if lasts == Lasts::Always {
                choice.stored = Some("your Codex settings".into());
            }
            choices.push(choice);
            kept.push((name.to_owned(), Some(json!({ "persist": name }))));
        }
    }
    choices.push(Choice::new(REFUSE, Effect::Refuse, Lasts::Once));
    let permission = Permission {
        subjects: vec![Subject::Tool {
            name: match title {
                Some(title) => format!("{server}: {title}").into(),
                None => server.into(),
            },
            input: input.map(pretty).unwrap_or_default(),
        }],
        reason: Some(words.into()),
        // The words name the tool where nothing else does.
        incomplete: (input.is_none() || title.is_none() && words.trim().is_empty())
            .then_some(Incomplete::Missing),
        choices,
    };
    let asked = asked(Form::ServerTool(kept));
    Some((asked, RequestKind::Permission(permission)))
}

fn form(
    words: &str,
    schema: &Value,
    asked: &impl Fn(Form) -> Asked,
) -> Option<(Asked, RequestKind)> {
    let properties = schema.get("properties")?.as_object()?;
    let required = list(schema, "required");
    let mut fields = Vec::new();
    for (name, about) in properties {
        let mut field = field(name, about)?;
        field.0.required = required.iter().any(|known| known == name);
        fields.push(field);
    }
    let kind = RequestKind::Questions(Questions {
        text: Some(words.into()),
        questions: fields
            .iter()
            .map(|(question, _)| question.clone())
            .collect(),
        can_skip: true,
    });
    Some((asked(Form::Fields(fields)), kind))
}

fn field(name: &str, about: &Value) -> Option<(Question, Field)> {
    let titled = |choices: &[Value]| -> Option<Vec<QuestionOption>> {
        choices
            .iter()
            .map(|choice| {
                let value = string(choice, "const")?;
                let title = string(choice, "title").unwrap_or(value);
                Some(QuestionOption::new(value, title))
            })
            .collect()
    };
    let plain = |choices: &[Value], names: &[Value]| -> Option<Vec<QuestionOption>> {
        choices
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let value = value.as_str()?;
                let title = names.get(index).and_then(Value::as_str).unwrap_or(value);
                Some(QuestionOption::new(value, title))
            })
            .collect()
    };
    let choices = |about: &Value| {
        let one = list(about, "oneOf");
        let any = list(about, "anyOf");
        if one.is_empty() && any.is_empty() {
            plain(list(about, "enum"), list(about, "enumNames"))
        } else {
            titled(if one.is_empty() { any } else { one })
        }
    };
    let (options, field) = match string(about, "type")? {
        "string" => {
            let options = choices(about)?;
            let kind = if options.is_empty() {
                Field::Text
            } else {
                Field::One
            };
            (options, kind)
        }
        "integer" => (Vec::new(), Field::Integer),
        "number" => (Vec::new(), Field::Number),
        "boolean" => (
            vec![
                QuestionOption::new("true", "Yes"),
                QuestionOption::new("false", "No"),
            ],
            Field::Boolean,
        ),
        "array" => (choices(about.get("items")?)?, Field::Several),
        _ => return None,
    };
    let title = string(about, "title");
    let description = string(about, "description");
    let mut question = Question::new(name, description.or(title).unwrap_or(name), options);
    question.header = title.filter(|_| description.is_some()).map(Text::from);
    question.multiple = matches!(field, Field::Several);
    question.written = match field {
        Field::Text => Written::Text,
        Field::Integer | Field::Number => Written::Number,
        _ => Written::No,
    };
    Some((question, field))
}

/// The content of a form. `None` for a number that is none.
fn filled(fields: &[(Question, Field)], replies: &[Reply]) -> Option<Value> {
    let mut content = Map::new();
    for reply in replies {
        let (_, field) = fields
            .iter()
            .find(|(question, _)| question.id == reply.question)?;
        let written = reply.written.as_ref().map(|text| text.as_str());
        let chosen = reply.selected.first().map(|option| option.as_str());
        let value = match field {
            Field::Text => written.map(Value::from),
            Field::Integer => match written.map(str::trim).filter(|text| !text.is_empty()) {
                Some(text) => Some(text.parse::<i64>().ok()?.into()),
                None => None,
            },
            Field::Number => match written.map(str::trim).filter(|text| !text.is_empty()) {
                Some(text) => Some(serde_json::Number::from_f64(text.parse().ok()?)?.into()),
                None => None,
            },
            Field::Boolean => chosen.map(|chosen| (chosen == "true").into()),
            Field::One => chosen.map(Value::from),
            Field::Several => Some(
                reply
                    .selected
                    .iter()
                    .map(|option| option.as_str())
                    .collect(),
            ),
        };
        if let Some(value) = value {
            content.insert(reply.question.as_str().to_owned(), value);
        }
    }
    Some(Value::Object(content))
}

impl Asked {
    /// Notes what the user can choose.
    pub(super) fn offer(&mut self, request: &Request) {
        self.offered = request.choices().map(|choice| choice.id.clone()).collect();
    }

    /// The questions, for the item that shows them.
    pub(super) fn questions(&self) -> Option<&[Question]> {
        match &self.form {
            Form::Input(questions) | Form::Message(questions) => Some(questions),
            _ => None,
        }
    }

    /// `None` for an answer that the request does not offer.
    pub(super) fn respond(&self, answer: &Answer) -> Option<Response> {
        let chosen = match answer {
            Answer::Choice { choice, .. } => {
                if !self.offered.contains(choice) {
                    return None;
                }
                Some(choice.as_str())
            }
            Answer::Replies(_) | Answer::Skip => None,
        };
        Some(match (&self.form, answer) {
            (Form::Decision(decisions), _) => {
                let (_, decision) = decisions
                    .iter()
                    .find(|(id, _)| Some(id.as_str()) == chosen)?;
                Response::Result(json!({ "decision": decision }))
            }
            (Form::Permissions(wanted), _) => {
                let granted = match chosen? {
                    ALLOW => wanted.clone(),
                    _ => json!({}),
                };
                Response::Result(json!({ "permissions": granted, "scope": "turn" }))
            }
            (Form::Input(questions), Answer::Replies(replies)) => {
                Response::Result(input(questions, replies))
            }
            (Form::Input(_), Answer::Skip) => Response::Result(json!({ "answers": {} })),
            (Form::Message(_), Answer::Replies(replies)) => Response::Replies(replies.clone()),
            (Form::Message(_), Answer::Skip) => Response::Nothing,
            (Form::ServerTool(kept), _) => {
                match kept.iter().find(|(id, _)| Some(id.as_str()) == chosen) {
                    Some((_, kept)) => {
                        let mut result = json!({ "action": "accept", "content": {} });
                        if let Some(kept) = kept {
                            result["_meta"] = kept.clone();
                        }
                        Response::Result(result)
                    }
                    None if chosen? == REFUSE => Response::Result(json!({ "action": "decline" })),
                    None => return None,
                }
            }
            (Form::Fields(fields), Answer::Replies(replies)) => {
                Response::Result(json!({ "action": "accept", "content": filled(fields, replies)? }))
            }
            (Form::Fields(_), Answer::Skip) => Response::Result(json!({ "action": "decline" })),
            (Form::Plan, Answer::Choice { reason, .. }) => match chosen? {
                ALLOW => Response::Implement,
                _ => Response::Plan(reason.clone().filter(|text| !text.trim().is_empty())),
            },
            (Form::Unknown, _) if chosen? == REFUSE => {
                Response::Error("Made does not support this request.")
            }
            _ => return None,
        })
    }
}

fn input(questions: &[Question], replies: &[Reply]) -> Value {
    let mut answers = Map::new();
    for reply in replies {
        let Some(question) = questions
            .iter()
            .find(|question| question.id == reply.question)
        else {
            continue;
        };
        let words: Vec<&str> = question
            .options
            .iter()
            .filter(|option| reply.selected.contains(&option.id))
            .map(|option| option.label.as_str())
            .chain(reply.written.as_ref().map(|text| text.as_str()))
            .filter(|text| !text.is_empty())
            .collect();
        if !words.is_empty() {
            answers.insert(
                reply.question.as_str().to_owned(),
                json!({ "answers": words }),
            );
        }
    }
    json!({ "answers": answers })
}
