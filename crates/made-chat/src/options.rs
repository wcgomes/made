//! Model, effort and mode, and the commands the agent offers.

use crate::{ChatError, CommandId, ProviderId, Text, ValueId};
use serde::{Deserialize, Serialize};

/// A setting of the conversation with the values that the agent offers now.
/// One without values is not shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOption {
    pub kind: OptionKind,
    /// The value in use, also when the user's own configuration chose it.
    /// `None` when the agent does not tell.
    pub current: Option<ValueId>,
    pub values: Vec<OptionValue>,
    /// The agent can change it only as the default of later conversations
    /// too. The control says so before the change.
    pub changes_default: bool,
    #[serde(skip)]
    pub(crate) changing: Option<ValueId>,
    #[serde(skip)]
    pub(crate) refused: Option<ChatError>,
}

impl AgentOption {
    pub fn new(kind: OptionKind, current: Option<ValueId>, values: Vec<OptionValue>) -> Self {
        Self {
            kind,
            current,
            values,
            changes_default: false,
            changing: None,
            refused: None,
        }
    }

    pub fn current_value(&self) -> Option<&OptionValue> {
        let current = self.current.as_ref()?;
        self.values.iter().find(|value| value.id == *current)
    }

    /// The value asked for and not yet confirmed by the agent.
    pub fn changing(&self) -> Option<&ValueId> {
        self.changing.as_ref()
    }

    /// Why the last change was refused; `current` is still the earlier value.
    pub fn refused(&self) -> Option<&ChatError> {
        self.refused.as_ref()
    }
}

/// There is at most one option of each kind. An agent with one list for both
/// kinds of mode reports it as `Permission`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OptionKind {
    Model,
    Effort,
    /// How it works, such as planning or building.
    Mode,
    /// What it does without asking.
    Permission,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionValue {
    pub id: ValueId,
    pub name: Text,
    pub description: Option<Text>,
    /// In it the agent runs commands without asking: choosing it takes a
    /// confirmation, and it stays marked while in use.
    pub skips_approvals: bool,
    /// Of a model only.
    pub model: ModelFacts,
}

impl OptionValue {
    pub fn new(id: impl Into<ValueId>, name: impl Into<Text>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            description: None,
            skips_approvals: false,
            model: ModelFacts::default(),
        }
    }

    /// With the maker that `identifier`, the agent's whole name of the model,
    /// says.
    pub(crate) fn made_by(mut self, identifier: &str) -> Self {
        self.model.maker = Maker::of(identifier);
        self
    }
}

/// What the agent tells about a model. What it does not tell is `None`, and
/// comes from nowhere else.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFacts {
    /// Who sells the use of it, for an agent with models of several.
    pub provider: Option<Provider>,
    pub maker: Option<Maker>,
    /// The size of its context, in tokens.
    pub context: Option<u64>,
    pub price: Option<Price>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provider {
    pub id: ProviderId,
    pub name: Text,
    /// The known provider that one of the user's own stands for.
    pub known_as: Option<ProviderId>,
}

/// What a million tokens cost, in millionths of a US dollar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Price {
    Free,
    Tokens {
        input: u64,
        output: u64,
        /// A request with more context may cost more.
        from: bool,
    },
}

/// Who made a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Maker {
    Alibaba,
    Anthropic,
    DeepSeek,
    Google,
    Meta,
    MiniMax,
    Mistral,
    Moonshot,
    Nvidia,
    OpenAi,
    XAi,
    Zai,
}

/// How the names of the makers and of their models begin.
const MAKERS: [(&str, Maker); 32] = [
    ("anthropic", Maker::Anthropic),
    ("claude", Maker::Anthropic),
    ("openai", Maker::OpenAi),
    ("gpt", Maker::OpenAi),
    ("chatgpt", Maker::OpenAi),
    ("codex", Maker::OpenAi),
    ("o1", Maker::OpenAi),
    ("o3", Maker::OpenAi),
    ("o4", Maker::OpenAi),
    ("google", Maker::Google),
    ("gemini", Maker::Google),
    ("gemma", Maker::Google),
    ("xai", Maker::XAi),
    ("x-ai", Maker::XAi),
    ("grok", Maker::XAi),
    ("deepseek", Maker::DeepSeek),
    ("mistral", Maker::Mistral),
    ("mistralai", Maker::Mistral),
    ("devstral", Maker::Mistral),
    ("codestral", Maker::Mistral),
    ("nvidia", Maker::Nvidia),
    ("nemotron", Maker::Nvidia),
    ("meta", Maker::Meta),
    ("llama", Maker::Meta),
    ("qwen", Maker::Alibaba),
    ("moonshotai", Maker::Moonshot),
    ("kimi", Maker::Moonshot),
    ("minimax", Maker::MiniMax),
    ("minimaxai", Maker::MiniMax),
    ("zai", Maker::Zai),
    ("z-ai", Maker::Zai),
    ("glm", Maker::Zai),
];

