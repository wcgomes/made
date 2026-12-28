//! Codex's items as the conversation's, the same for those that arrive and
//! those that are stored.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use base64::prelude::{Engine as _, BASE64_STANDARD};
use serde_json::{json, Value};

use crate::{
    AnswerText, ChatError, Diff, FileChange, FileChangeKind, FilePath, Image, ImageLimits,
    ImageSource, Item, ItemId, ItemKind, ItemState, Notice, NoticeKind, Output, Plan, PlanStep,
    Question, QuestionOption, QuestionRecord, Reason, Reply, StepState, TaskId, Text, Thinking,
    Tool, ToolUse, Unknown, UserMessage, Written,
};

/// A message returns with its images, so they stay below the limit of one.
pub(super) const IMAGES: ImageLimits = ImageLimits {
    bytes: 4_500_000,
    per_prompt: 8,
    media_types: &["image/png", "image/jpeg", "image/gif", "image/webp"],
};

/// Begins the identifier of a message that answers a question, followed by
/// the question's own.
pub(super) const REPLY: &str = "made-reply-";

pub(super) fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

pub(super) fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub(super) fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

pub(super) fn pretty(value: &Value) -> Text {
    match value {
        Value::String(text) => text.as_str().into(),
        _ => serde_json::to_string_pretty(value)
            .unwrap_or_default()
            .into(),
    }
}

fn text(value: &Value, key: &str) -> Text {
    string(value, key).unwrap_or_default().into()
}

/// The list that items of a thread belong to.
#[derive(Clone)]
pub(super) struct Place {
    /// `None` for the main conversation.
    pub task: Option<TaskId>,
    /// Codex's identifier of a subagent's conversation. Each numbers its
    /// items on its own, so theirs are told apart by it.
    pub thread: Option<String>,
}

impl Place {
    pub(super) fn id(&self, raw: &str) -> ItemId {
        match &self.thread {
            Some(thread) => format!("{thread}:{raw}").into(),
            None => raw.into(),
        }
    }

    pub(super) fn item(&self, raw: &str, kind: ItemKind, state: ItemState) -> Item {
        let item = Item::new(self.id(raw), kind, state);
        match &self.task {
            Some(task) => item.of(task.clone()),
            None => item,
        }
    }
}

/// Reads an item. `None` for one that says nothing to the user.
pub(super) fn item(value: &Value, place: &Place) -> Option<Item> {
    let (kind, state) = kind(value)?;
    Some(place.item(string(value, "id")?, kind, state))
}

