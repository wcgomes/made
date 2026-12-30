//! Tool calls as items: from their input, and with their result.
//!
//! The running program and the stored conversation describe a call in the same
//! way, so both use this.

use base64::prelude::{Engine as _, BASE64_STANDARD};
use serde_json::Value;

use crate::{
    Diff, FileChange, FileChangeKind, FilePath, Image, ImageSource, ItemKind, ItemState, Output,
    Plan, PlanStep, Question, QuestionOption, QuestionRecord, Reply, StepState, TaskId, Text, Tool,
    ToolUse, Written,
};

/// The string that `value` has under `key`.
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

/// JSON as a person reads it.
pub(super) fn pretty(value: &Value) -> Text {
    serde_json::to_string_pretty(value)
        .unwrap_or_default()
        .into()
}

/// What `input` has besides `told`, so that nothing of it stays unseen.
pub(super) fn rest(input: &Value, told: &[&str]) -> Option<Text> {
    let Some(fields) = input.as_object() else {
        return (!input.is_null()).then(|| pretty(input));
    };
    let mut fields = fields.clone();
    fields.retain(|key, _| !told.contains(&key.as_str()));
    (!fields.is_empty()).then(|| pretty(&Value::Object(fields)))
}

/// Before the input is known.
pub(super) fn announced(name: &str) -> ItemKind {
    match name {
        "AskUserQuestion" => ItemKind::Question(QuestionRecord::default()),
        "ExitPlanMode" | "TodoWrite" => ItemKind::Plan(Plan::default()),
        _ => ItemKind::Tool(Box::new(Tool::new(ToolUse::Other(name.into())))),
    }
}

/// A call with its input.
pub(super) fn called(name: &str, input: &Value) -> ItemKind {
    match name {
        "AskUserQuestion" => {
            return ItemKind::Question(QuestionRecord {
                questions: questions(input, false),
                ..QuestionRecord::default()
            })
        }
        "ExitPlanMode" => {
            return ItemKind::Plan(Plan {
                text: string(input, "plan").unwrap_or_default().into(),
                steps: Vec::new(),
            })
        }
        "TodoWrite" => {
            return ItemKind::Plan(Plan {
                text: Text::default(),
                steps: list(input, "todos").iter().map(step).collect(),
            })
        }
        _ => {}
    }
    let path = |key: &str| FilePath::from(string(input, key).unwrap_or_default());
    let text = |key: &str| Text::from(string(input, key).unwrap_or_default());
    let place = || string(input, "path").map(FilePath::from);
    // What the call does, and the parts of its input that this says.
    let (what, told): (_, &[&str]) = match name {
        "Bash" | "PowerShell" | "Monitor" if string(input, "command").is_some() => (
            ToolUse::Command {
                command: text("command"),
                directory: None,
            },
            &["command", "description"],
        ),
        "Read" => (ToolUse::Read(path("file_path")), &["file_path"]),
        "Write" => (
            ToolUse::Edit(vec![path("file_path")]),
            &["file_path", "content"],
        ),
        "Edit" => (
            ToolUse::Edit(vec![path("file_path")]),
            &["file_path", "old_string", "new_string"],
        ),
        "MultiEdit" => (
            ToolUse::Edit(vec![path("file_path")]),
            &["file_path", "edits"],
        ),
        "NotebookEdit" => (
            ToolUse::Edit(vec![path("notebook_path")]),
            &["notebook_path", "new_source"],
        ),
        "LS" => (ToolUse::List(path("path")), &["path"]),
        "Glob" | "Grep" => (
            ToolUse::Search {
                pattern: text("pattern"),
                place: place(),
            },
            &["pattern", "path"],
        ),
        "WebSearch" => (ToolUse::WebSearch(text("query")), &["query"]),
        "WebFetch" => (ToolUse::Fetch(text("url")), &["url"]),
        "Agent" | "Task" => (ToolUse::Delegate(text("description")), &["description"]),
        "Skill" if string(input, "skill").is_some() => (ToolUse::Skill(text("skill")), &["skill"]),
        _ => (ToolUse::Other(name.into()), &[]),
    };
    let mut tool = Tool::new(what);
    tool.input = rest(input, told);
    tool.changes = changes(name, input);
    if matches!(tool.what, ToolUse::Command { .. }) {
        tool.description = string(input, "description").map(Text::from);
    }
    ItemKind::Tool(Box::new(tool))
}

