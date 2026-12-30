//! Model, effort and mode, commands and skills.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::content::str_of;
use crate::options::{tidy_description, usable_name};
use crate::{
    AgentOption, Command, CommandId, CommandKind, Maker, OptionKind, OptionValue, Price, Provider,
    Text, ValueId,
};

const BUILTIN: &str = "builtin:";
const COMMAND: &str = "command:";
const SKILL: &str = "skill:";
/// Shows the servers.
pub(super) const SERVERS: &str = "mcps";
/// The service's own word for no variant chosen.
const NO_VARIANT: &str = "default";

/// Commands of OpenCode's own interface that the service carries out, but does
/// not report in its command list.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Builtin {
    Compact,
    Rename,
}

impl Builtin {
    const ALL: [Self; 2] = [Self::Compact, Self::Rename];

    fn name(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Rename => "rename",
        }
    }

    fn of_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|builtin| builtin.name().eq_ignore_ascii_case(name))
    }

    fn command(self) -> Command {
        let (description, hint) = match self {
            Self::Compact => ("Compact the conversation to free context", None),
            Self::Rename => ("Rename the conversation", Some("[name]")),
        };
        Command {
            id: format!("{BUILTIN}{}", self.name()).into(),
            kind: CommandKind::Command,
            name: self.name().into(),
            description: description.into(),
            hint: hint.map(Text::from),
            aliases: Vec::new(),
        }
    }
}

/// What the service offers in one folder.
#[derive(Default, PartialEq)]
pub(super) struct Offer {
    pub(super) models: Vec<Value>,
    pub(super) providers: Vec<Value>,
    pub(super) agents: Vec<Value>,
    pub(super) commands: Vec<Value>,
    pub(super) skills: Vec<Value>,
    /// The model of a conversation that has not chosen one.
    pub(super) model: Value,
}

/// What the conversation uses. `Null` where it has chosen nothing.
#[derive(Default, Clone, PartialEq)]
pub(super) struct InUse {
    pub(super) agent: Option<String>,
    pub(super) model: Value,
}

pub(super) fn skill_id(skill: &str) -> CommandId {
    format!("{SKILL}{skill}").into()
}

/// A command or skill by the identifier that was reported for it.
pub(super) enum Chosen<'a> {
    Builtin(Builtin),
    Command(&'a str),
    Skill(&'a str),
}

pub(super) fn chosen(id: &CommandId) -> Option<Chosen<'_>> {
    let id = id.as_str();
    if let Some(command) = id.strip_prefix(COMMAND) {
        return Some(Chosen::Command(command));
    }
    if let Some(skill) = id.strip_prefix(SKILL) {
        return Some(Chosen::Skill(skill));
    }
    let name = id.strip_prefix(BUILTIN)?;
    Builtin::of_name(name).map(Chosen::Builtin)
}

fn model_id(model: &Value) -> Option<String> {
    let provider = str_of(model, "providerID")?;
    Some(format!("{provider}/{}", str_of(model, "id")?))
}

impl Offer {
    /// Whether any provider can answer.
    pub(super) fn has_models(&self) -> bool {
        self.models.iter().any(|model| model["enabled"] != false)
    }

    fn agent<'a>(&'a self, used: &'a InUse) -> Option<&'a str> {
        used.agent
            .as_deref()
            .or_else(|| self.modes().next().and_then(|agent| str_of(agent, "id")))
    }

    fn modes(&self) -> impl Iterator<Item = &Value> {
        self.agents
            .iter()
            .filter(|agent| agent["mode"] != "subagent" && agent["hidden"] != true)
    }

    /// The model that answers: the conversation's, its agent's or the default.
    pub(super) fn model<'a>(&'a self, used: &'a InUse) -> &'a Value {
        if !used.model.is_null() {
            return &used.model;
        }
        let agent = self.agent(used);
        let agent = self
            .agents
            .iter()
            .find(|known| known["id"].as_str() == agent);
        match agent.map(|agent| &agent["model"]) {
            Some(model) if !model.is_null() => model,
            _ => &self.model,
        }
    }

    fn known_model(&self, id: &str) -> Option<&Value> {
        self.models
            .iter()
            .find(|model| model["enabled"] != false && model_id(model).as_deref() == Some(id))
    }

    /// The name of a model that a subagent uses, and its effort when one was
    /// chosen.
    pub(super) fn told(&self, model: &Value) -> (Option<Text>, Option<Text>) {
        let Some(id) = model_id(model) else {
            return (None, None);
        };
        let known = self.known_model(&id).and_then(name);
        let effort = str_of(model, "variant").filter(|effort| *effort != NO_VARIANT);
        (Some(known.unwrap_or(&id).into()), effort.map(Text::from))
    }