fn kind(value: &Value) -> Option<(ItemKind, ItemState)> {
    let done = ItemState::Done;
    let name = string(value, "type").unwrap_or_default();
    Some(match name {
        "userMessage" => (ItemKind::User(user(value)), done),
        "agentMessage" => {
            let questions = questions(value);
            if questions.is_empty() {
                let answer = AnswerText {
                    text: text(value, "text"),
                    images: Vec::new(),
                };
                (ItemKind::Answer(answer), done)
            } else {
                let record = QuestionRecord {
                    questions,
                    ..QuestionRecord::default()
                };
                (ItemKind::Question(record), done)
            }
        }
        "reasoning" => (
            ItemKind::Thinking(Thinking {
                text: thought(value),
            }),
            done,
        ),
        "plan" => {
            let plan = Plan {
                text: text(value, "text"),
                steps: Vec::new(),
            };
            (ItemKind::Plan(plan), done)
        }
        "commandExecution" => tool(command(value), value),
        "fileChange" => tool(edit(value), value),
        "mcpToolCall" => tool(server_tool(value), value),
        "dynamicToolCall" => {
            let mut call = Tool::new(ToolUse::Other(text(value, "tool")));
            call.input = value.get("arguments").map(pretty);
            put_content(&mut call, list(value, "contentItems"));
            tool(call, value)
        }
        "functionCallOutput" => {
            let mut call = Tool::new(ToolUse::Other(text(value, "name")));
            match value.get("output") {
                Some(Value::String(output)) => call.output = Output::from(output.as_str()),
                Some(output) => {
                    put_content(&mut call, output.as_array().map_or(&[], Vec::as_slice));
                }
                None => {}
            }
            (ItemKind::Tool(Box::new(call)), done)
        }
        "webSearch" => {
            let action = value.get("action").unwrap_or(&Value::Null);
            let what = match (string(action, "type"), string(action, "url")) {
                (Some("openPage" | "findInPage"), Some(url)) => ToolUse::Fetch(url.into()),
                _ => ToolUse::WebSearch(
                    string(value, "query")
                        .filter(|query| !query.is_empty())
                        .or_else(|| string(action, "query"))
                        .unwrap_or_default()
                        .into(),
                ),
            };
            (ItemKind::Tool(Box::new(Tool::new(what))), done)
        }
        "imageView" => {
            let path = FilePath::from(string(value, "path")?);
            let mut view = Tool::new(ToolUse::Read(path.clone()));
            view.images.push(Image {
                source: ImageSource::File(path),
                name: None,
            });
            (ItemKind::Tool(Box::new(view)), done)
        }
        "imageGeneration" => tool(picture(value), value),
        "collabAgentToolCall" => tool(delegation(value), value),
        "enteredReviewMode" => {
            let review = string(value, "review").unwrap_or_default();
            let text = format!("Review started: {review}");
            (notice(NoticeKind::Information, text), done)
        }
        "exitedReviewMode" => {
            let answer = AnswerText {
                text: text(value, "review"),
                images: Vec::new(),
            };
            (ItemKind::Answer(answer), done)
        }
        "contextCompaction" => (
            notice(NoticeKind::Compaction, "Conversation compacted"),
            done,
        ),
        "hookPrompt" => {
            let words: Vec<_> = list(value, "fragments")
                .iter()
                .filter_map(|fragment| string(fragment, "text"))
                .collect();
            (notice(NoticeKind::Information, words.join("\n")), done)
        }
        // Subagents are tasks, see the engine. Waiting shows as working.
        "subAgentActivity" => {
            if string(value, "kind") != Some("started") {
                return None;
            }
            let name = agent_name(string(value, "agentPath").unwrap_or_default());
            let mut call = Tool::new(ToolUse::Delegate(name.into()));
            call.task = string(value, "agentThreadId").map(TaskId::from);
            (ItemKind::Tool(Box::new(call)), done)
        }
        "sleep" => return None,
        _ => (ItemKind::Unknown(Unknown { name: name.into() }), done),
    })
}

/// The last part of the path that names a subagent among the others.
pub(super) fn agent_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub(super) fn notice(kind: NoticeKind, text: impl Into<Text>) -> ItemKind {
    ItemKind::Notice(Notice {
        kind,
        text: text.into(),
    })
}

fn tool(call: Tool, value: &Value) -> (ItemKind, ItemState) {
    let state = match string(value, "status").unwrap_or_default() {
        "inProgress" | "in_progress" | "generating" => ItemState::Running,
        "failed" => ItemState::Failed,
        "declined" => ItemState::Refused,
        "interrupted" => ItemState::Interrupted,
        _ => ItemState::Done,
    };
    (ItemKind::Tool(Box::new(call)), state)
}

fn user(value: &Value) -> UserMessage {
    let mut message = UserMessage::default();
    let mut words = Vec::new();
    for part in list(value, "content") {
        let image = |source| Image { source, name: None };
        match string(part, "type").unwrap_or_default() {
            "text" => words.push(string(part, "text").unwrap_or_default()),
            "image" => {
                let source = string(part, "url").map_or(ImageSource::Missing, address);
                message.images.push(image(source));
            }
            "localImage" => {
                let source = string(part, "path").map(|path| ImageSource::File(path.into()));
                message
                    .images
                    .push(image(source.unwrap_or(ImageSource::Missing)));
            }
            "skill" if message.command.is_none() => {
                message.command = string(part, "name").map(Into::into);
            }
            _ => {}
        }
    }
    let mut text = words.join("\n");
    if let Some(command) = &message.command {
        if let Some(rest) = text.strip_prefix(&format!("${}", command.as_str())) {
            text = rest.trim_start().to_owned();
        }
    }
    message.text = text.into();
    message
}

