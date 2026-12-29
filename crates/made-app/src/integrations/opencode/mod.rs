//! OpenCode v2 integration.

pub mod diagnostics;
pub(crate) mod launch;
pub(crate) mod tab;

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use made_chat::opencode::Instruction;
use made_chat::{ChatError, Connection, Event, Open, Waker};
use made_platform::Platform as _;
use made_remote::sessions::SessionProgram;

use super::{
    AppInit, AppState, ChatDecl, ChatProcess, Descriptor, DiagnosticsDecl, EnvContribution,
    EnvPolicy, FollowKind, Integration, Mark, PermissionScope, Rank, TabInit, TabState, OPENCODE,
};
use crate::app::{AppModel, WorkspaceId};
use crate::tui::TerminalTarget;
use diagnostics::OpenCodeAppState;
pub(crate) use tab::OpenCodeTabState;
pub use tab::MAX_USER_CONFIG_BYTES;

/// OpenCode v2, the owner of the bridge session channel.
pub(super) struct OpenCode;

static DESCRIPTOR: Descriptor = Descriptor {
    key: "opencode",
    program: "opencode",
    label: "OpenCode",
    menu_item_id: "opencode",
    scope_id: "opencode-v2",
    scope_name: "OpenCode v2",
    root_source_id: Some("opencode"),
    mark: Mark::Vendored("opencode.svg"),
    rank: Rank(100),
};

impl Integration for OpenCode {
    fn descriptor(&self) -> &'static Descriptor {
        &DESCRIPTOR
    }

    fn session_program(&self) -> Option<SessionProgram> {
        Some(SessionProgram::OpenCode)
    }

    /// The service keeps model, effort and agent with the conversation, and
    /// asks by the agent's rules whichever window shows it.
    fn chat(&self) -> Option<ChatDecl> {
        Some(ChatDecl {
            open: open_chat,
            watch: None,
            look: Some(made_chat::opencode::look),
            prompt: &["--prompt"],
            process: ChatProcess::Shared,
            options: &[],
            permission: PermissionScope::Conversation,
            recorded: None,
        })
    }

    fn conversation_variable(&self) -> Option<&'static str> {
        Some("OPENCODE_SESSION_ID")
    }

    /// Subagents run in sessions of their own.
    fn root_conversation(&self) -> Option<fn(&str) -> Option<String>> {
        Some(|id| {
            const LIMIT: std::time::Duration = std::time::Duration::from_secs(1);
            let environment = made_platform::Environment::current();
            made_remote::sessions::opencode_root_session(&environment, id, LIMIT).ok()?
        })
    }

    fn follow(&self) -> FollowKind {
        FollowKind::SessionChannel
    }

    fn env_policy(&self) -> EnvPolicy {
        EnvPolicy {
            shell: true,
            own_direct: true,
            strip: &[],
        }
    }

    fn new_app_state(&self, init: &AppInit<'_>) -> Option<Box<dyn AppState>> {
        Some(Box::new(OpenCodeAppState::new(init)))
    }

    fn new_tab_state(
        &self,
        _target: TerminalTarget,
        _init: &TabInit<'_>,
    ) -> Option<Box<dyn TabState>> {
        Some(Box::new(OpenCodeTabState::new()))
    }

    fn diagnostics(&self) -> DiagnosticsDecl {
        DiagnosticsDecl::Primary
    }

    fn configures_launch(&self, contribution: &EnvContribution) -> bool {
        launch::composes(contribution)
    }

    fn supports_peer_version(&self, version: &str) -> bool {
        diagnostics::is_supported_version(version)
    }

    fn reason_is_absence(&self, reason_code: &str) -> bool {
        reason_code == crate::integration_status::ReasonCode::OpenCodeMissing.code()
    }
}

/// The names of the instructions, which Made's plugin gives them too, and of
/// the skills they are about.
const BROWSER_ENTRY: &str = "made-browser";
const DESKTOP_ENTRY: &str = "made-desktop";

/// Open the chat with what the plugin tells the agent from OpenCode's own
/// interface, which does not run then: when to use the browser and the
/// applications on the computer, and where their skills are.
fn open_chat(
    open: Open,
    events: Sender<Event>,
    waker: Waker,
) -> Result<Box<dyn Connection>, ChatError> {
    let instruction = |key, words: fn(&Path) -> String| {
        let text = words(&packaged_skill(key)?);
        Some(Instruction { key, text })
    };
    let instructions = [
        instruction(BROWSER_ENTRY, browser_instruction),
        instruction(DESKTOP_ENTRY, desktop_instruction),
    ];
    let instructions = instructions.into_iter().flatten().collect();
    made_chat::opencode::open_instructed(open, instructions, events, waker)
}

