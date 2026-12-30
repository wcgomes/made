//! From the service's messages and tool calls to items.

use std::path::Path;
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use serde_json::{Map, Value};

use super::settings;
use crate::{
    AnswerText, Diff, FileChange, FileChangeKind, FilePath, Image, ImageSource, Item, ItemId,
    ItemKind, ItemState, Made, Mention, Notice, NoticeKind, Plan, PlanStep, Question,
    QuestionOption, QuestionRecord, Reply, StepState, TaskId, TaskKind, Text, Thinking, Tool,
    ToolUse, Unknown, UserMessage, Written,
};

pub(super) fn answer_id(message: &str, ordinal: u64) -> ItemId {
    format!("{message}/text/{ordinal}").into()
}

pub(super) fn thinking_id(message: &str, ordinal: u64) -> ItemId {
    format!("{message}/thinking/{ordinal}").into()
}

pub(super) fn call_id(message: &str, call: &str) -> ItemId {
    format!("{message}/call/{call}").into()
}

/// The error of a message, and the one of an answer that ended after it.
pub(super) fn error_id(message: &str) -> ItemId {
    format!("{message}/error").into()
}

pub(super) fn str_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str()
}

fn text_of(value: &Value, key: &str) -> Option<Text> {
    str_of(value, key).map(Text::from)
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The path that the agent names relative to its folder.
pub(super) fn path(folder: &Path, named: &str) -> FilePath {
    folder.join(named).into()
}

pub(super) fn pretty(value: &Value) -> Text {
    serde_json::to_string_pretty(value)
        .unwrap_or_default()
        .into()
}

fn moment(value: &Value, key: &str) -> Option<SystemTime> {
    let since = Duration::from_millis(value["time"][key].as_u64()?);
    SystemTime::UNIX_EPOCH.checked_add(since)
}

/// When a message was finished. One that takes no time has only a beginning.
pub(super) fn ended(message: &Value) -> Option<SystemTime> {
    moment(message, "completed").or_else(|| moment(message, "created"))
}

/// The items of one stored message. An unfinished one gives what it has.
pub(super) fn items(message: &Value, folder: &Path) -> Vec<Item> {
    let mut items = made_of(message, folder);
    for item in &mut items {
        item.at = match item.kind {
            ItemKind::User(_) => moment(message, "created"),
            _ if item.state == ItemState::Running => None,
            // A part of an answer may have its own.
            _ => item.at.or_else(|| match str_of(message, "type") {
                Some("assistant") => moment(message, "completed"),
                _ => ended(message),
            }),
        };
    }
    items
}

/// What answered a message of the agent, with the names that the service has.
/// The service tells when the last word came, apart from the end of the tools.
pub(super) fn made(message: &Value, told: (Option<Text>, Option<Text>)) -> Made {
    let (tokens, time) = (&message["tokens"], &message["time"]);
    let tokens = [&tokens["output"], &tokens["reasoning"]];
    let count = tokens.iter().filter_map(|count| count.as_u64()).sum();
    let took = time["streamed"].as_u64().zip(time["created"].as_u64());
    let took = took.and_then(|(end, start)| end.checked_sub(start));
    let (model, effort) = told;
    Made {
        model,
        effort,
        written: took
            .filter(|took| *took > 0 && count > 0)
            .map(|took| (count, Duration::from_millis(took))),
    }
}

fn made_of(message: &Value, folder: &Path) -> Vec<Item> {
    let Some(id) = str_of(message, "id") else {
        return Vec::new();
    };
    let one = |kind, state| vec![Item::new(id, kind, state)];
    match str_of(message, "type").unwrap_or_default() {
        "user" => one(ItemKind::User(user(message)), ItemState::Done),
        "assistant" => answer(id, message, folder),
        "skill" => {
            let message = UserMessage {
                command: str_of(message, "skill").map(settings::skill_id),
                ..UserMessage::default()
            };
            one(ItemKind::User(message), ItemState::Done)
        }
        "shell" => shell(id, message, folder),
        "compaction" => vec![compaction(id, message)],
        "idle" => Vec::new(),
        // What a background task reported belongs to the task.
        "synthetic" if background_result(message).is_some() => Vec::new(),
        "synthetic" => text_of(message, "description")
            .filter(|text| !text.is_empty())
            .map(|text| one(notice(NoticeKind::Information, text), ItemState::Done))
            .unwrap_or_default(),
        // What the agent told the model about its own settings.
        "system" | "agent-switched" | "model-switched" | "location-switched" => Vec::new(),
        other => one(unknown(other), ItemState::Done),
    }
}

pub(super) fn unknown(name: &str) -> ItemKind {
    ItemKind::Unknown(Unknown { name: name.into() })
}

pub(super) fn notice(kind: NoticeKind, text: impl Into<Text>) -> ItemKind {
    ItemKind::Notice(Notice {
        kind,
        text: text.into(),
    })
}

/// The shortening of a conversation. The view has words for it; the summary is
/// for the model.
pub(super) fn compaction(id: &str, message: &Value) -> Item {
    let (kind, state) = match str_of(message, "status") {
        Some("failed") => {
            let error = text_of(&message["error"], "message").unwrap_or_default();
            (notice(NoticeKind::Error, error), ItemState::Failed)
        }
        Some("running") => (notice(NoticeKind::Compaction, ""), ItemState::Running),
        _ => (notice(NoticeKind::Compaction, ""), ItemState::Done),
    };
    Item::new(id, kind, state)
}

fn answer(id: &str, message: &Value, folder: &Path) -> Vec<Item> {
    let ended = !message["time"]["completed"].is_null();
    let (mut texts, mut thoughts) = (0, 0);
    let mut items = Vec::new();
    for (index, part) in list(&message["content"]).iter().enumerate() {
        let text = text_of(part, "text").unwrap_or_default();
        let state = |over: bool| {
            if over {
                ItemState::Done
            } else {
                ItemState::Running
            }
        };
        let item = match str_of(part, "type").unwrap_or_default() {
            "text" => {
                texts += 1;
                let kind = ItemKind::Answer(AnswerText {
                    text,
                    images: Vec::new(),
                });
                Item::new(answer_id(id, texts - 1), kind, state(ended))
            }
            "reasoning" => {
                thoughts += 1;
                let over = ended || !part["time"]["completed"].is_null();
                let kind = ItemKind::Thinking(Thinking { text });
                Item::new(thinking_id(id, thoughts - 1), kind, state(over))
            }
            "tool" => {
                let call = call(id, part, folder);
                if matches!(&call.kind, ItemKind::Plan(plan) if plan.steps.is_empty()) {
                    continue;
                }
                call
            }
            other => {
                let id = format!("{id}/part/{index}");
                Item::new(id, unknown(other), ItemState::Done)
            }
        };
        items.push(item.at(moment(part, "completed")));
    }
    items.extend(failure(id, &message["error"]));
    items
}

/// A line for what ended a message or an answer, unless the user did.
pub(super) fn failure(message: &str, error: &Value) -> Option<Item> {
    let kind = str_of(error, "type")?;
    if kind == "aborted" {
        return None;
    }
    let text = text_of(error, "message").unwrap_or_default();
    Some(Item::new(
        error_id(message),
        notice(error_kind(error), text),
        ItemState::Done,
    ))
}

pub(super) fn error_kind(error: &Value) -> NoticeKind {
    let limited = str_of(error, "type").is_some_and(|kind| {
        ["rate", "limit", "quota"]
            .iter()
            .any(|word| kind.contains(word))
    });
    if limited || error["status"].as_u64() == Some(429) {
        NoticeKind::Limit
    } else {
        NoticeKind::Error
    }
}

/// A user's message, stored or on its way.
pub(super) fn user(message: &Value) -> UserMessage {
    let full = str_of(message, "text").unwrap_or_default();
    let mut user = UserMessage::default();
    let mut skipped = 0;
    if let Some(skill) = message["skills"].get(0) {
        user.command = str_of(skill, "id").map(settings::skill_id);
        let named = range(full, &skill["mention"]);
        // The skill's name at the beginning is what `command` says.
        if named.start == 0 {
            let rest = &full[named.end..];
            skipped = full.len() - rest.trim_start().len();
        }
    }
    user.text = full[skipped..].into();
    for file in list(&message["files"]) {
        let mime = str_of(file, "mime").unwrap_or_default();
        let uri = str_of(&file["source"], "uri");
        if mime.starts_with("image/") {
            let bytes = str_of(file, "data").and_then(decode);
            user.images.push(Image {
                source: image_source(mime, bytes),
                name: text_of(file, "name"),
            });
            continue;
        }
        let named = range(full, &file["mention"]);
        user.mentions.push(Mention {
            path: match uri.and_then(file_path) {
                Some(path) => path,
                None => str_of(file, "name").unwrap_or_default().into(),
            },
            folder: mime.contains("directory"),
            at: named.start.saturating_sub(skipped)..named.end.saturating_sub(skipped),
        });
    }
    user
}

fn image_source(mime: &str, bytes: Option<Vec<u8>>) -> ImageSource {
    match bytes {
        Some(bytes) if !bytes.is_empty() => ImageSource::Data {
            media_type: mime.into(),
            bytes: bytes.into(),
        },
        _ => ImageSource::Missing,
    }
}

fn decode(data: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(data).ok()
}

/// A place in a text as bytes. The service counts UTF-16 units.
fn range(text: &str, mention: &Value) -> std::ops::Range<usize> {
    let at = |key: &str| {
        let wanted = usize::try_from(mention[key].as_u64()?).ok()?;
        let mut units = 0;
        let mut ends = text
            .char_indices()
            .map(|(at, character)| (at, character.len_utf16()))
            .chain([(text.len(), 0)]);
        ends.find_map(|(at, length)| {
            let found = units >= wanted;
            units += length;
            found.then_some(at)
        })
    };
    match (at("start"), at("end")) {
        (Some(start), Some(end)) if start <= end => start..end,
        _ => 0..0,
    }
}

/// The place of `bytes` in the units of the service.
pub(super) fn mention(text: &str, bytes: std::ops::Range<usize>) -> Option<Value> {
    let named = text.get(bytes.clone()).filter(|named| !named.is_empty())?;
    let start = text[..bytes.start].encode_utf16().count();
    let end = start + named.encode_utf16().count();
    Some(serde_json::json!({ "start": start, "end": end, "text": named }))
}

fn file_path(uri: &str) -> Option<FilePath> {
    let url = url::Url::parse(uri).ok()?;
    let path = (url.scheme() == "file").then(|| url.to_file_path().ok())??;
    Some(path.into())
}

/// A command that the user ran directly in another window.
fn shell(id: &str, message: &Value, folder: &Path) -> Vec<Item> {
    let mut tool = Tool::new(ToolUse::Command {
        command: text_of(message, "command").unwrap_or_default(),
        directory: Some(folder.to_owned().into()),
    });
    tool.output = str_of(&message["output"], "output")
        .unwrap_or_default()
        .into();
    tool.exit_code = exit_code(&message["exit"]);
    let state = match str_of(message, "status") {
        Some("running") => ItemState::Running,
        Some("killed") => ItemState::Interrupted,
        Some("exited") if tool.exit_code.unwrap_or(0) == 0 => ItemState::Done,
        _ => ItemState::Failed,
    };
    vec![Item::new(id, ItemKind::Tool(Box::new(tool)), state)]
}

fn exit_code(value: &Value) -> Option<i32> {
    value.as_i64().and_then(|code| i32::try_from(code).ok())
}

/// A tool call, as part of a stored message or put together from events.
pub(super) fn call(message: &str, part: &Value, folder: &Path) -> Item {
    let id = call_id(message, str_of(part, "id").unwrap_or_default());
    let name = str_of(part, "name").unwrap_or_default();
    let state = &part["state"];
    let input = &state["input"];
    let ended = end_of(state);
    if name == "question" {
        let record = question_record(state);
        let ended = if record.skipped {
            ItemState::Done
        } else {
            ended
        };
        return Item::new(id, ItemKind::Question(record), ended);
    }
    // The list that is on screen changes only once the service took it.
    let steps: Vec<_> = match (name, ended) {
        ("todowrite", ItemState::Done) => list(&input["todos"]).iter().map(step).collect(),
        _ => Vec::new(),
    };
    if !steps.is_empty() || name == "todowrite" && ended == ItemState::Running {
        let text = Text::default();
        return Item::new(id, ItemKind::Plan(Plan { text, steps }), ended);
    }
    let mut tool = Tool::new(tool_use(name, input, folder));
    tool.description = text_of(input, "description").filter(|_| name == "shell");
    tool.changes = changes(&state["metadata"]["files"], folder);
    let created = output_text(state).starts_with("Created");
    if tool.changes.is_empty() {
        tool.changes = planned_changes(name, input, created, folder);
    }
    tool.input = further_input(name, input, created);
    tool.exit_code = exit_code(&state["metadata"]["exit"]);
    tool.task = task_of(part).map(|(task, _)| task);
    // A call that left its work in the background says only that.
    if tool.task.is_none() {
        tool.output = output_text(state).as_str().into();
    }
    tool.images = output_images(state);
    if let Some(error) = str_of(&state["error"], "message") {
        match ended {
            // The message has what the command wrote until then.
            ItemState::Interrupted if name == "shell" && tool.output.is_empty() => {
                tool.output = error.into();
            }
            ItemState::Failed => tool.error = Some(error.into()),
            _ => {}
        }
    }
    Item::new(id, ItemKind::Tool(Box::new(tool)), ended)
}

fn step(todo: &Value) -> PlanStep {
    PlanStep {
        text: text_of(todo, "content").unwrap_or_default(),
        state: match str_of(todo, "status") {
            Some("completed") => StepState::Done,
            Some("in_progress") => StepState::Running,
            Some("cancelled") => StepState::Dropped,
            _ => StepState::Open,
        },
    }
}

/// What the service says when the user refused a call without a reason.
const DECLINED: &str = "The user declined this tool call";
/// What it says when the user closed a question in its own interface.
const DISMISSED: &str = "The user dismissed this question";
/// What the agent reads when the user skips questions here.
pub(super) const SKIPPED: &str = "The user did not answer.";

fn end_of(state: &Value) -> ItemState {
    let metadata = &state["metadata"];
    let error = &state["error"];
    match str_of(state, "status") {
        Some("completed") if exit_code(&metadata["exit"]).unwrap_or(0) != 0 => ItemState::Failed,
        Some("completed") => ItemState::Done,
        Some("error") => match str_of(error, "type") {
            Some("permission.rejected") => ItemState::Refused,
            Some("aborted") if str_of(error, "message") == Some(DECLINED) => ItemState::Refused,
            Some("aborted") => ItemState::Interrupted,
            _ if metadata["interrupted"] == true => ItemState::Interrupted,
            _ => ItemState::Failed,
        },
        _ => ItemState::Running,
    }
}

fn output_text(state: &Value) -> String {
    let texts = list(&state["content"])
        .iter()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| str_of(part, "text"));
    let mut output = String::new();
    for text in texts {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(text);
    }
    output
}