/// The image that an address stands for.
fn address(url: &str) -> ImageSource {
    let Some(data) = url.strip_prefix("data:") else {
        return if url.starts_with("http://") || url.starts_with("https://") {
            ImageSource::Remote(url.into())
        } else {
            ImageSource::Missing
        };
    };
    let decoded = data.split_once(";base64,").and_then(|(media_type, data)| {
        let bytes = BASE64_STANDARD.decode(data).ok()?;
        Some((media_type, bytes))
    });
    match decoded {
        Some((media_type, bytes)) => ImageSource::Data {
            media_type: media_type.into(),
            bytes: bytes.into(),
        },
        None => ImageSource::Missing,
    }
}

fn thought(value: &Value) -> Text {
    let joined = |key| {
        let parts: Vec<_> = list(value, key).iter().filter_map(Value::as_str).collect();
        parts.join("\n\n")
    };
    let summary = joined("summary");
    if summary.is_empty() {
        joined("content").into()
    } else {
        summary.into()
    }
}

fn command(value: &Value) -> Tool {
    let whole = string(value, "command").unwrap_or_default();
    let directory = string(value, "cwd").map(PathBuf::from);
    let within = |path: &str| -> FilePath {
        match &directory {
            Some(directory) => directory.join(path).into(),
            None => path.into(),
        }
    };
    let place = |action: &Value| string(action, "path").map(within);
    let here = || directory.clone().map(FilePath::from);
    let mut plain = whole;
    let mut what = None;
    // Several steps are told by the command itself.
    if let [action] = list(value, "commandActions") {
        plain = string(action, "command").unwrap_or(whole);
        what = match string(action, "type").unwrap_or_default() {
            "read" => place(action).map(ToolUse::Read),
            "listFiles" => place(action).or_else(here).map(ToolUse::List),
            "search" => string(action, "query").map(|pattern| ToolUse::Search {
                pattern: pattern.into(),
                place: place(action),
            }),
            _ => None,
        };
    }
    let says_all = what.is_none() && plain == whole;
    let mut call = Tool::new(what.unwrap_or_else(|| ToolUse::Command {
        command: plain.into(),
        directory: here(),
    }));
    call.input = (!says_all).then(|| whole.into());
    call.output = Output::from(string(value, "aggregatedOutput").unwrap_or_default());
    call.exit_code = value
        .get("exitCode")
        .and_then(Value::as_i64)
        .and_then(|code| i32::try_from(code).ok());
    if string(value, "status") == Some("failed") {
        call.error = Some(match call.exit_code {
            Some(code) => format!("The command ended with code {code}.").into(),
            None => "The command failed.".into(),
        });
    }
    call
}