impl Maker {
    /// Who made the model with this identifier, such as `claude-opus-5-6`,
    /// `x-ai/grok-4.7` or `us.anthropic.claude-opus-5-6`. `None` when it does
    /// not say.
    pub fn of(identifier: &str) -> Option<Self> {
        let identifier = identifier.to_ascii_lowercase();
        identifier.split(['/', '.', ':']).find_map(|part| {
            let begins = |start: &str| {
                let rest = part.strip_prefix(start);
                rest.is_some_and(|rest| !rest.starts_with(|next: char| next.is_ascii_alphabetic()))
            };
            let known = MAKERS.iter().find(|(start, _)| begins(start));
            known.map(|(_, maker)| *maker)
        })
    }
}

/// A command or skill that works in the chat.
///
/// A connection leaves out a command that needs the agent's own interface, and
/// one that turns approvals off: that is a value of
/// [`OptionKind::Permission`], where the user is asked first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub id: CommandId,
    pub kind: CommandKind,
    /// As typed after `/`.
    pub name: Text,
    pub description: Text,
    /// What may follow the name.
    pub hint: Option<Text>,
    /// Other names for it that the agent gives, as typed after `/`.
    #[serde(default)]
    pub aliases: Vec<Text>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandKind {
    Command,
    Skill,
}

const MAX_COMMAND_DESCRIPTION: usize = 300;
const MAX_COMMAND_HINT: usize = 120;

/// What the name may be typed as after `/`, or `None` when it cannot be.
pub(crate) fn usable_name(name: &str) -> Option<&str> {
    let name = name.trim();
    (!name.is_empty() && !name.chars().any(char::is_whitespace)).then_some(name)
}

/// A command's description as one short line for the chat.
pub(crate) fn tidy_description(text: &str) -> Text {
    tidy_words(text, MAX_COMMAND_DESCRIPTION).into()
}

/// A command's argument hint as one short line, unless it is empty.
pub(crate) fn tidy_hint(text: &str) -> Option<Text> {
    let hint = tidy_words(text, MAX_COMMAND_HINT);
    (!hint.is_empty()).then(|| hint.into())
}

fn tidy_words(text: &str, limit: usize) -> String {
    let mut tidy = String::new();
    for word in text.split_whitespace() {
        let separator = usize::from(!tidy.is_empty());
        let room = limit - tidy.chars().count();
        if room <= separator {
            break;
        }
        if separator == 1 {
            tidy.push(' ');
        }
        tidy.extend(word.chars().take(room - separator));
    }
    tidy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_identifier_tells_the_maker_or_nothing() {
        for (identifier, maker) in [
            ("claude-opus-5-6[1m]", Some(Maker::Anthropic)),
            (
                "us.anthropic.claude-sonnet-5-6-v1:0",
                Some(Maker::Anthropic),
            ),
            ("gemini-helium", Some(Maker::Google)),
            ("gpt-6.1-sol", Some(Maker::OpenAi)),
            ("openrouter/x-ai/grok-4.7", Some(Maker::XAi)),
            ("deepseek-ai/DeepSeek-V4.1", Some(Maker::DeepSeek)),
            ("MiniMax-M3", Some(Maker::MiniMax)),
            ("meta-llama/llama-4", Some(Maker::Meta)),
            ("qwen3-coder", Some(Maker::Alibaba)),
            // Words that only begin like one.
            ("metamath-7b", None),
            ("googly", None),
            ("big-pickle", None),
            ("my-claude", None),
            ("", None),
        ] {
            assert_eq!(Maker::of(identifier), maker, "{identifier}");
        }
    }
}