fn output_images(state: &Value) -> Vec<Image> {
    list(&state["content"])
        .iter()
        .filter(|part| part["type"] == "file")
        .filter(|part| str_of(part, "mime").is_some_and(|mime| mime.starts_with("image/")))
        .map(|part| {
            let mime = str_of(part, "mime").unwrap_or_default();
            let uri = str_of(part, "uri").unwrap_or_default();
            let source = if uri.starts_with("data:") {
                let data = uri
                    .split_once(";base64,")
                    .and_then(|(_, data)| decode(data));
                image_source(mime, data)
            } else if uri.starts_with("http://") || uri.starts_with("https://") {
                ImageSource::Remote(uri.into())
            } else {
                file_path(uri).map_or(ImageSource::Missing, ImageSource::File)
            };
            Image {
                source,
                name: text_of(part, "name"),
            }
        })
        .collect()
}

pub(super) fn tool_use(name: &str, input: &Value, folder: &Path) -> ToolUse {
    let text = |key| text_of(input, key).unwrap_or_default();
    let place = |key| str_of(input, key).map(|named| path(folder, named));
    match name {
        "shell" => ToolUse::Command {
            command: text("command"),
            directory: Some(place("workdir").unwrap_or_else(|| folder.to_owned().into())),
        },
        "read" => ToolUse::Read(place("path").unwrap_or_else(|| "".into())),
        "write" | "edit" => ToolUse::Edit(place("path").into_iter().collect()),
        "patch" => ToolUse::Edit(patched(input).map(|named| path(folder, named)).collect()),
        "glob" | "grep" => ToolUse::Search {
            pattern: text("pattern"),
            place: place("path"),
        },
        "webfetch" => ToolUse::Fetch(text("url")),
        "websearch" => ToolUse::WebSearch(text("query")),
        "skill" => ToolUse::Skill(
            text_of(input, "id")
                .or_else(|| text_of(input, "name"))
                .unwrap_or_default(),
        ),
        "subagent" => ToolUse::Delegate(text("description")),
        other => ToolUse::Other(other.into()),
    }
}

