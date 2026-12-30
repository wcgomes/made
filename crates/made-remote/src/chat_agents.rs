//! The agents whose chat the companion can run, and what each needs for it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use made_chat::opencode::Instruction;
use made_chat::{ChatError, Connection, Event, Found, Open, OptionKind, ValueId, Waker};

use crate::protocol::LaunchTarget;
use crate::sessions::{resume_arguments, SessionProgram};

/// What opens a conversation. It does not wait for the agent.
pub type OpenChat =
    Arc<dyn Fn(Open, Sender<Event>, Waker) -> Result<Box<dyn Connection>, ChatError> + Send + Sync>;

/// How the companion runs one agent for the chat. The desktop names only
/// conversations, values of options and messages; everything else is here.
#[derive(Clone)]
pub struct ChatAgent {
    pub program: SessionProgram,
    pub open: OpenChat,
    /// Shows a conversation while the program in the terminal works on it.
    pub watch: Option<OpenChat>,
    /// See [`Question::Found`].
    ///
    /// [`Question::Found`]: crate::chat_link::Question::Found
    pub look: Option<fn(&Open) -> Option<Found>>,
    /// The agent works in a service that outlives the tab. It gets no
    /// variables of the tab.
    pub shared: bool,
    /// The options with which the program in the terminal begins in a given
    /// model, effort or permission mode.
    pub options: &'static [(OptionKind, &'static str)],
    /// What goes before a first message on the program's command line.
    pub prompt: &'static [&'static str],
    pub recorded: Option<Recorded>,
}

/// What an agent's own file of a conversation tells.
#[derive(Clone, Copy)]
pub struct Recorded {
    pub length: fn(&Path, &str) -> Option<u64>,
    /// Whether nothing of a conversation was stored, for sure.
    pub nothing: fn(&str) -> bool,
    /// The permission mode written after that length.
    pub since: fn(&Path, &str, u64) -> Option<String>,
    /// The mode that asks before everything, for when none was written.
    pub strictest: &'static str,
}

impl ChatAgent {
    /// The agent of a tab. A shell has none.
    pub fn of(target: LaunchTarget) -> Option<Self> {
        let agent = |program, open: OpenChat| Self {
            program,
            open,
            watch: None,
            look: None,
            shared: false,
            options: &[],
            prompt: &[],
            recorded: None,
        };
        Some(match target {
            LaunchTarget::Shell => return None,
            LaunchTarget::OpenCode => Self {
                shared: true,
                look: Some(made_chat::opencode::look),
                prompt: &["--prompt"],
                ..agent(SessionProgram::OpenCode, Arc::new(open_opencode))
            },
            LaunchTarget::Grok => Self {
                options: &[
                    (OptionKind::Model, "--model"),
                    (OptionKind::Effort, "--reasoning-effort"),
                    (OptionKind::Permission, "--permission-mode"),
                ],
                ..agent(SessionProgram::Grok, Arc::new(made_chat::grok::open))
            },
            LaunchTarget::Claude => Self {
                watch: Some(Arc::new(made_chat::claude::watch)),
                look: Some(made_chat::claude::look),
                options: &[
                    (OptionKind::Model, "--model"),
                    (OptionKind::Effort, "--effort"),
                    (OptionKind::Permission, "--permission-mode"),
                ],
                recorded: Some(Recorded {
                    length: made_chat::claude::stored_length,
                    nothing: made_chat::claude::is_not_stored,
                    since: made_chat::claude::permission_since,
                    strictest: "default",
                }),
                ..agent(SessionProgram::Claude, Arc::new(made_chat::claude::open))
            },
            LaunchTarget::Antigravity => Self {
                options: &[
                    (OptionKind::Model, "--model"),
                    (OptionKind::Effort, "--effort"),
                ],
                prompt: &["--prompt-interactive"],
                ..agent(
                    SessionProgram::Antigravity,
                    Arc::new(made_chat::antigravity::open),
                )
            },
            LaunchTarget::Codex => Self {
                look: Some(made_chat::codex::look),
                options: &[(OptionKind::Model, "--model")],
                ..agent(SessionProgram::Codex, Arc::new(made_chat::codex::open))
            },
        })
    }