/// The changes of an item, complete as Codex sent them. One without a path or
/// a diff stays, as unknown, so that nobody allows it unseen.
pub(super) fn changes(value: &Value) -> Vec<FileChange> {
    list(value, "changes")
        .iter()
        .map(|change| {
            let named = string(change, "path").filter(|path| !path.is_empty());
            let path = named.unwrap_or_default();
            let sent = string(change, "diff");
            let diff = sent.unwrap_or_default();
            let about = change.get("kind").unwrap_or(&Value::Null);
            let mut read = match string(about, "type").unwrap_or_default() {
                // The whole file, not a diff.
                "add" => FileChange {
                    path: path.into(),
                    kind: FileChangeKind::Added,
                    diff: Diff::Texts {
                        before: Text::default(),
                        after: diff.into(),
                    },
                },
                "delete" => FileChange {
                    path: path.into(),
                    kind: FileChangeKind::Deleted,
                    diff: Diff::Texts {
                        before: diff.into(),
                        after: Text::default(),
                    },
                },
                _ => match string(about, "move_path") {
                    Some(to) => FileChange {
                        path: to.into(),
                        kind: FileChangeKind::Moved { from: path.into() },
                        diff: Diff::Patch(
                            diff.strip_suffix(&format!("\n\nMoved to: {to}"))
                                .unwrap_or(diff)
                                .into(),
                        ),
                    },
                    None => FileChange {
                        path: path.into(),
                        kind: FileChangeKind::Modified,
                        diff: if diff.is_empty() {
                            Diff::Unknown
                        } else {
                            Diff::Patch(diff.into())
                        },
                    },
                },
            };
            if named.is_none() || sent.is_none() {
                read.diff = Diff::Unknown;
            }
            read
        })
        .collect()
}

fn edit(value: &Value) -> Tool {
    let changes = changes(value);
    let paths = changes.iter().map(|change| change.path.clone()).collect();
    let mut call = Tool::new(ToolUse::Edit(paths));
    call.changes = changes;
    if string(value, "status") == Some("failed") {
        call.error = Some("The change could not be made.".into());
    }
    call
}

fn server_tool(value: &Value) -> Tool {
    let part = |key| string(value, key).unwrap_or_default();
    let name = format!("{}: {}", part("server"), part("tool"));
    let mut call = Tool::new(ToolUse::Other(name.into()));
    call.input = value
        .get("arguments")
        .filter(|arguments| !arguments.is_null())
        .map(pretty);
    if let Some(result) = value.get("result") {
        put_content(&mut call, list(result, "content"));
    }
    call.error = value
        .get("error")
        .and_then(|error| string(error, "message"))
        .map(Text::from);
    call
}

/// Texts and images that a tool gave back.
fn put_content(call: &mut Tool, content: &[Value]) {
    let mut words = Vec::new();
    for part in content {
        let source = match string(part, "type").unwrap_or_default() {
            "text" | "inputText" | "input_text" => {
                words.push(string(part, "text").unwrap_or_default().to_owned());
                continue;
            }
            "image" => {
                let bytes = string(part, "data").and_then(|data| BASE64_STANDARD.decode(data).ok());
                bytes.map_or(ImageSource::Missing, |bytes| ImageSource::Data {
                    media_type: text(part, "mimeType"),
                    bytes: bytes.into(),
                })
            }
            "inputImage" | "input_image" => string(part, "imageUrl")
                .or_else(|| string(part, "image_url"))
                .map_or(ImageSource::Missing, address),
            _ => {
                words.push(pretty(part).into_string());
                continue;
            }
        };
        call.images.push(Image { source, name: None });
    }
    call.output = Output::from(words.join("\n").as_str());
}

fn picture(value: &Value) -> Tool {
    let mut call = Tool::new(ToolUse::Other("Image generation".into()));
    call.input = string(value, "revisedPrompt").map(Text::from);
    let bytes = string(value, "result")
        .filter(|data| !data.is_empty())
        .and_then(|data| BASE64_STANDARD.decode(data).ok());
    let source = match (bytes, string(value, "savedPath")) {
        (_, Some(path)) => Some(ImageSource::File(path.into())),
        (Some(bytes), None) => Some(ImageSource::Data {
            media_type: media_type_of(&bytes).unwrap_or("image/png").into(),
            bytes: bytes.into(),
        }),
        (None, None) => {
            let named = value.get("fileId").or_else(|| value.get("imageRef"));
            named.map(|_| ImageSource::Missing)
        }
    };
    call.images
        .extend(source.map(|source| Image { source, name: None }));
    call.error = value
        .get("failure")
        .filter(|failure| !failure.is_null())
        .map(|failure| string(failure, "message").map_or_else(|| pretty(failure), Text::from));
    call
}