/// The skill `name` in the plugin package of this build, if it has it.
fn packaged_skill(name: &str) -> Option<PathBuf> {
    let paths = made_platform::host_platform().app_paths().ok()?;
    let package = paths.plugin_package_dir("opencode-made")?;
    let skill = package.join("skills").join(name).join("SKILL.md");
    skill.is_file().then_some(skill)
}

/// The words of `browserInstruction` in the plugin.
fn browser_instruction(skill: &Path) -> String {
    let skill = serde_json::Value::from(skill.to_string_lossy());
    format!(
        "While this conversation is open in Made, a terminal app, it has a real browser beside it, \
         which the user sees and can use too. To open, look at, test or debug a web page, or when \
         the user speaks of the browser, first read {skill} and use the program it describes. \
         OpenCode's own `browser` skill and `tools.browser` need its desktop app instead."
    )
}

/// The words of `desktopInstruction` in the plugin.
fn desktop_instruction(skill: &Path) -> String {
    let skill = serde_json::Value::from(skill.to_string_lossy());
    format!(
        "While this conversation is open in Made, native applications on the user's computer can be \
         operated from it, once the user turned Agent Desktop on in Made. When the user asks for \
         something in an application, or the task needs one, first read {skill} and use the program \
         it describes. Do not use it for web pages or files."
    )
}

/// Whether OpenCode is active in a workspace tab.
///
/// A connected bridge covers both a directly launched TUI and a shell where
/// the user ran `opencode` manually. A directly launched TUI also counts while
/// its process is alive, even before the bridge handshakes.
pub(crate) fn active(target: TerminalTarget, connected: bool, running: bool) -> bool {
    connected || (target == TerminalTarget::Tui(OPENCODE) && running)
}

/// Give a workspace the OpenCode tab label without a bridge.
///
/// The existing terminal process stays the child. This does not spawn
/// OpenCode or grok, and the label is not the Grok running signal.
#[doc(hidden)]
pub fn hold_label(model: &mut AppModel, id: WorkspaceId) {
    if let Some(workbench) = model.workspace_mut(id) {
        workbench.terminal_target = TerminalTarget::Tui(OPENCODE);
    }
    model.push_integration_diagnostics();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both give them under the same names: other words would only take turns.
    #[test]
    fn the_chat_tells_the_agent_of_the_skills_as_the_plugin_does() {
        let plugin = include_str!("../../../../../plugins/opencode-made/src/integration.ts");
        let skill = r#"/a "b"/SKILL.md"#;
        let written = serde_json::to_string(skill).unwrap();
        let path = Path::new(skill);
        for (name, key, words) in [
            ("browser", BROWSER_ENTRY, browser_instruction(path)),
            ("desktop", DESKTOP_ENTRY, desktop_instruction(path)),
        ] {
            let entry = format!("{}_ENTRY = \"{key}\"", name.to_uppercase());
            assert!(plugin.contains(&entry), "{entry}");
            let start = plugin.find(&format!("export function {name}Instruction"));
            let body = &plugin[start.unwrap()..];
            let body = &body[body.find("return (").unwrap() + 8..body.find(");").unwrap()];
            let theirs: String = body
                .lines()
                .map(|line| line.trim().trim_end_matches(" +"))
                .filter(|line| !line.is_empty())
                .map(|line| &line[1..line.len() - 1])
                .collect();
            let theirs = theirs.replace("${JSON.stringify(skill)}", &written);
            assert_eq!(words, theirs);
        }
    }

    #[test]
    fn workspace_tab_icon_follows_connection_or_a_live_direct_tui() {
        let opencode = TerminalTarget::Tui(OPENCODE);
        assert!(
            !active(TerminalTarget::Shell, false, true),
            "a running shell is not OpenCode"
        );
        assert!(
            active(TerminalTarget::Shell, true, false),
            "a connected integration covers a manually launched OpenCode"
        );
        assert!(
            active(opencode, false, true),
            "a directly launched TUI shows the icon before the bridge connects"
        );
        assert!(
            !active(opencode, false, false),
            "the icon disappears when a direct TUI exits or the integration disconnects"
        );
    }
}
