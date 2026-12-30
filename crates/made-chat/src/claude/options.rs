//! Model, effort, permission mode, commands and skills.

use serde_json::Value;

use super::tools::{flag, list, string};
use crate::options::{tidy_description, tidy_hint, usable_name};
use crate::{AgentOption, Command, CommandKind, OptionKind, OptionValue, Text, ValueId};

/// The modes with Claude Code's names for them, in the order of its interface.
const MODES: [(&str, &str, &str); 6] = [
    ("default", "Default", "Asks before edits and commands"),
    (
        "acceptEdits",
        "Accept edits",
        "Edits files in the folder without asking",
    ),
    ("plan", "Plan", "Reads and plans, changes nothing"),
    (
        "dontAsk",
        "Don't ask",
        "Refuses what the rules do not already allow",
    ),
    (
        "auto",
        "Auto",
        "Runs without asking, with a check in the background",
    ),
    (
        BYPASS,
        "Bypass permissions",
        "Runs everything without asking",
    ),
];

pub(super) const BYPASS: &str = "bypassPermissions";

pub(super) fn mode_name(mode: &str) -> Option<&'static str> {
    MODES
        .iter()
        .find(|(id, ..)| *id == mode)
        .map(|(_, name, _)| *name)
}

pub(super) fn skips_approvals(mode: &str) -> bool {
    matches!(mode, BYPASS | "auto")
}

pub(super) struct Model {
    value: String,
    resolved: Option<String>,
    name: String,
    description: Option<String>,
    efforts: Vec<String>,
    auto: bool,
}

/// What is set, and what can be.
#[derive(Default)]
pub(super) struct Settings {
    pub models: Vec<Model>,
    /// The model the user chose, by its value in the list.
    pub chosen: Option<String>,
    /// The complete name of the model in use.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
    /// Claude Code changes to this mode only when it began in it.
    pub bypass: bool,
}

impl Settings {
    pub(super) fn set_models(&mut self, models: &[Value]) {
        self.models = models
            .iter()
            .filter_map(|model| {
                let value = string(model, "value")?.to_owned();
                Some(Model {
                    name: string(model, "displayName").unwrap_or(&value).to_owned(),
                    resolved: string(model, "resolvedModel").map(str::to_owned),
                    description: string(model, "description").map(str::to_owned),
                    efforts: list(model, "supportedEffortLevels")
                        .iter()
                        .filter_map(|level| level.as_str().map(str::to_owned))
                        .collect(),
                    auto: flag(model, "supportsAutoMode"),
                    value,
                })
            })
            .collect();
    }

    /// The entry in use. Several stand for the same model: the one that was
    /// chosen goes first.
    fn current(&self) -> Option<&Model> {
        let is_used = |model: &&Model| {
            self.model.is_none()
                || model.resolved == self.model
                || self.model == Some(model.value.clone())
        };
        let chosen = self.chosen.as_ref();
        self.models
            .iter()
            .find(|model| Some(&model.value) == chosen && is_used(model))
            .or_else(|| {
                self.model.as_ref()?;
                self.models.iter().find(is_used)
            })
    }

    /// The name in the list of a model that a subagent uses, or `model` when
    /// the list does not have it. The entry for the default says nothing.
    pub(super) fn model_name(&self, model: &str) -> Text {
        self.models
            .iter()
            .filter(|known| known.value != "default")
            .find(|known| known.resolved.as_deref() == Some(model) || known.value == model)
            .map_or(model, |known| &known.name)
            .into()
    }

    /// The effort, where the model in use has one.
    pub(super) fn effort_in_use(&self) -> Option<&str> {
        self.current().filter(|model| !model.efforts.is_empty())?;
        self.effort.as_deref()
    }

    pub(super) fn options(&self) -> Vec<AgentOption> {
        let current = self.current();
        let mut models: Vec<_> = self
            .models
            .iter()
            .map(|model| {
                let value = described(&model.value, &model.name, model.description.as_deref());
                value.made_by(model.resolved.as_ref().unwrap_or(&model.value))
            })
            .collect();
        let used = match (current, &self.model) {
            (Some(model), _) => Some(ValueId::from(model.value.as_str())),
            // One that the user configured and the list does not have.
            (None, Some(model)) => {
                models.push(OptionValue::new(model.as_str(), model.as_str()).made_by(model));
                Some(model.as_str().into())
            }
            (None, None) => None,
        };
        let efforts = current.map_or(&[][..], |model| &model.efforts);
        let efforts = efforts
            .iter()
            .map(|effort| OptionValue::new(effort.as_str(), effort_name(effort)))
            .collect();
        let auto = current.is_some_and(|model| model.auto);
        let mode = self.mode.as_deref();
        let modes = MODES
            .iter()
            .filter(|(id, ..)| {
                mode == Some(id) || (*id != "auto" || auto) && (*id != BYPASS || self.bypass)
            })
            .map(|(id, name, description)| {
                let mut value = described(id, name, Some(description));
                value.skips_approvals = skips_approvals(id);
                value
            })
            .collect();
        vec![
            AgentOption::new(OptionKind::Model, used, models),
            AgentOption::new(
                OptionKind::Effort,
                self.effort.as_deref().map(ValueId::from),
                efforts,
            ),
            AgentOption::new(OptionKind::Permission, mode.map(ValueId::from), modes),
        ]
    }
}