fn delegation(value: &Value) -> Tool {
    let name = string(value, "tool").unwrap_or_default();
    let prompt = string(value, "prompt");
    if name == "spawnAgent" {
        let mut call = Tool::new(ToolUse::Delegate(prompt.unwrap_or_default().into()));
        call.task = list(value, "receiverThreadIds")
            .first()
            .and_then(Value::as_str)
            .map(TaskId::from);
        return call;
    }
    let mut call = Tool::new(ToolUse::Other(
        match name {
            "sendInput" | "sendMessage" => "Message to a subagent",
            "followupTask" => "Further task for a subagent",
            "resumeAgent" => "Resume a subagent",
            "wait" => "Wait for subagents",
            "closeAgent" => "Close a subagent",
            "interruptAgent" => "Stop a subagent",
            "listAgents" => "List subagents",
            other => other,
        }
        .into(),
    ));
    call.input = prompt.map(Text::from);
    call
}

/// The questions that came with a message of the agent. Nothing waits for the
/// answers, which are ordinary text.
pub(super) fn questions(value: &Value) -> Vec<Question> {
    let asked = list(value, "questions");
    asked
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let options = list(question, "options")
                .iter()
                .filter_map(Value::as_str)
                .enumerate()
                .map(|(index, label)| QuestionOption::new(index.to_string(), label))
                .collect();
            let title = string(question, "title").unwrap_or_default();
            let mut read = Question::new(index.to_string(), title, options);
            read.written = Written::Text;
            read.required = asked.len() == 1;
            read
        })
        .collect()
}

/// What was replied to one question, in words.
fn replied(question: &Question, reply: &Reply) -> Option<String> {
    let chosen = question
        .options
        .iter()
        .filter(|option| reply.selected.contains(&option.id))
        .map(|option| option.label.as_str());
    let written = reply.written.as_ref().map(|text| text.as_str().trim());
    let words: Vec<_> = chosen
        .chain(written)
        .filter(|text| !text.is_empty())
        .collect();
    (!words.is_empty()).then(|| words.join("\n"))
}