    /// The size of a model's context, in tokens.
    pub(super) fn context(&self, model: &Value) -> Option<u64> {
        let model = model_id(model)?;
        let known = self
            .models
            .iter()
            .find(|known| model_id(known).as_deref() == Some(&model))?;
        context(known)
    }

    fn efforts(&self, model: &Value) -> Vec<&str> {
        let known = model_id(model).and_then(|id| self.known_model(&id));
        let variants = known.and_then(|known| known["variants"].as_array());
        variants
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|variant| str_of(variant, "id"))
            .collect()
    }

    /// The models in the order of OpenCode's own list: its own providers
    /// first, the others by name, and in each the free ones first. One that is
    /// deprecated is left out while it is not in use.
    fn model_values(&self, used: Option<&str>) -> Vec<OptionValue> {
        let providers: HashMap<&str, &Value> = self
            .providers
            .iter()
            .filter_map(|provider| Some((str_of(provider, "id")?, provider)))
            .collect();
        let mut models: Vec<_> = self
            .models
            .iter()
            .filter(|model| model["enabled"] != false)
            .filter_map(|model| {
                let id = model_id(model)?;
                if model["status"] == "deprecated" && used != Some(&id) {
                    return None;
                }
                let provider = str_of(model, "providerID")?;
                let known = providers.get(provider).copied();
                let told = known.and_then(name).unwrap_or(provider);
                let mut value = OptionValue::new(id, name(model)?);
                value.model.maker = ["family", "id", "modelID"]
                    .iter()
                    .find_map(|key| Maker::of(str_of(model, key)?));
                value.model.context = context(model);
                value.model.price = price(model);
                value.model.provider = Some(Provider {
                    id: provider.into(),
                    name: told.into(),
                    known_as: str_of(model, "canonical")
                        .or_else(|| str_of(known?, "canonical"))
                        .map(Into::into),
                });
                let rank = match provider {
                    "opencode-go" => 0,
                    "opencode" => 1,
                    _ => 2,
                };
                let paid = value.model.price != Some(Price::Free);
                Some(((rank, told.to_lowercase(), provider, paid), value))
            })
            .collect();
        models.sort_by(|(one, _), (other, _)| one.cmp(other));
        models.into_iter().map(|(_, value)| value).collect()
    }

    pub(super) fn options(&self, used: &InUse) -> Vec<AgentOption> {
        let model = self.model(used);
        let used_id = model_id(model);
        let mut options = vec![AgentOption::new(
            OptionKind::Model,
            used_id.as_deref().map(ValueId::from),
            self.model_values(used_id.as_deref()),
        )];

        let efforts = self.efforts(model);
        if !efforts.is_empty() {
            let mut values: Vec<OptionValue> = efforts
                .iter()
                .map(|effort| OptionValue::new(*effort, capitalized(effort)))
                .collect();
            if !efforts.contains(&NO_VARIANT) {
                values.insert(0, OptionValue::new(NO_VARIANT, "Default"));
            }
            let current = str_of(model, "variant").unwrap_or(NO_VARIANT);
            options.push(AgentOption::new(
                OptionKind::Effort,
                Some(current.into()),
                values,
            ));
        }

        let modes = self
            .modes()
            .filter_map(|agent| {
                let mut value = OptionValue::new(str_of(agent, "id")?, name(agent)?);
                value.description = str_of(agent, "description").map(Text::from);
                Some(value)
            })
            .collect();
        options.push(AgentOption::new(
            OptionKind::Mode,
            self.agent(used).map(ValueId::from),
            modes,
        ));
        options
    }

    /// The use after a change; `None` when the value is not offered. The
    /// service takes any value, also one that no answer can come from.
    pub(super) fn change(&self, used: &InUse, kind: OptionKind, value: &str) -> Option<InUse> {
        let mut used = used.clone();
        match kind {
            OptionKind::Model => {
                let known = self.known_model(value)?;
                let effort = str_of(self.model(&used), "variant")
                    .filter(|effort| self.efforts(known).contains(effort))
                    .map(str::to_owned);
                used.model = json!({ "id": known["id"], "providerID": known["providerID"] });
                if let Some(effort) = effort {
                    used.model["variant"] = effort.into();
                }
            }
            OptionKind::Effort => {
                let model = self.model(&used);
                let efforts = self.efforts(model);
                let mut changed = json!({ "id": model["id"], "providerID": model["providerID"] });
                if efforts.contains(&value) {
                    changed["variant"] = value.into();
                } else if value != NO_VARIANT || efforts.is_empty() {
                    return None;
                }
                used.model = changed;
            }
            OptionKind::Mode => {
                self.modes()
                    .find(|agent| agent["id"].as_str() == Some(value))?;
                used.agent = Some(value.to_owned());
            }
            OptionKind::Permission => return None,
        }
        Some(used)
    }

    pub(super) fn commands(&self) -> Vec<Command> {
        let command = |prefix: &str, id: &str, kind, value: &Value| Command {
            id: format!("{prefix}{id}").into(),
            kind,
            name: id.into(),
            description: tidy_description(str_of(value, "description").unwrap_or_default()),
            hint: None,
            aliases: Vec::new(),
        };
        let mut seen: HashSet<String> = std::iter::once(SERVERS.to_lowercase())
            .chain(
                Builtin::ALL
                    .into_iter()
                    .map(|builtin| builtin.name().to_lowercase()),
            )
            .collect();
        let builtins = Builtin::ALL.into_iter().map(Builtin::command);
        let mut commands = Vec::new();
        for value in &self.commands {
            let Some(name) = str_of(value, "name").and_then(usable_name) else {
                continue;
            };
            // The chat has a function for that one, or a namesake came first.
            if !seen.insert(name.to_lowercase()) {
                continue;
            }
            commands.push(command(COMMAND, name, CommandKind::Command, value));
        }
        let mut skills = Vec::new();
        for value in &self.skills {
            let Some(id) = str_of(value, "id").and_then(usable_name) else {
                continue;
            };
            // OpenCode's own commands win over a skill of the same name.
            if !seen.insert(id.to_lowercase()) {
                continue;
            }
            skills.push(command(SKILL, id, CommandKind::Skill, value));
        }
        builtins.chain(commands).chain(skills).collect()
    }
}