fn patched(input: &Value) -> impl Iterator<Item = &str> {
    let patch = str_of(input, "patchText").unwrap_or_default();
    patch.lines().filter_map(|line| {
        ["Add", "Update", "Delete"]
            .iter()
            .find_map(|what| line.strip_prefix(&format!("*** {what} File: ")))
    })
}

/// The files of a patch in its order, each with the place it moves to.
pub(super) fn patched_files(input: &Value) -> Vec<(&str, Option<&str>)> {
    let patch = str_of(input, "patchText").unwrap_or_default();
    let mut files: Vec<(&str, Option<&str>)> = Vec::new();
    for line in patch.lines() {
        let begins = ["*** Add File: ", "*** Delete File: ", "*** Update File: "]
            .iter()
            .find_map(|start| line.strip_prefix(start));
        if let Some(file) = begins {
            files.push((file.trim(), None));
        } else if let Some(to) = line.strip_prefix("*** Move to: ") {
            if let Some((_, moved)) = files.last_mut() {
                *moved = Some(to.trim());
            }
        }
    }
    files
}

/// The input that the line in plain words does not say.
fn further_input(name: &str, input: &Value, created: bool) -> Option<Text> {
    let known: &[&str] = match name {
        "shell" => &["command", "workdir", "description", "background", "timeout"],
        "read" => &["path"],
        "write" if created => &["path", "content"],
        "write" => return text_of(input, "content"),
        "edit" => &["path", "oldString", "newString"],
        "patch" => return text_of(input, "patchText"),
        "glob" | "grep" => &["pattern", "path"],
        "webfetch" => &["url"],
        "websearch" => &["query"],
        "skill" => &["id", "name"],
        "subagent" => return text_of(input, "prompt"),
        _ => &[],
    };
    let rest: Map<String, Value> = input
        .as_object()?
        .iter()
        .filter(|(key, _)| !known.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    (!rest.is_empty()).then(|| pretty(&Value::Object(rest)))
}

/// Changes as the service reports them, for a call or for a permission.
pub(super) fn changes(files: &Value, folder: &Path) -> Vec<FileChange> {
    list(files)
        .iter()
        .filter_map(|file| {
            Some(FileChange {
                path: path(folder, str_of(file, "file")?),
                kind: match str_of(file, "status") {
                    Some("added") => FileChangeKind::Added,
                    Some("deleted") => FileChangeKind::Deleted,
                    _ => FileChangeKind::Modified,
                },
                diff: str_of(file, "patch")
                    .filter(|patch| !patch.is_empty())
                    .map(|patch| without_name(patch, str_of(file, "file").unwrap_or_default()))
                    .map_or(Diff::Unknown, |patch| Diff::Patch(patch.into())),
            })
        })
        .collect()
}

/// A patch without the lines before its first change that only repeat the name
/// of its file.
fn without_name<'a>(patch: &'a str, file: &str) -> &'a str {
    let Some((head, _)) = patch.split_once("\n@@ ") else {
        return patch;
    };
    let repeats = |line: &str| {
        let name = ["Index: ", "--- ", "+++ "]
            .iter()
            .find_map(|start| line.strip_prefix(start));
        match name {
            Some(name) => name.strip_suffix('\t').unwrap_or(name) == file,
            None => line.bytes().all(|byte| byte == b'='),
        }
    };
    if head.lines().all(repeats) {
        &patch[head.len() + 1..]
    } else {
        patch
    }
}