fn described(id: &str, name: &str, description: Option<&str>) -> OptionValue {
    let mut value = OptionValue::new(id, name);
    value.description = description.filter(|text| !text.is_empty()).map(Text::from);
    value
}

fn effort_name(effort: &str) -> String {
    match effort {
        "xhigh" => "Extra high".to_owned(),
        _ => {
            let mut letters = effort.chars();
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect())
                .unwrap_or_default()
        }
    }
}

/// Shows the servers. The connection has a function for it, so it is no
/// command of the list.
pub(super) const SERVERS: &str = "mcp";

/// Commands that the program uses itself.
const HIDDEN: [&str; 4] = [
    SERVERS,
    "__remote-workflow",
    "workflow-launch-exec",
    "auto-mode-setup",
];

/// Commands that work only in the program's own interface. More come with the
/// first answer.
pub(super) const TERMINAL: [&str; 4] = ["doctor", "color", "focus", "reload-plugins"];

/// The commands and skills as last reported.
#[derive(Default)]
pub(super) struct Catalog {
    commands: Vec<Value>,
    skills: Vec<String>,
    slash: Vec<String>,
    terminal: Vec<String>,
}

fn aliases_of(command: &Value) -> Vec<&str> {
    list(command, "aliases")
        .iter()
        .filter_map(Value::as_str)
        .filter_map(usable_name)
        .collect()
}

fn is_hidden(name: &str, aliases: &[&str]) -> bool {
    HIDDEN.contains(&name) || aliases.iter().any(|alias| HIDDEN.contains(alias))
}

impl Catalog {
    pub(super) fn set_commands(&mut self, commands: &[Value]) {
        self.commands = commands.to_vec();
    }

    /// From the message that begins an answer.
    pub(super) fn set_kinds(&mut self, begin: &Value) {
        let names = |key: &str| {
            list(begin, key)
                .iter()
                .filter_map(Value::as_str)
                .filter_map(usable_name)
                .map(str::to_owned)
                .collect()
        };
        self.skills = names("skills");
        self.slash = names("slash_commands");
        self.terminal = names("terminal_slash_commands");
    }

    fn is_terminal(&self, name: &str, aliases: &[&str]) -> bool {
        let known = |name: &str| {
            TERMINAL.contains(&name) || self.terminal.iter().any(|known| known == name)
        };
        known(name) || aliases.iter().any(|alias| known(alias))
    }

    pub(super) fn commands(&self) -> Vec<Command> {
        self.commands
            .iter()
            .filter_map(|command| {
                let name = string(command, "name").and_then(usable_name)?;
                let aliases = aliases_of(command);
                if is_hidden(name, &aliases) || self.is_terminal(name, &aliases) {
                    return None;
                }
                let is_skill = self.skills.iter().any(|skill| skill == name)
                    || (self.slash.iter().all(|slash| slash != name) && !flag(command, "builtin"));
                Some(Command {
                    id: name.into(),
                    kind: if is_skill {
                        CommandKind::Skill
                    } else {
                        CommandKind::Command
                    },
                    name: name.into(),
                    description: tidy_description(
                        string(command, "description").unwrap_or_default(),
                    ),
                    hint: string(command, "argumentHint").and_then(tidy_hint),
                    aliases: aliases.into_iter().map(Text::from).collect(),
                })
            })
            .collect()
    }

    /// What works only in the agent's own interface, names and aliases both.
    pub(super) fn only_there(&self) -> Vec<Text> {
        let mut names: Vec<String> = Vec::new();
        let mut add = |name: &str| {
            if !name.is_empty() && !names.iter().any(|known| known == name) {
                names.push(name.to_owned());
            }
        };
        for command in &self.commands {
            let Some(name) = string(command, "name").and_then(usable_name) else {
                continue;
            };
            let aliases = aliases_of(command);
            if is_hidden(name, &aliases) || !self.is_terminal(name, &aliases) {
                continue;
            }
            add(name);
            for alias in aliases {
                add(alias);
            }
        }
        for name in &self.terminal {
            add(name);
        }
        names.into_iter().map(Text::from).collect()
    }
}
