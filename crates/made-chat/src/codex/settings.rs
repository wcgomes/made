//! Model, effort, working mode, permission mode, commands and skills.

use serde_json::{json, Map, Value};

use super::content::{flag, list, string};
use crate::options::{tidy_description, tidy_hint, usable_name};
use crate::{AgentOption, Command, CommandKind, OptionKind, OptionValue, Text, ValueId};

/// The permission modes that Codex's own interface offers. An identifier is
/// the approval policy and the sandbox, and names a reviewer that decides in
/// place of the user.
const PERMISSIONS: [(&str, &str, &str); 4] = [
    (
        "on-request/read-only",
        "Read only",
        "Reads files; asks before edits and the internet",
    ),
    (
        "on-request/workspace-write",
        "Default",
        "Works in the folder; asks before anything outside it and the internet",
    ),
    (
        "on-request/workspace-write/auto_review",
        "Auto review",
        "As Default, but another agent decides instead of you",
    ),
    (
        "never/danger-full-access",
        "Full access",
        "Runs everything without asking and without a sandbox",
    ),
];

const MODES: [(&str, &str, &str); 2] = [
    ("default", "Default", "Works on the task"),
    ("plan", "Plan", "Explores and plans, changes nothing"),
];

const SANDBOXES: [(&str, &str); 4] = [
    ("read-only", "readOnly"),
    ("workspace-write", "workspaceWrite"),
    ("danger-full-access", "dangerFullAccess"),
    ("external-sandbox", "externalSandbox"),
];

struct Model {
    id: String,
    name: String,
    description: Option<String>,
    hidden: bool,
    effort: Option<String>,
    efforts: Vec<String>,
}

/// What is set, and what can be.
#[derive(Default)]
pub(super) struct Settings {
    models: Vec<Model>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
    approval: Value,
    reviewer: Option<String>,
    sandbox: Value,
    /// Sandboxes in use so far, with the folders that the user configured.
    sandboxes: Vec<Value>,
    /// Permission modes in use so far that are none of [`PERMISSIONS`].
    own: Vec<String>,
}

impl Settings {
    pub(super) fn set_models(&mut self, models: &[Value]) {
        self.models = models
            .iter()
            .filter_map(|model| {
                let id = string(model, "model")?.to_owned();
                Some(Model {
                    name: string(model, "displayName").unwrap_or(&id).to_owned(),
                    description: string(model, "description").map(str::to_owned),
                    hidden: flag(model, "hidden"),
                    effort: string(model, "defaultReasoningEffort").map(str::to_owned),
                    efforts: list(model, "supportedReasoningEfforts")
                        .iter()
                        .filter_map(|effort| string(effort, "reasoningEffort"))
                        .map(str::to_owned)
                        .collect(),
                    id,
                })
            })
            .collect();
    }

    /// The name in the list of a model that a subagent uses, or `model` when
    /// the list does not have it.
    pub(super) fn model_name(&self, model: &str) -> Text {
        self.models
            .iter()
            .find(|known| known.id == model)
            .map_or(model, |known| &known.name)
            .into()
    }

    /// Takes over what Codex reports, or what it accepted: the names differ a
    /// little between its messages. What is missing stays.
    pub(super) fn read(&mut self, settings: &Value) {
        let own = |key| string(settings, key).map(str::to_owned);
        let set = |key: &str| settings.get(key).is_some();
        if let Some(mode) = settings
            .get("collaborationMode")
            .filter(|mode| mode.is_object())
        {
            self.mode = string(mode, "mode").map(str::to_owned);
            let chosen = mode.get("settings").unwrap_or(&Value::Null);
            self.model = string(chosen, "model").map_or(self.model.take(), |id| Some(id.into()));
            self.effort = string(chosen, "reasoning_effort").map(str::to_owned);
        }
        self.model = own("model").or(self.model.take());
        for key in ["effort", "reasoningEffort"] {
            if set(key) {
                self.effort = own(key);
            }
        }
        if let Some(approval) = settings.get("approvalPolicy") {
            self.approval = approval.clone();
        }
        self.reviewer = own("approvalsReviewer").or(self.reviewer.take());
        for key in ["sandbox", "sandboxPolicy"] {
            if let Some(sandbox) = settings.get(key) {
                self.sandbox = sandbox.clone();
                self.sandboxes.retain(|known| kind(known) != kind(sandbox));
                self.sandboxes.push(sandbox.clone());
            }
        }
        if let Some(id) = self.permission() {
            let is_known = PERMISSIONS.iter().any(|(known, ..)| *known == id);
            if !is_known && !self.own.contains(&id) {
                self.own.push(id);
            }
        }
    }