/// What an editing call is about to do, or did without reporting it.
fn planned_changes(name: &str, input: &Value, created: bool, folder: &Path) -> Vec<FileChange> {
    let Some(named) = str_of(input, "path") else {
        return Vec::new();
    };
    let (kind, diff) = match name {
        "edit" => {
            let text = |key| text_of(input, key).unwrap_or_default();
            let (before, after) = (text("oldString"), text("newString"));
            (FileChangeKind::Modified, Diff::Texts { before, after })
        }
        "write" if created => {
            let after = text_of(input, "content").unwrap_or_default();
            let before = Text::default();
            (FileChangeKind::Added, Diff::Texts { before, after })
        }
        // What was there before is not known.
        "write" => (FileChangeKind::Modified, Diff::Unknown),
        _ => return Vec::new(),
    };
    vec![FileChange {
        path: path(folder, named),
        kind,
        diff,
    }]
}

fn question_record(state: &Value) -> QuestionRecord {
    let questions: Vec<Question> = list(&state["input"]["questions"])
        .iter()
        .enumerate()
        .map(|(index, asked)| {
            // The form that asks names its fields so.
            let mut question = Question::new(
                format!("q{index}"),
                text_of(asked, "question").unwrap_or_default(),
                list(&asked["options"])
                    .iter()
                    .filter_map(|option| {
                        let label = str_of(option, "label")?;
                        let mut known = QuestionOption::new(label, label);
                        known.description = text_of(option, "description");
                        Some(known)
                    })
                    .collect(),
            );
            question.header = text_of(asked, "header");
            question.multiple = asked["multiple"] == true;
            question.written = Written::Text;
            question.required = false;
            question
        })
        .collect();
    let replies = list(&state["metadata"]["answers"])
        .iter()
        .zip(&questions)
        .map(|(answers, question)| {
            let answers = list(answers).iter().filter_map(Value::as_str);
            reply(question, answers)
        })
        .collect();
    QuestionRecord {
        questions,
        replies,
        skipped: str_of(&state["error"], "message")
            .is_some_and(|said| [SKIPPED, DISMISSED].contains(&said)),
    }
}