fn step(todo: &Value) -> PlanStep {
    PlanStep {
        text: string(todo, "content").unwrap_or_default().into(),
        state: step_state(string(todo, "status")),
    }
}

pub(super) fn step_state(status: Option<&str>) -> StepState {
    match status {
        Some("completed") => StepState::Done,
        Some("in_progress") => StepState::Running,
        Some("deleted") => StepState::Dropped,
        _ => StepState::Open,
    }
}

/// What a call that edits files is about to change.
pub(super) fn changes(name: &str, input: &Value) -> Vec<FileChange> {
    let text = |value: &Value, key: &str| Text::from(string(value, key).unwrap_or_default());
    let change = |key: &str, before: Text, after: Text| FileChange {
        path: string(input, key).unwrap_or_default().into(),
        kind: FileChangeKind::Modified,
        diff: Diff::Texts { before, after },
    };
    match name {
        "Edit" => vec![change(
            "file_path",
            text(input, "old_string"),
            text(input, "new_string"),
        )],
        "MultiEdit" => list(input, "edits")
            .iter()
            .map(|edit| {
                change(
                    "file_path",
                    text(edit, "old_string"),
                    text(edit, "new_string"),
                )
            })
            .collect(),
        "Write" => {
            let mut change = change("file_path", Text::default(), text(input, "content"));
            if change.path.symlink_metadata().is_err() {
                change.kind = FileChangeKind::Added;
            }
            vec![change]
        }
        "NotebookEdit" => vec![change(
            "notebook_path",
            Text::default(),
            text(input, "new_source"),
        )],
        _ => Vec::new(),
    }
}

/// The questions of `AskUserQuestion`. Each has its position as identifier.
/// With `each`, a single one may be left open.
pub(super) fn questions(input: &Value, each: bool) -> Vec<Question> {
    list(input, "questions")
        .iter()
        .enumerate()
        .map(|(index, asked)| {
            let options = list(asked, "options")
                .iter()
                .enumerate()
                .map(|(index, option)| {
                    let label = string(option, "label").unwrap_or_default();
                    let mut offered = QuestionOption::new(index.to_string(), label);
                    let more: Vec<_> = ["description", "preview"]
                        .iter()
                        .filter_map(|key| string(option, key))
                        .filter(|text| !text.is_empty() && *text != label)
                        .collect();
                    offered.description = (!more.is_empty()).then(|| more.join("\n\n").into());
                    offered
                })
                .collect();
            let mut question = Question::new(
                index.to_string(),
                string(asked, "question").unwrap_or_default(),
                options,
            );
            question.header = string(asked, "header").map(Text::from);
            question.multiple = flag(asked, "multiSelect");
            question.written = Written::Text;
            question.required = !each;
            question
        })
        .collect()
}

/// How a call ended, in the terms of either source.
#[derive(Default)]
pub(super) struct Ending<'a> {
    /// The `tool_result` block.
    pub block: Option<&'a Value>,
    /// The structured result that comes beside it.
    pub result: Option<&'a Value>,
    /// The permission was refused, by the user or by a rule.
    pub refused: bool,
    /// The answer was stopped before the call was done.
    pub stopped: bool,
    /// The complete output, where the result has only its beginning.
    pub output: Option<Output>,
}