    fn permission(&self) -> Option<String> {
        let approval = match &self.approval {
            Value::String(policy) => policy.as_str(),
            Value::Object(_) => "granular",
            _ => return None,
        };
        let sandbox = kind(&self.sandbox)?;
        Some(match self.reviewer.as_deref() {
            None | Some("user") => format!("{approval}/{sandbox}"),
            Some(reviewer) => format!("{approval}/{sandbox}/{reviewer}"),
        })
    }

    fn in_use(&self, option: OptionKind) -> Option<String> {
        match option {
            OptionKind::Model => self.model.clone(),
            OptionKind::Effort => self.effort.clone(),
            OptionKind::Mode => Some(self.mode.clone().unwrap_or_else(|| "default".to_owned())),
            OptionKind::Permission => self.permission(),
        }
    }

    /// The change that sets `option`, for Codex. `None` for a value that it
    /// cannot take.
    fn change(&self, option: OptionKind, value: &str) -> Option<Map<String, Value>> {
        let change = match option {
            OptionKind::Model => {
                let mut change = json!({ "model": value });
                let model = self.models.iter().find(|model| model.id == value);
                if let Some(model) = model {
                    let fits = self.effort.as_ref().is_some_and(|effort| {
                        model.efforts.is_empty() || model.efforts.contains(effort)
                    });
                    if let (false, Some(effort)) = (fits, &model.effort) {
                        change["effort"] = effort.as_str().into();
                    }
                }
                change
            }
            OptionKind::Effort => json!({ "effort": value }),
            OptionKind::Mode => {
                MODES.iter().find(|(id, ..)| *id == value)?;
                self.mode_change(value)?
            }
            OptionKind::Permission => {
                let mut parts = value.split('/');
                let approval = match parts.next()? {
                    policy @ ("untrusted" | "on-request" | "never") => policy.into(),
                    "granular" if self.approval.is_object() => self.approval.clone(),
                    _ => return None,
                };
                let sandbox = parts.next()?;
                let reviewer = parts.next().unwrap_or("user");
                let (_, name) = SANDBOXES.iter().find(|(id, _)| *id == sandbox)?;
                let known = self
                    .sandboxes
                    .iter()
                    .find(|known| kind(known) == Some(sandbox));
                json!({
                    "approvalPolicy": approval,
                    "approvalsReviewer": reviewer,
                    "sandboxPolicy": known.cloned().unwrap_or_else(|| json!({ "type": name })),
                })
            }
        };
        match change {
            Value::Object(change) => Some(change),
            _ => None,
        }
    }

    /// The change to a working mode, in which the model has to be named.
    pub(super) fn mode_change(&self, mode: &str) -> Option<Value> {
        Some(json!({ "collaborationMode": {
            "mode": mode,
            "settings": {
                "model": self.model.as_ref()?,
                "reasoning_effort": self.effort,
                "developer_instructions": null,
            },
        }}))
    }

    /// One change for all of `wanted` that is not in use, and those that
    /// cannot be set.
    pub(super) fn changes(
        &self,
        wanted: &[(OptionKind, ValueId)],
    ) -> (Map<String, Value>, Vec<OptionKind>) {
        let mut change = Map::new();
        let mut refused = Vec::new();
        for (option, value) in wanted {
            if self.in_use(*option).as_deref() == Some(value.as_str()) {
                continue;
            }
            match self.change(*option, value.as_str()) {
                Some(more) => change.extend(more),
                None => refused.push(*option),
            }
        }
        // The mode repeats the model and the effort, and goes before them.
        let (model, effort) = (change.get("model").cloned(), change.get("effort").cloned());
        if let Some(settings) = change
            .get_mut("collaborationMode")
            .and_then(|mode| mode.get_mut("settings"))
        {
            if let Some(model) = model {
                settings["model"] = model;
            }
            if let Some(effort) = effort {
                settings["reasoning_effort"] = effort;
            }
        }
        (change, refused)
    }

    pub(super) fn options(&self) -> Vec<AgentOption> {
        let used = self.model.as_deref();
        let mut models: Vec<_> = self
            .models
            .iter()
            .filter(|model| !model.hidden || used == Some(&model.id))
            .map(|model| {
                let value = described(&model.id, &model.name, model.description.as_deref());
                value.made_by(&model.id)
            })
            .collect();
        let current = self
            .models
            .iter()
            .find(|model| used == Some(model.id.as_str()));
        if let (Some(model), None) = (used, current) {
            // One that the user configured and the list does not have.
            models.push(OptionValue::new(model, model).made_by(model));
        }
        let mut efforts: Vec<_> = current
            .map_or(&[][..], |model| &model.efforts)
            .iter()
            .map(|effort| OptionValue::new(effort.as_str(), effort_name(effort)))
            .collect();
        if let Some(effort) = &self.effort {
            let known = efforts
                .iter()
                .any(|value| value.id.as_str() == effort.as_str());
            if !known && current.is_none() {
                efforts.push(OptionValue::new(effort.as_str(), effort_name(effort)));
            }
        }
        let modes = MODES
            .iter()
            .map(|(id, name, description)| described(id, name, Some(description)))
            .collect();
        let offered = PERMISSIONS
            .iter()
            .map(|(id, name, description)| described(id, name, Some(description)));
        let own = self
            .own
            .iter()
            .map(|id| described(id, "Custom", Some(&id.replace('/', ", "))));
        let permissions = offered
            .chain(own)
            .map(|mut value| {
                value.skips_approvals = skips_approvals(value.id.as_str());
                value
            })
            .collect();
        let current = |option| self.in_use(option).map(ValueId::from);
        vec![
            AgentOption::new(OptionKind::Model, current(OptionKind::Model), models),
            AgentOption::new(OptionKind::Effort, current(OptionKind::Effort), efforts),
            AgentOption::new(OptionKind::Mode, current(OptionKind::Mode), modes),
            AgentOption::new(
                OptionKind::Permission,
                current(OptionKind::Permission),
                permissions,
            ),
        ]
    }
}

