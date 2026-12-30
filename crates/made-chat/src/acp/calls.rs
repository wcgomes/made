//! Tool calls as items. An agent tells about a call piece by piece, each piece
//! naming only what is new, so that everything said is kept until its end.

use base64::prelude::{Engine as _, BASE64_STANDARD};
use serde_json::Value;

use super::{content_text, list, pretty, string, Agent, Role};
use crate::{
    Diff, FileChange, FileChangeKind, FilePath, Image, ImageSource, ItemKind, ItemState, Plan,
    QuestionRecord, TaskId, Text, Tool, ToolUse,
};

/// A call that has not ended.
pub(super) struct Call {
    /// Everything said about it.
    pub said: Value,
    /// The subagent that made it.
    pub parent: Option<TaskId>,
    /// The task it started.
    pub task: Option<TaskId>,
    /// The user refused it.
    pub refused: bool,
    /// There is no call: Made shows a request that came without one.
    pub made_up: bool,
    /// The question or plan as its request had it, with what was answered.
    pub asked: Option<ItemKind>,
    /// What was reported, without the output.
    pub shown: Option<(ItemKind, ItemState)>,
    /// The output that was reported.
    pub output: String,
}

impl Call {
    pub(super) fn new(parent: Option<TaskId>) -> Self {
        Self {
            said: Value::Object(serde_json::Map::new()),
            parent,
            task: None,
            refused: false,
            made_up: false,
            asked: None,
            shown: None,
            output: String::new(),
        }
    }

    /// Adds what a message says.
    pub(super) fn learn(&mut self, update: &Value) {
        let (Some(said), Some(update)) = (self.said.as_object_mut(), update.as_object()) else {
            return;
        };
        for (key, value) in update.iter().filter(|(_, value)| !value.is_null()) {
            said.insert(key.clone(), value.clone());
        }
    }

    pub(super) fn is_settled(&self) -> bool {
        super::is_settled(&self.said)
    }

    /// What it is now, with its output apart. `None` when something else shows
    /// it.
    pub(super) fn read(&self, agent: &dyn Agent) -> Option<(ItemKind, ItemState, super::Output)> {
        let failed = string(&self.said, "status") == Some("failed");
        let refused = self.refused || (failed && agent.is_refused(&self.said));
        let output = agent.output(&self.said);
        let ended = match string(&self.said, "status") {
            _ if refused && self.is_settled() => ItemState::Refused,
            Some("failed") => ItemState::Failed,
            Some("completed") => ItemState::Done,
            _ => ItemState::Running,
        };
        if let Some(asked) = &self.asked {
            // The words of its answer are in the item already.
            return Some((asked.clone(), ended, super::Output::default()));
        }
        let (what, description, told) = match agent.role(&self.said) {
            Role::Tool {
                what,
                description,
                told,
            } => (what, description, told),
            Role::Question(questions) if !questions.is_empty() => {
                let replies = if self.is_settled() {
                    agent.replies(&self.said, &questions)
                } else {
                    Some(Vec::new())
                };
                let record = ItemKind::Question(QuestionRecord {
                    questions,
                    skipped: replies.is_none(),
                    replies: replies.unwrap_or_default(),
                });
                return Some((record, ended, super::Output::default()));
            }
            Role::Question(_) => (ToolUse::Other(self.name().into()), None, &[][..]),
            Role::Plan(Some(text)) => {
                let steps = Vec::new();
                let plan = ItemKind::Plan(Plan { text, steps });
                return Some((plan, ended, super::Output::default()));
            }
            // Its text is not known. What was answered is in the output.
            Role::Plan(None) if self.is_settled() => {
                (ToolUse::Other(self.name().into()), None, &[][..])
            }
            Role::Plan(None) => return None,
            // A list that is on screen changes only once the agent took it.
            Role::Steps(steps) if ended == ItemState::Done => {
                let text = Text::default();
                let list = ItemKind::Plan(Plan { text, steps });
                return Some((list, ended, super::Output::default()));
            }
            Role::Steps(_) if self.is_settled() => {
                (ToolUse::Other(self.name().into()), None, &[][..])
            }
            Role::Steps(_) => return None,
            Role::Hidden(what) if failed => (what, None, &[][..]),
            Role::Hidden(_) => return None,
        };
        let mut tool = Tool::new(what);
        let input = self.said.get("rawInput").unwrap_or(&Value::Null);
        tool.description = description;
        tool.input = super::rest(input, told).filter(|_| {
            matches!(tool.what, ToolUse::Other(_))
                && input.as_object().is_none_or(|o| !o.is_empty())
        });
        tool.changes = changes(&self.said);
        tool.images = images(&self.said);
        tool.exit_code = output.exit_code;
        tool.task = self.task.clone();
        let mut output = output;
        let mut state = ended;
        if state == ItemState::Done && tool.exit_code.is_some_and(|code| code != 0) {
            state = ItemState::Failed;
        }
        if failed {
            let words = output
                .text
                .take_if(|_| tool.exit_code.is_none())
                .or_else(|| content_text(&self.said))
                .or_else(|| string(&self.said, "rawOutput").map(str::to_owned));
            tool.error = words.filter(|words| !words.is_empty()).map(Text::from);
        }
        Some((ItemKind::Tool(Box::new(tool)), state, output))
    }