impl Ending<'_> {
    fn result(&self) -> &Value {
        self.result.unwrap_or(&Value::Null)
    }

    /// The subagent or background command that the call started.
    pub(super) fn task(&self) -> Option<&str> {
        string(self.result(), "backgroundTaskId").or_else(|| string(self.result(), "agentId"))
    }

    /// The definition of the subagent that the call started.
    pub(super) fn agent(&self) -> Option<&str> {
        string(self.result(), "agentType")
    }

    /// The complete name of the model that the subagent used last, as far as
    /// the result tells.
    pub(super) fn model(&self) -> Option<&str> {
        list(self.result(), "modelsUsed")
            .last()
            .and_then(Value::as_str)
            .or_else(|| string(self.result(), "resolvedModel"))
    }

    /// The call returned while what it started goes on.
    pub(super) fn goes_on(&self) -> bool {
        string(self.result(), "backgroundTaskId").is_some()
            || string(self.result(), "status") == Some("async_launched")
    }

    /// The file with the complete output.
    pub(super) fn stored_output(&self) -> Option<&str> {
        if let Some(path) = string(self.result(), "persistedOutputPath") {
            return Some(path);
        }
        let content = self.block?.get("content")?;
        let text = content
            .as_str()
            .or_else(|| string(content.get(0)?, "text"))?;
        let text = text.strip_prefix("<persisted-output>")?;
        let (_, path) = text.lines().take(4).find_map(|line| {
            line.split_once("saved to: ")
                .filter(|(_, path)| !path.is_empty())
        })?;
        Some(path)
    }
}

/// The effort that a call asks for its subagent. One that continues the
/// conversation as a fork ignores it.
pub(super) fn asked_effort(input: &Value) -> Option<&str> {
    string(input, "effort").filter(|_| string(input, "subagent_type") != Some("fork"))
}

/// Adds the result to a call and says how it ended.
pub(super) fn finish(kind: &mut ItemKind, ending: Ending<'_>) -> ItemState {
    let failed = ending.block.is_some_and(|block| flag(block, "is_error"));
    let state = if ending.stopped {
        ItemState::Interrupted
    } else if ending.refused {
        ItemState::Refused
    } else if failed {
        ItemState::Failed
    } else {
        ItemState::Done
    };
    match kind {
        ItemKind::Question(record) => {
            answered(record, ending.result());
            record.skipped |= state == ItemState::Refused;
        }
        ItemKind::Plan(plan) => {
            if let Some(text) = string(ending.result(), "plan").filter(|text| !text.is_empty()) {
                plan.text = text.into();
            }
        }
        ItemKind::Tool(tool) => finish_tool(tool, ending, state),
        _ => {}
    }
    state
}

fn finish_tool(tool: &mut Tool, ending: Ending<'_>, state: ItemState) {
    if tool.task.is_none() {
        tool.task = ending.task().map(TaskId::from);
    }
    let result = ending.result();
    let mut text = String::new();
    let content = ending.block.and_then(|block| block.get("content"));
    // What a subagent reported, without what the program adds to it.
    let report = result
        .get("content")
        .filter(|report| matches!(tool.what, ToolUse::Delegate(_)) && report.is_array());
    match report.or(content) {
        Some(Value::String(content)) => text.push_str(content),
        Some(Value::Array(blocks)) => {
            for block in blocks {
                if let Some(more) = string(block, "text") {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(more);
                }
                tool.images.extend(image(block));
            }
        }
        _ => {}
    }
    match state {
        ItemState::Done => {
            let edited = matches!(tool.what, ToolUse::Edit(_));
            if edited {
                if let Some(change) = changed(result) {
                    tool.changes = vec![change];
                }
            }
            // The text says that there was none, that an edit was made, or that
            // the output is elsewhere.
            let empty = edited
                || ending.goes_on()
                || text.starts_with('(') && text.ends_with("completed with no output)");
            tool.output = match ending.output {
                Some(output) => output,
                None if empty => Output::default(),
                None => Output::from(text.as_str()),
            };
        }
        ItemState::Failed => {
            let text = text
                .strip_prefix("<tool_use_error>")
                .and_then(|text| text.strip_suffix("</tool_use_error>"))
                .unwrap_or(&text);
            let code = matches!(tool.what, ToolUse::Command { .. })
                .then(|| text.strip_prefix("Exit code "))
                .flatten()
                .map(|text| text.split_once('\n').unwrap_or((text, "")))
                .and_then(|(code, output)| Some((code.trim().parse().ok()?, output)));
            match code {
                Some((code, output)) => {
                    tool.exit_code = Some(code);
                    tool.output = ending.output.unwrap_or_else(|| Output::from(output));
                }
                None => tool.error = Some(text.into()),
            }
        }
        // The program's own words for it are meant for the model.
        _ => {}
    }
}