/// The message that answers `questions`: the answer alone for a single one,
/// else a line for each. `None` when all were left open.
pub(super) fn reply_text(questions: &[Question], replies: &[Reply]) -> Option<String> {
    let lines: Vec<_> = questions
        .iter()
        .filter_map(|question| {
            let reply = replies.iter().find(|reply| reply.question == question.id)?;
            let text = replied(question, reply)?;
            Some(if questions.len() == 1 {
                text
            } else {
                format!("{}: {text}", question.text.as_str())
            })
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The replies in a message that [`reply_text`] made.
pub(super) fn replies(questions: &[Question], text: &str) -> Vec<Reply> {
    let mut found: Vec<(usize, usize, &Question)> = Vec::new();
    let mut from = 0;
    for question in questions {
        let title = if questions.len() == 1 {
            String::new()
        } else {
            format!("{}: ", question.text.as_str())
        };
        let begins = text[from..].match_indices(&title).find_map(|(at, _)| {
            let at = from + at;
            (at == 0 || text.as_bytes()[at - 1] == b'\n').then_some(at)
        });
        if let Some(at) = begins {
            from = at + title.len();
            found.push((at, from, question));
        }
    }
    let ends = found.iter().skip(1).map(|(at, ..)| at - 1);
    let ends: Vec<_> = ends.chain([text.len()]).collect();
    found
        .iter()
        .zip(ends)
        .map(|((_, from, question), end)| {
            let answer = text.get(*from..end).unwrap_or_default();
            let (first, rest) = answer.split_once('\n').unwrap_or((answer, ""));
            let chosen = question
                .options
                .iter()
                .find(|option| option.label.as_str() == first);
            let written = if chosen.is_some() { rest } else { answer };
            Reply {
                question: question.id.clone(),
                selected: chosen.map(|option| option.id.clone()).into_iter().collect(),
                written: (!written.is_empty()).then(|| written.into()),
            }
        })
        .collect()
}

/// The steps of a plan that the agent works through.
pub(super) fn steps(update: &Value) -> Plan {
    let steps = list(update, "plan")
        .iter()
        .map(|step| PlanStep {
            text: text(step, "step"),
            state: match string(step, "status").unwrap_or_default() {
                "completed" => StepState::Done,
                "inProgress" => StepState::Running,
                _ => StepState::Open,
            },
        })
        .collect();
    Plan {
        text: text(update, "explanation"),
        steps,
    }
}

/// The error with which an answer ended.
pub(super) fn failure(error: &Value) -> ItemKind {
    let about = error.get("codexErrorInfo").and_then(Value::as_str);
    let kind = match about.unwrap_or_default() {
        "contextWindowExceeded"
        | "sessionBudgetExceeded"
        | "usageLimitExceeded"
        | "apiKeySpendLimitExceeded"
        | "projectSpendLimitExceeded"
        | "organizationSpendLimitExceeded"
        | "gatewaySpendLimitExceeded"
        | "rateLimitExceeded" => NoticeKind::Limit,
        _ => NoticeKind::Error,
    };
    notice(kind, error_text(error))
}

pub(super) fn error_text(error: &Value) -> String {
    let words: Vec<_> = ["message", "additionalDetails"]
        .iter()
        .filter_map(|key| string(error, key))
        .filter(|text| !text.is_empty())
        .collect();
    if words.is_empty() {
        "The answer ended with an error.".to_owned()
    } else {
        words.join("\n")
    }
}

/// An image for a message.
pub(super) fn encoded(source: &ImageSource) -> Result<Value, ChatError> {
    let refused = || ChatError::from(Reason::Refused);
    let read;
    let (media_type, bytes) = match source {
        ImageSource::Data { media_type, bytes } => (media_type.as_str(), &bytes[..]),
        ImageSource::File(path) => {
            read = file(path).ok_or_else(refused)?;
            (media_type_of(&read).ok_or_else(refused)?, &read[..])
        }
        ImageSource::Remote(_) | ImageSource::Missing => return Err(refused()),
    };
    if bytes.len() > IMAGES.bytes || !IMAGES.media_types.contains(&media_type) {
        return Err(refused());
    }
    let url = format!("data:{media_type};base64,{}", BASE64_STANDARD.encode(bytes));
    Ok(json!({ "type": "image", "url": url }))
}

fn file(path: &Path) -> Option<Vec<u8>> {
    let file = made_platform::open_regular_nonblocking(path).ok()?;
    let mut bytes = Vec::new();
    file.take(IMAGES.bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

fn media_type_of(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_can_be_read_back_from_its_text() {
        let message = json!({ "questions": [
            { "title": "Which store?", "options": ["JSON", "SQLite"] },
            { "title": "Which name?" },
            { "title": "Which color?", "options": ["Red", "Blue"] },
        ]});
        let reply = |question: &str, selected: Option<&str>, written: Option<&str>| Reply {
            question: question.into(),
            selected: selected.map(Into::into).into_iter().collect(),
            written: written.map(Text::from),
        };
        let asked = questions(&message);
        let given = [
            reply("0", Some("1"), Some("the small one")),
            reply("2", None, Some("green\nor so")),
        ];
        let text = reply_text(&asked, &given).unwrap();
        assert_eq!(
            text,
            "Which store?: SQLite\nthe small one\nWhich color?: green\nor so"
        );
        assert_eq!(replies(&asked, &text), given);
        let given = [reply("0", Some("0"), None)];
        assert_eq!(reply_text(&asked[..1], &given).unwrap(), "JSON");
        assert_eq!(replies(&asked[..1], "JSON"), given);
        assert_eq!(reply_text(&asked, &[reply("1", None, None)]), None);
    }
}