    pub(super) fn name(&self) -> &str {
        string(&self.said, "name")
            .or_else(|| string(&self.said, "title"))
            .unwrap_or("Unknown tool")
    }
}

/// What a call does by the protocol's own fields, for a tool without a name
/// that is known.
pub(super) fn role(call: &Value, name: &str) -> Role {
    let title = || string(call, "title").unwrap_or(name);
    let mut places = list(call, "locations")
        .iter()
        .filter_map(|place| string(place, "path"))
        .map(FilePath::from);
    let what = match string(call, "kind").unwrap_or_default() {
        "read" => places.next().map(ToolUse::Read),
        "edit" | "delete" | "move" => {
            let changed = changes(call).into_iter().map(|change| change.path);
            let mut paths: Vec<_> = places.collect();
            for path in changed {
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
            (!paths.is_empty()).then_some(ToolUse::Edit(paths))
        }
        _ => None,
    };
    let is_known = what.is_some();
    Role::Tool {
        what: what.unwrap_or_else(|| ToolUse::Other(name.into())),
        description: (title() != name && !is_known).then(|| title().into()),
        told: &[],
    }
}

/// The changes of files in the content of a call.
pub(super) fn changes(call: &Value) -> Vec<FileChange> {
    list(call, "content")
        .iter()
        .filter(|part| string(part, "type") == Some("diff"))
        .filter_map(|part| {
            let before = string(part, "oldText").filter(|text| !text.is_empty());
            Some(FileChange {
                path: string(part, "path")?.into(),
                kind: if before.is_some() {
                    FileChangeKind::Modified
                } else {
                    FileChangeKind::Added
                },
                diff: Diff::Texts {
                    before: before.unwrap_or_default().into(),
                    after: string(part, "newText").unwrap_or_default().into(),
                },
            })
        })
        .collect()
}

fn images(call: &Value) -> Vec<Image> {
    list(call, "content")
        .iter()
        .filter_map(|part| image(part.get("content")?))
        .collect()
}

/// The image of a block of content.
pub(super) fn image(block: &Value) -> Option<Image> {
    if string(block, "type") != Some("image") {
        return None;
    }
    let bytes = string(block, "data")
        .filter(|data| !data.is_empty())
        .and_then(|data| BASE64_STANDARD.decode(data).ok());
    let source = match (bytes, string(block, "uri")) {
        (Some(bytes), _) => ImageSource::Data {
            media_type: string(block, "mimeType").unwrap_or_default().into(),
            bytes: bytes.into(),
        },
        (None, Some(address)) if address.starts_with("https://") => {
            ImageSource::Remote(address.into())
        }
        _ => ImageSource::Missing,
    };
    Some(Image { source, name: None })
}

/// The complete input for a permission whose tool is not known.
pub(super) fn input(call: &Value) -> Text {
    pretty(call.get("rawInput").unwrap_or(&Value::Null))
}