/// Splits what was answered into options and own words.
pub(super) fn reply<'a>(question: &Question, answers: impl Iterator<Item = &'a str>) -> Reply {
    let mut reply = Reply {
        question: question.id.clone(),
        selected: Vec::new(),
        written: None,
    };
    for answer in answers {
        match question
            .options
            .iter()
            .find(|option| option.id.as_str() == answer)
        {
            Some(option) => reply.selected.push(option.id.clone()),
            None => reply.written = Some(answer.into()),
        }
    }
    reply
}

/// The subagent or background command that a call started.
pub(super) fn task_of(part: &Value) -> Option<(TaskId, TaskKind)> {
    let metadata = &part["state"]["metadata"];
    let input = &part["state"]["input"];
    match str_of(part, "name")? {
        "subagent" => Some((str_of(metadata, "sessionID")?.into(), TaskKind::Subagent)),
        "shell" if part["state"]["status"] == "completed" && metadata["status"] == "running" => {
            Some((
                str_of(metadata, "shellID")?.into(),
                TaskKind::Command(text_of(input, "command").unwrap_or_default()),
            ))
        }
        _ => None,
    }
}

/// How a background task ended, told to the model as a message.
pub(super) struct BackgroundResult {
    pub(super) task: TaskId,
    pub(super) state: String,
    pub(super) text: Text,
}