    /// The arguments with which the program in the terminal opens
    /// `conversation` and keeps what the chat had. `None` for what the agent
    /// has no option for, or a value that would be an option itself.
    pub fn arguments(
        &self,
        conversation: Option<&str>,
        values: &[(OptionKind, ValueId)],
    ) -> Option<Vec<OsString>> {
        let mut arguments = match conversation {
            Some(id) => resume_arguments(self.program, id)?,
            None => Vec::new(),
        };
        for (kind, value) in values {
            let (_, option) = self.options.iter().find(|(known, _)| known == kind)?;
            let value = value.as_str();
            if value.is_empty() || value.starts_with('-') || value.contains(char::is_control) {
                return None;
            }
            arguments.extend([OsString::from(option), value.into()]);
        }
        Some(arguments)
    }

    /// The arguments with which it is told `prompt` first. They go to the
    /// program alone, never to a file.
    pub fn prompt_arguments(&self, prompt: &str) -> Option<Vec<OsString>> {
        let words = !prompt.starts_with('-') && !prompt.contains('\0');
        words.then(|| {
            let before = self.prompt.iter().map(OsString::from);
            before.chain([prompt.into()]).collect()
        })
    }
}

/// Open the chat with what the plugin tells the agent from OpenCode's own
/// interface, which does not run then.
fn open_opencode(
    open: Open,
    events: Sender<Event>,
    waker: Waker,
) -> Result<Box<dyn Connection>, ChatError> {
    const SKILL: &str = "plugins/opencode-made/skills/made-browser/SKILL.md";
    let staged = std::env::current_exe().ok();
    let install = staged.as_deref().and_then(std::path::Path::parent);
    let skill: Option<PathBuf> = install
        .map(|path| path.join(SKILL))
        .filter(|skill| skill.is_file());
    let instructions = skill.map(|skill| Instruction {
        key: "made-browser",
        text: browser_instruction(&skill),
    });
    let instructions = instructions.into_iter().collect();
    let plugin = install.map(|path| path.join("plugins/opencode-made"));
    made_chat::opencode::open_with_usage(open, instructions, plugin, events, waker)
}

/// The words of `browserInstruction` in the plugin.
pub fn browser_instruction(skill: &Path) -> String {
    let skill = serde_json::Value::from(skill.to_string_lossy());
    format!(
        "While this conversation is open in Made, a terminal app, it has a real browser beside it, \
         which the user sees and can use too. To open, look at, test or debug a web page, or when \
         the user speaks of the browser, first read {skill} and use the program it describes. \
         OpenCode's own `browser` skill and `tools.browser` need its desktop app instead."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_becomes_an_argument_only_after_the_agents_own_option() {
        let claude = ChatAgent::of(LaunchTarget::Claude).unwrap();
        let model = |value: &str| claude.arguments(None, &[(OptionKind::Model, value.into())]);
        assert_eq!(model("opus").unwrap(), ["--model", "opus"]);
        assert_eq!(model("--dangerously-skip-permissions"), None);
        assert_eq!(model(""), None);
        assert_eq!(model("a\nb"), None);
        assert_eq!(
            claude.arguments(None, &[(OptionKind::Mode, "x".into())]),
            None
        );
        assert_eq!(claude.prompt_arguments("--version"), None);
        assert_eq!(claude.arguments(Some("../x"), &[]), None);
        let opencode = ChatAgent::of(LaunchTarget::OpenCode).unwrap();
        let told = opencode.prompt_arguments("go on").unwrap();
        assert_eq!(told, ["--prompt", "go on"]);
        assert!(ChatAgent::of(LaunchTarget::Shell).is_none());
    }
}