fn kind(sandbox: &Value) -> Option<&'static str> {
    let name = string(sandbox, "type")?;
    SANDBOXES
        .iter()
        .find(|(_, known)| *known == name)
        .map(|(id, _)| *id)
}

/// Whether the user is not asked, or commands run outside a sandbox of Codex.
fn skips_approvals(permission: &str) -> bool {
    let mut parts = permission.split('/');
    parts.next() == Some("never")
        || matches!(
            parts.next(),
            Some("danger-full-access" | "external-sandbox")
        )
        || parts.next().is_some()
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

pub(super) const COMPACT: &str = "compact";
pub(super) const REVIEW: &str = "review";

/// A skill as Codex wants it named in a message.
struct Skill {
    name: String,
    path: String,
    description: String,
}

/// The commands that work without Codex's own interface, and the skills.
#[derive(Default)]
pub(super) struct Catalog {
    skills: Vec<Skill>,
}

impl Catalog {
    pub(super) fn set_skills(&mut self, folders: &[Value]) {
        self.skills.clear();
        for skill in folders.iter().flat_map(|folder| list(folder, "skills")) {
            let (Some(name), Some(path)) = (
                string(skill, "name").and_then(usable_name),
                string(skill, "path"),
            ) else {
                continue;
            };
            let known = self.skills.iter().any(|known| known.name == name);
            if flag(skill, "enabled") && !known {
                let short = skill
                    .get("interface")
                    .and_then(|about| string(about, "shortDescription"))
                    .or_else(|| string(skill, "shortDescription"));
                self.skills.push(Skill {
                    name: name.to_owned(),
                    path: path.to_owned(),
                    description: tidy_description(
                        short
                            .or_else(|| string(skill, "description"))
                            .unwrap_or_default(),
                    )
                    .into_string(),
                });
            }
        }
    }

    /// The part of a message that runs a skill.
    pub(super) fn skill(&self, name: &str) -> Option<Value> {
        let skill = self.skills.iter().find(|skill| skill.name == name)?;
        Some(json!({ "type": "skill", "name": skill.name, "path": skill.path }))
    }

    pub(super) fn commands(&self) -> Vec<Command> {
        let command = |name: &str, description: &str, hint: Option<&str>| Command {
            id: name.into(),
            kind: CommandKind::Command,
            name: name.into(),
            description: tidy_description(description),
            hint: hint.and_then(tidy_hint),
            aliases: Vec::new(),
        };
        let mut commands = vec![
            command(COMPACT, "Shorten the conversation it works from", None),
            command(
                REVIEW,
                "Review the changes that are not committed",
                Some("[what to review instead]"),
            ),
        ];
        commands.extend(
            self.skills
                .iter()
                .filter(|skill| ![COMPACT, REVIEW].contains(&skill.name.as_str()))
                .map(|skill| Command {
                    id: skill.name.as_str().into(),
                    kind: CommandKind::Skill,
                    name: skill.name.as_str().into(),
                    description: skill.description.as_str().into(),
                    hint: None,
                    aliases: Vec::new(),
                }),
        );
        commands
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Maker, ModelFacts};

    #[test]
    fn a_model_tells_its_maker_and_nothing_else() {
        let mut settings = Settings {
            model: Some("local/unknown".into()),
            ..Settings::default()
        };
        let model = json!({ "model": "gpt-6-sol", "displayName": "GPT-6 Sol", "hidden": false,
            "defaultReasoningEffort": "low", "supportedReasoningEfforts": [] });
        settings.set_models(&[model]);
        let options = settings.options();
        let facts: Vec<_> = options[0].values.iter().map(|value| &value.model).collect();
        let openai = ModelFacts {
            maker: Some(Maker::OpenAi),
            ..ModelFacts::default()
        };
        assert_eq!(facts, [&openai, &ModelFacts::default()]);
    }
}