pub(super) fn background_result(message: &Value) -> Option<BackgroundResult> {
    let metadata = &message["metadata"];
    let task = match str_of(metadata, "source")? {
        "subagent" => str_of(metadata, "childID")?,
        "shell" => str_of(metadata, "shellID")?,
        _ => return None,
    };
    let text = str_of(message, "text").unwrap_or_default();
    let inner = text
        .strip_prefix("<background-result")
        .and_then(|rest| rest.split_once(">\n"))
        .map(|(_, rest)| rest.strip_suffix("</background-result>").unwrap_or(rest));
    Some(BackgroundResult {
        task: task.into(),
        state: str_of(metadata, "state").unwrap_or_default().to_owned(),
        text: inner.unwrap_or(text).trim().into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn places_count_utf16_units_on_the_wire_and_bytes_here() {
        let text = "é😀 @a.rs x";
        let bytes = text.find('@').unwrap()..text.find(" x").unwrap();
        let wire = mention(text, bytes.clone()).unwrap();
        assert_eq!(wire, json!({ "start": 4, "end": 9, "text": "@a.rs" }));
        assert_eq!(range(text, &wire), bytes);
        assert_eq!(range(text, &json!({ "start": 90, "end": 91 })), 0..0);
        assert_eq!(range(text, &Value::Null), 0..0);
        assert!(mention(text, 0..1).is_none(), "not inside a character");
    }
}
