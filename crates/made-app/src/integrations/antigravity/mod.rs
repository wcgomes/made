//! Antigravity (`agy`) integration.

mod background;
pub(crate) mod diagnostics;
pub(crate) mod follow;
pub(crate) mod plugin;
pub(crate) mod tab;

use made_chat::OptionKind;
use made_remote::sessions::SessionProgram;

use super::{
    AppInit, AppState, Background, ChatDecl, ChatProcess, Descriptor, DiagnosticsDecl, FollowKind,
    FollowPolicy, Integration, IntegrationList, Mark, OnUnusable, PermissionScope, Rank, RowDecl,
    RowReport, Slots, TabInit, TabState, WhileOutranked, ANTIGRAVITY,
};
use crate::diagnostics::DiagnosticsPill;
use crate::tui::TerminalTarget;
use diagnostics::AntigravityAppState;
pub(crate) use tab::AntigravityTabState;

/// Antigravity, started directly with no arguments.
pub(super) struct Antigravity;

static DESCRIPTOR: Descriptor = Descriptor {
    key: "antigravity",
    program: "agy",
    label: "Antigravity",
    menu_item_id: "antigravity",
    scope_id: "antigravity-cli",
    scope_name: "Antigravity",
    root_source_id: Some("antigravity"),
    mark: Mark::Image {
        uri: "bytes://antigravity.svg",
        bytes: include_bytes!("../../../assets/antigravity.svg"),
    },
    rank: Rank(250),
};

impl Integration for Antigravity {
    fn descriptor(&self) -> &'static Descriptor {
        &DESCRIPTOR
    }

    fn session_program(&self) -> Option<SessionProgram> {
        Some(SessionProgram::Antigravity)
    }

    /// Its `--mode` cannot name the default mode of its connection, so no
    /// mode is passed on.
    fn chat(&self) -> Option<ChatDecl> {
        Some(ChatDecl {
            open: made_chat::antigravity::open,
            watch: None,
            look: None,
            prompt: &["--prompt-interactive"],
            process: ChatProcess::OfTab,
            options: &[
                (OptionKind::Model, "--model"),
                (OptionKind::Effort, "--effort"),
            ],
            permission: PermissionScope::Process,
            background: Some(Background {
                go_on: background::go_on,
                recorded: Some(background::RECORDED),
            }),
            recorded: None,
        })
    }

    fn conversation_variable(&self) -> Option<&'static str> {
        Some("ANTIGRAVITY_ROOT_CONVERSATION_ID")
    }

    fn follow(&self) -> FollowKind {
        FollowKind::Directory(FollowPolicy {
            on_unusable: OnUnusable::Reject("Antigravity directory is not usable"),
            under_session_channel: WhileOutranked::Retain,
            under_higher_directory: WhileOutranked::Retain,
        })
    }

    fn new_app_state(&self, init: &AppInit<'_>) -> Option<Box<dyn AppState>> {
        Some(Box::new(AntigravityAppState::new(init)))
    }

    fn new_tab_state(
        &self,
        _target: TerminalTarget,
        init: &TabInit<'_>,
    ) -> Option<Box<dyn TabState>> {
        Some(Box::new(AntigravityTabState::new(init)))
    }

    fn polls_remote_tabs(&self) -> bool {
        true
    }

    fn diagnostics(&self) -> DiagnosticsDecl {
        DiagnosticsDecl::Row(RowDecl {
            status_key: "antigravity status",
            sentence_key: "antigravity",
            initial: RowReport::new(DiagnosticsPill::Inactive, "Antigravity is not on PATH."),
        })
    }
}

/// The Antigravity state of a tab built over `list`.
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn tab_state(
    list: IntegrationList,
    slots: &Slots<Box<dyn TabState>>,
) -> Option<&AntigravityTabState> {
    super::tab_state::<AntigravityTabState>(list, slots, ANTIGRAVITY)
}

/// The Antigravity state of a tab built over `list`, mutably.
#[allow(dead_code)]
pub(crate) fn tab_state_mut(
    list: IntegrationList,
    slots: &mut Slots<Box<dyn TabState>>,
) -> Option<&mut AntigravityTabState> {
    super::tab_state_mut::<AntigravityTabState>(list, slots, ANTIGRAVITY)
}