/// What the chat uses of each command or skill the service lists: its name
/// and description only.
pub(super) fn trim_commands(values: Vec<Value>) -> Vec<Value> {
    trim_listing(values, "name")
}

pub(super) fn trim_skills(values: Vec<Value>) -> Vec<Value> {
    trim_listing(values, "id")
}

fn trim_listing(values: Vec<Value>, key: &str) -> Vec<Value> {
    values
        .into_iter()
        .filter_map(|value| {
            let name = usable_name(str_of(&value, key)?)?;
            let description =
                tidy_description(str_of(&value, "description").unwrap_or_default()).into_string();
            let mut entry = serde_json::Map::new();
            entry.insert(key.to_owned(), Value::String(name.to_owned()));
            entry.insert("description".to_owned(), Value::String(description));
            Some(Value::Object(entry))
        })
        .collect()
}

fn context(model: &Value) -> Option<u64> {
    let size = model["limit"]["context"].as_u64();
    size.filter(|size| *size > 0)
}

/// What the model costs. A subscription covers one without a price.
fn price(model: &Value) -> Option<Price> {
    let costs = model["cost"].as_array()?;
    let millionths = |cost: &Value, key: &str| {
        let dollars = cost[key].as_f64().filter(|dollars| *dollars >= 0.0)?;
        Some((dollars * 1e6).round() as u64)
    };
    // A tier begins above its size; one that no request reaches costs nobody.
    let limit = &model["limit"];
    let sizes = ["input", "context"].map(|key| limit[key].as_u64().filter(|size| *size > 0));
    let most = sizes.into_iter().flatten().min().unwrap_or(u64::MAX);
    let mut prices = Vec::new();
    for cost in costs {
        let above = cost["tier"]["size"].as_u64();
        if above.is_none_or(|above| above < most) {
            prices.push((millionths(cost, "input")?, millionths(cost, "output")?));
        }
    }
    let input = prices.iter().map(|(input, _)| *input).min()?;
    let output = prices.iter().map(|(_, output)| *output).min()?;
    if prices.iter().all(|price| *price == (0, 0)) {
        return Some(Price::Free);
    }
    Some(Price::Tokens {
        input,
        output,
        from: prices.iter().any(|price| *price != (input, output)),
    })
}

fn name(value: &Value) -> Option<&str> {
    str_of(value, "name")
        .filter(|name| !name.is_empty())
        .or_else(|| str_of(value, "id"))
}

fn capitalized(word: &str) -> String {
    let mut letters = word.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}