/// The change that an edit reports.
fn changed(result: &Value) -> Option<FileChange> {
    let path = string(result, "filePath").or_else(|| string(result, "notebook_path"))?;
    let hunks = list(result, "structuredPatch");
    let added = string(result, "type") == Some("create");
    let diff = if added {
        Diff::Texts {
            before: Text::default(),
            after: string(result, "content").unwrap_or_default().into(),
        }
    } else if hunks.is_empty() {
        // An edit that changed nothing, or one that is too large to compare.
        return None;
    } else {
        let number = |hunk: &Value, key: &str| hunk.get(key).and_then(Value::as_u64).unwrap_or(0);
        let mut patch = String::new();
        for hunk in hunks {
            patch.push_str(&format!(
                "@@ -{},{} +{},{} @@\n",
                number(hunk, "oldStart"),
                number(hunk, "oldLines"),
                number(hunk, "newStart"),
                number(hunk, "newLines"),
            ));
            for line in list(hunk, "lines").iter().filter_map(Value::as_str) {
                patch.push_str(line);
                patch.push('\n');
            }
        }
        Diff::Patch(patch.into())
    };
    Some(FileChange {
        path: path.into(),
        kind: if added {
            FileChangeKind::Added
        } else {
            FileChangeKind::Modified
        },
        diff,
    })
}

/// Takes the replies out of the result, where they are texts per question.
fn answered(record: &mut QuestionRecord, result: &Value) {
    let Some(answers) = result.get("answers").and_then(Value::as_object) else {
        return;
    };
    for question in &record.questions {
        let asked = question.text.as_str();
        let unanswered = result
            .get("annotations")
            .and_then(|all| all.get(asked))
            .is_some_and(|note| note.get("unanswered").is_some());
        let Some(answer) = answers.get(asked).and_then(Value::as_str) else {
            continue;
        };
        if unanswered
            || record
                .replies
                .iter()
                .any(|known| known.question == question.id)
        {
            continue;
        }
        let mut selected = Vec::new();
        let mut written = answer;
        // Labels come first, in this form also when they hold a comma.
        while let Some((option, more)) = question.options.iter().find_map(|option| {
            let more = written.strip_prefix(option.label.as_str())?;
            let more = match more.strip_prefix(", ") {
                Some(more) if question.multiple => more,
                _ if more.is_empty() => more,
                _ => return None,
            };
            (!option.label.is_empty() && !selected.contains(&option.id))
                .then_some((option.id.clone(), more))
        }) {
            selected.push(option);
            written = more;
        }
        record.replies.push(Reply {
            question: question.id.clone(),
            selected,
            written: (!written.is_empty()).then(|| written.into()),
        });
    }
    record.skipped = record.replies.is_empty();
}

/// An image in a message.
pub(super) fn image(block: &Value) -> Option<Image> {
    if string(block, "type") != Some("image") {
        return None;
    }
    let source = block.get("source").unwrap_or(&Value::Null);
    let source = match string(source, "type") {
        Some("base64") => string(source, "data")
            .and_then(|data| BASE64_STANDARD.decode(data).ok())
            .map(|bytes| ImageSource::Data {
                media_type: string(source, "media_type").unwrap_or_default().into(),
                bytes: bytes.into(),
            }),
        Some("url") => string(source, "url").map(|url| ImageSource::Remote(url.into())),
        _ => None,
    };
    Some(Image {
        source: source.unwrap_or(ImageSource::Missing),
        name: None,
    })
}
