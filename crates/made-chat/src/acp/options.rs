//! Model, effort and modes, and the commands and skills on offer.

use serde_json::{json, Value};

use super::{list, string, Agent, Change};
use crate::options::{tidy_description, tidy_hint, usable_name};
use crate::{AgentOption, Command, OptionKind, OptionValue, Text, ValueId};

/// The settings as the agent last told them.
#[derive(Default)]
pub(super) struct Settings {
    reported: Vec<Reported>,
    /// Those that only [`Agent::settings`] has.
    added: Vec<(OptionKind, Option<String>, Vec<OptionValue>)>,
    /// The context of the models, in tokens.
    sizes: Vec<(String, u64)>,
}

struct Reported {
    kind: OptionKind,
    /// The agent's name for it. `None` for the protocol's older list of modes.
    id: Option<String>,
    current: Option<String>,
    values: Vec<OptionValue>,
}

impl Settings {
    /// Reads the answer that opened the session. `mode` is the last one of the
    /// history, for an agent that does not report the mode in use.
    pub(super) fn begin(&mut self, agent: &dyn Agent, opened: &Value, mode: Option<&str>) {
        self.added = agent.settings();
        self.sizes = agent.sizes(opened);
        if let Some(mode) = mode {
            self.mode_is(mode);
        }
        self.configure(agent, list(opened, "configOptions"));
        let modes = opened.get("modes").unwrap_or(&Value::Null);
        let is_told = self.current(OptionKind::Permission).is_some();
        if !is_told && !list(modes, "availableModes").is_empty() {
            self.reported.push(Reported {
                kind: OptionKind::Permission,
                id: None,
                current: string(modes, "currentModeId").map(str::to_owned),
                values: list(modes, "availableModes")
                    .iter()
                    .filter_map(|mode| value(agent, mode, "id", true))
                    .collect(),
            });
        }
    }

    /// Takes over the complete list of settings.
    pub(super) fn configure(&mut self, agent: &dyn Agent, options: &[Value]) {
        self.reported.retain(|known| known.id.is_none());
        for option in options {
            let kind = match string(option, "category") {
                Some("model") => OptionKind::Model,
                Some("thought_level") => OptionKind::Effort,
                Some("mode") => OptionKind::Permission,
                _ => continue,
            };
            let Some(id) = string(option, "id") else {
                continue;
            };
            if self.reported.iter().any(|known| known.kind == kind) {
                continue;
            }
            let is_mode = kind == OptionKind::Permission;
            let read = |entry: &Value| {
                let mut value = value(agent, entry, "value", is_mode)?;
                if kind == OptionKind::Model {
                    let id = value.id.clone();
                    value = value.made_by(id.as_str());
                    let mut sizes = self.sizes.iter();
                    let size = sizes.find(|(model, _)| model == id.as_str());
                    value.model.context = size.map(|(_, size)| *size).filter(|size| *size > 0);
                }
                Some(value)
            };
            let values = list(option, "options")
                .iter()
                .flat_map(|entry| match entry.get("options") {
                    // A group with its values.
                    Some(_) => list(entry, "options").iter().filter_map(read).collect(),
                    None => read(entry).into_iter().collect::<Vec<_>>(),
                })
                .collect();
            self.reported.push(Reported {
                kind,
                id: Some(id.to_owned()),
                current: string(option, "currentValue").map(str::to_owned),
                values,
            });
        }
    }

    /// The agent works in another of the protocol's modes.
    pub(super) fn mode_is(&mut self, mode: &str) {
        let own = self
            .added
            .iter_mut()
            .find(|(kind, _, _)| *kind == OptionKind::Mode);
        if let Some((_, current, _)) = own {
            *current = Some(mode.to_owned());
        } else if let Some(known) = self
            .reported
            .iter_mut()
            .find(|known| known.kind == OptionKind::Permission)
        {
            known.current = Some(mode.to_owned());
        }
    }

    /// The name in the list of a model that a subagent uses, or `model` when
    /// the list does not have it.
    pub(super) fn model_name(&self, model: &str) -> Text {
        self.reported
            .iter()
            .filter(|known| known.kind == OptionKind::Model)
            .flat_map(|known| &known.values)
            .find(|value| value.id.as_str() == model)
            .map_or_else(|| model.into(), |value| value.name.clone())
    }

    pub(super) fn current(&self, kind: OptionKind) -> Option<&str> {
        let reported = self.reported.iter().find(|known| known.kind == kind);
        let added = || self.added.iter().find(|(known, _, _)| *known == kind);
        match reported {
            Some(known) => known.current.as_deref(),
            None => added()?.1.as_deref(),
        }
    }

    /// Notes a change that the agent took.
    pub(super) fn took(&mut self, kind: OptionKind, value: &str) {
        for known in self.reported.iter_mut().filter(|known| known.kind == kind) {
            known.current = Some(value.to_owned());
        }
        for (_, current, _) in self.added.iter_mut().filter(|(known, _, _)| *known == kind) {
            *current = Some(value.to_owned());
        }
    }

    /// How a setting is changed. `None` when the agent does not have it.
    pub(super) fn change(
        &self,
        agent: &dyn Agent,
        session: &str,
        kind: OptionKind,
        value: &str,
    ) -> Option<Change> {
        let Some(known) = self.reported.iter().find(|known| known.kind == kind) else {
            let mut change = agent.set(kind, value)?;
            let (Change::Ask(_, params) | Change::Tell(_, params)) = &mut change;
            params["sessionId"] = session.into();
            return Some(change);
        };
        Some(match &known.id {
            Some(id) => Change::Ask(
                "session/set_config_option",
                json!({ "sessionId": session, "configId": id, "value": value }),
            ),
            None => Change::Ask(
                "session/set_mode",
                json!({ "sessionId": session, "modeId": value }),
            ),
        })
    }

    pub(super) fn list(&self) -> Vec<AgentOption> {
        let id = |current: &Option<String>| current.as_deref().map(ValueId::from);
        let reported = self
            .reported
            .iter()
            .map(|known| AgentOption::new(known.kind, id(&known.current), known.values.clone()));
        let added = self
            .added
            .iter()
            .filter(|(kind, _, _)| self.reported.iter().all(|known| known.kind != *kind))
            .map(|(kind, current, values)| AgentOption::new(*kind, id(current), values.clone()));
        reported.chain(added).collect()
    }
}

fn value(agent: &dyn Agent, entry: &Value, id: &str, is_mode: bool) -> Option<OptionValue> {
    let id = string(entry, id)?;
    let mut value = OptionValue::new(id, string(entry, "name").unwrap_or(id));
    value.description = string(entry, "description").map(Text::from);
    value.skips_approvals = is_mode && agent.skips_approvals(id);
    Some(value)
}

pub(super) fn commands(agent: &dyn Agent, commands: &[Value]) -> Vec<Command> {
    commands
        .iter()
        .filter_map(|command| {
            let name = string(command, "name").and_then(usable_name)?;
            let kind = if string(command, "name") == Some(name) {
                agent.command(command)?
            } else {
                let mut command = command.clone();
                command["name"] = name.into();
                agent.command(&command)?
            };
            Some(Command {
                id: name.into(),
                kind,
                name: name.into(),
                description: tidy_description(string(command, "description").unwrap_or_default()),
                hint: command
                    .get("input")
                    .and_then(|input| string(input, "hint"))
                    .and_then(tidy_hint),
                aliases: Vec::new(),
            })
        })
        .collect()
}
