//! The branch list: a popup card anchored below the head line of the git
//! view, to switch, create and delete branches.
//!
//! The list shows the local branches (the current one first) and the
//! remote-tracking branches the repository already knows; nothing is fetched.
//! The only git writes it can start are those of [`BranchWrite`]: switch,
//! create (also from a remote-tracking branch), delete a local branch, by force
//! only after git refused and the user confirmed again, and delete a branch on
//! its remote. This module is the state and the
//! painting; the workbench runs the reads and writes off the UI thread through
//! [`crate::worktree::BranchOps`] and hands the answers back.
//!
//! A write that runs is never cancelled: Escape or a click outside closes the
//! list and the write goes on. When it finishes with a refusal while the list
//! is closed, the refusal is kept once as a notice for the explorer card.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

use eframe::egui::{
    self, Align, CornerRadius, FontId, Rect, RichText, ScrollArea, Sense, Ui, UiBuilder,
};

use crate::git_discard_view::{
    armed_row_button, fade_row_glyph, row_button, row_button_reveal, Arming, RowButton,
};
use crate::sanitize::sanitize_display;
use crate::theme;
use crate::worktree::{
    BranchList, BranchListRead, BranchOutcome, BranchReply, BranchWrite, FILE_FILTERS_MESSAGE,
};

/// Accessible name and tooltip of the head line while it opens the list.
pub const SWITCH_BRANCH: &str = "Switch branch";

/// The last row of the list.
pub const CREATE_LABEL: &str = "Create new branch…";

/// The label above the remote-tracking branches.
pub const REMOTE_LABEL: &str = "Remote branches";

/// What the list says when the branches could not be read.
pub const UNAVAILABLE_MESSAGE: &str = "Branches unavailable";

/// What the list says on a remote workspace whose server helper predates
/// branch operations. It names no program.
pub const UPDATED_HELPER_MESSAGE: &str = "This needs the updated server helper.";

/// Tooltip of the mark on the current branch.
pub const CURRENT_TOOLTIP: &str = "Current branch";

/// What the second question about a branch git does not consider merged says.
pub const NOT_MERGED_MESSAGE: &str =
    "This branch is not fully merged. Commits that are only on it may be lost.";

/// What a second write is told while one runs.
pub const BUSY_MESSAGE: &str = "Another branch operation is still running.";

/// Height of one row.
const ROW_HEIGHT: f32 = 26.0;

/// Longest branch name painted, in characters; the tooltip has the rest.
const NAME_CHARS: usize = 60;

/// Longest git message painted, in characters.
const MESSAGE_CHARS: usize = 400;

/// Tallest the scrolling part of the list grows, in points.
const MAX_LIST_HEIGHT: f32 = 300.0;

/// One row of the list.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RowKey {
    /// A local branch.
    Local(String),
    /// A remote-tracking branch.
    Remote {
        /// Remote name.
        remote: String,
        /// Branch name on that remote.
        name: String,
    },
    /// The row that creates a branch.
    Create,
}

impl RowKey {
    /// The text a remote row shows: `{remote}/{name}`.
    fn remote_label(remote: &str, name: &str) -> String {
        format!("{remote}/{name}")
    }
}

/// Another non-missing worktree of the same repository that already has a
/// local branch checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchWorktreeHint {
    /// Top-level path of that worktree.
    pub path: PathBuf,
    /// Folder name of that worktree for tooltips.
    pub folder: String,
    /// Whether that worktree contains the workspace's session root.
    pub is_session: bool,
}

/// What the workbench is asked to run for the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchRequest {
    /// Read the branches again.
    List,
    /// Run one branch write.
    Write(BranchWrite),
}

/// The widget ids of the list, for one explorer.
#[derive(Debug, Clone, Copy)]
pub struct BranchIds {
    scope: egui::Id,
}

impl BranchIds {
    /// Ids under `scope`, the explorer's widget scope.
    pub const fn new(scope: egui::Id) -> Self {
        Self { scope }
    }

    /// The head line while it opens the list.
    pub fn head(&self) -> egui::Id {
        self.scope.with("branch-head")
    }

    /// One row.
    pub fn row(&self, key: &RowKey) -> egui::Id {
        self.scope.with(("branch-row", key))
    }

    /// The trash button of a branch row.
    pub fn trash(&self, key: &RowKey) -> egui::Id {
        self.scope.with(("branch-trash", key))
    }

    /// The confirm button of a branch row that asks to delete.
    pub fn confirm(&self, key: &RowKey) -> egui::Id {
        self.scope.with(("branch-confirm", key))
    }

    /// The cancel button of a branch row that asks to delete.
    pub fn cancel(&self, key: &RowKey) -> egui::Id {
        self.scope.with(("branch-cancel", key))
    }

    /// The name field of the create row.
    pub fn create_field(&self) -> egui::Id {
        self.scope.with("branch-create-field")
    }

    /// The dismiss action of the notice in the explorer card.
    pub fn notice_dismiss(&self) -> egui::Id {
        self.scope.with("branch-notice-dismiss")
    }

    fn popup(&self) -> egui::Id {
        self.scope.with("branch-popup")
    }
}

#[derive(Debug)]
enum ListState {
    Loading,
    Ready(BranchList),
    Unavailable,
    /// The server's helper cannot list or write branches.
    NeedsUpdatedHelper,
}

/// The write that runs for the list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Running {
    write: BranchWrite,
    /// Git has not finished after the soft deadline.
    pending: bool,
}

#[derive(Debug, Default)]
struct Creating {
    text: String,
    /// The field takes the keyboard focus on the next frame.
    focus_pending: bool,
}

/// The deletion a row asks to confirm.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Confirming {
    key: RowKey,
    /// Git refused to delete the branch because it is not merged.
    force: bool,
}

/// What painting one frame of the list asked for.
enum Action {
    Activate(RowKey),
    AskDelete(RowKey),
    ConfirmDelete(Confirming),
    CancelDelete,
    Create(String),
}

/// One row as the list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchRow {
    /// Which row.
    pub key: RowKey,
    /// The sanitized, truncated text.
    pub label: String,
    /// The branch is checked out.
    pub current: bool,
}

/// The state of the branch list popup of one explorer.
#[derive(Debug)]
pub struct BranchSwitcher {
    open: bool,
    list: ListState,
    /// Which focusable row has the keyboard, by index.
    focus: usize,
    focus_pending: bool,
    /// The deletion a row asks to confirm.
    confirming: Option<Confirming>,
    confirm_focus_pending: bool,
    /// Whether the check of that row has been seen for long enough to act.
    arming: Arming,
    /// The list was opened by pointer and the keyboard has not entered it.
    awaiting_key: bool,
    /// The first key after a pointer open moved egui's own focus, which wins
    /// the frame; the current row is asked for again on the next frame.
    refocus: u8,
    creating: Option<Creating>,
    running: Option<Running>,
    /// Another write of the tab runs (a discard): nothing here starts.
    shared_busy: bool,
    /// Whether a branch can be deleted by force and on its remote: a server's
    /// helper may predate it.
    branch_delete: bool,
    /// Git's message, shown under the row it belongs to.
    message: Option<(RowKey, String)>,
    /// A refusal that arrived while the list was closed.
    notice: Option<String>,
    requests: VecDeque<BranchRequest>,
    /// Non-missing sibling worktrees indexed by their checked-out local branch.
    worktree_hints: HashMap<String, BranchWorktreeHint>,
    /// Worktree path requested when activating a branch checked out in another
    /// non-missing worktree.
    worktree_jump: Option<PathBuf>,
    opened_frame: Option<u64>,
}

impl Default for BranchSwitcher {
    fn default() -> Self {
        Self::new()
    }
}

fn row_key_of(write: &BranchWrite) -> RowKey {
    match write {
        BranchWrite::Switch { name }
        | BranchWrite::Delete { name }
        | BranchWrite::ForceDelete { name } => RowKey::Local(name.clone()),
        BranchWrite::SwitchRemote { remote, name } | BranchWrite::DeleteRemote { remote, name } => {
            RowKey::Remote {
                remote: remote.clone(),
                name: name.clone(),
            }
        }
        BranchWrite::Create { .. } => RowKey::Create,
    }
}

fn shown(text: &str, chars: usize) -> String {
    sanitize_display(text, chars)
}

impl BranchSwitcher {
    /// A closed list.
    pub fn new() -> Self {
        Self {
            open: false,
            list: ListState::Loading,
            focus: 0,
            focus_pending: false,
            confirming: None,
            confirm_focus_pending: false,
            arming: Arming::default(),
            awaiting_key: false,
            refocus: 0,
            creating: None,
            running: None,
            shared_busy: false,
            branch_delete: true,
            message: None,
            notice: None,
            requests: VecDeque::new(),
            worktree_hints: HashMap::new(),
            worktree_jump: None,
            opened_frame: None,
        }
    }

    /// Whether the list is showing.
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Open the list and ask for the branches.
    pub fn open(&mut self) {
        if self.open {
            return;
        }
        self.open = true;
        self.list = ListState::Loading;
        self.focus = 0;
        self.focus_pending = true;
        self.awaiting_key = false;
        self.confirming = None;
        self.creating = None;
        self.message = None;
        self.opened_frame = None;
        self.requests.push_back(BranchRequest::List);
    }

    /// Close the list. A write that runs goes on.
    pub fn close(&mut self) {
        self.open = false;
        self.confirming = None;
        self.creating = None;
        self.message = None;
        self.opened_frame = None;
    }

    /// Open the list, or close it when it shows.
    pub fn toggle(&mut self) {
        self.toggle_from(false);
    }

    /// [`Self::toggle`] for an activation of the head line. Opened by pointer,
    /// no row has keyboard focus until an arrow key or Tab starts at the
    /// current row; opened by keyboard, the current row is focused.
    pub fn toggle_from(&mut self, pointer: bool) {
        if self.open {
            self.close();
        } else {
            self.open();
            if pointer {
                self.focus_pending = false;
                self.awaiting_key = true;
            }
        }
    }

    /// Whether a write started from this list has not finished.
    pub const fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// Another write of the tab, a discard, runs or has finished: while it
    /// runs no row, trash, create or remote-tracking action acts.
    pub fn set_shared_busy(&mut self, busy: bool) {
        self.shared_busy = busy;
    }

    /// Whether a branch can be deleted by force and on its remote.
    pub fn set_branch_delete(&mut self, possible: bool) {
        self.branch_delete = possible;
    }

    /// Whether a write of the tab other than this list's runs.
    pub const fn is_shared_busy(&self) -> bool {
        self.shared_busy
    }

    /// Whether the running write has outlasted its soft deadline.
    pub fn is_pending(&self) -> bool {
        self.running.as_ref().is_some_and(|running| running.pending)
    }

    /// The refusal kept for the explorer card, if any.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Hide the notice.
    pub fn dismiss_notice(&mut self) {
        self.notice = None;
    }

    #[cfg(test)]
    pub(crate) fn worktree_hints(&self) -> &HashMap<String, BranchWorktreeHint> {
        &self.worktree_hints
    }

    /// Supply non-missing sibling worktrees by local branch name.
    pub fn set_worktree_hints(&mut self, hints: HashMap<String, BranchWorktreeHint>) {
        self.worktree_hints = hints;
    }

    /// The worktree path requested by activating a branch already checked out
    /// in another non-missing worktree, if any.
    pub fn take_worktree_jump(&mut self) -> Option<PathBuf> {
        self.worktree_jump.take()
    }

    /// The non-missing sibling worktree hint that applies to `key`, if any.
    pub fn worktree_hint(&self, key: &RowKey) -> Option<&BranchWorktreeHint> {
        let list = self.branches()?;
        match key {
            RowKey::Local(name) => {
                if list.current.as_deref() == Some(name.as_str()) {
                    None
                } else {
                    self.worktree_hints.get(name)
                }
            }
            RowKey::Remote { remote, name } => {
                if list.current.as_deref() == Some(name.as_str()) {
                    return None;
                }
                let expected_upstream = format!("refs/remotes/{remote}/{name}");
                let tracks_remote = list.locals.iter().any(|local| {
                    local.name == *name
                        && local.upstream.as_deref() == Some(expected_upstream.as_str())
                });
                if tracks_remote {
                    self.worktree_hints.get(name)
                } else {
                    None
                }
            }
            RowKey::Create => None,
        }
    }

    /// The next read or write the workbench should run.
    pub fn take_request(&mut self) -> Option<BranchRequest> {
        self.requests.pop_front()
    }

    /// The git message shown under a row, if any.
    pub fn row_message(&self) -> Option<(&RowKey, &str)> {
        self.message
            .as_ref()
            .map(|(key, message)| (key, message.as_str()))
    }

    /// Whether the row `key` asks to confirm its deletion.
    pub fn is_confirming(&self, key: &RowKey) -> bool {
        self.confirming
            .as_ref()
            .is_some_and(|confirming| confirming.key == *key)
    }

    /// Whether the branch of the row `key` can be deleted from the list.
    fn is_deletable(&self, key: &RowKey) -> bool {
        match key {
            RowKey::Local(name) => self
                .branches()
                .is_some_and(|list| list.current.as_deref() != Some(name)),
            RowKey::Remote { .. } => self.branch_delete,
            RowKey::Create => false,
        }
    }

    /// Whether the create row shows its name field.
    pub const fn is_creating(&self) -> bool {
        self.creating.is_some()
    }

    /// Whether the list could not be read.
    pub const fn is_unavailable(&self) -> bool {
        matches!(
            self.list,
            ListState::Unavailable | ListState::NeedsUpdatedHelper
        )
    }

    /// The branches as read, if the read answered.
    pub fn branches(&self) -> Option<&BranchList> {
        match &self.list {
            ListState::Ready(list) => Some(list),
            _ => None,
        }
    }

    /// The write the workbench could not start because another is running.
    pub fn write_busy(&mut self) {
        if let Some(running) = self.running.take() {
            if self.open {
                self.message = Some((row_key_of(&running.write), BUSY_MESSAGE.to_owned()));
            } else {
                self.notice = Some(BUSY_MESSAGE.to_owned());
            }
        }
    }

    /// The rows in order: local branches (the current one first), then the
    /// remote-tracking ones, then the create row.
    pub fn rows(&self) -> Vec<BranchRow> {
        let ListState::Ready(list) = &self.list else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        // An unborn branch is current but has no ref yet.
        if let Some(current) = &list.current {
            if !list.locals.iter().any(|local| &local.name == current) {
                rows.push(BranchRow {
                    key: RowKey::Local(current.clone()),
                    label: shown(current, NAME_CHARS),
                    current: true,
                });
            }
        }
        for local in &list.locals {
            rows.push(BranchRow {
                key: RowKey::Local(local.name.clone()),
                label: shown(&local.name, NAME_CHARS),
                current: list.current.as_deref() == Some(local.name.as_str()),
            });
        }
        for remote in &list.remotes {
            rows.push(BranchRow {
                key: RowKey::Remote {
                    remote: remote.remote.clone(),
                    name: remote.name.clone(),
                },
                label: shown(
                    &RowKey::remote_label(&remote.remote, &remote.name),
                    NAME_CHARS,
                ),
                current: false,
            });
        }
        rows.push(BranchRow {
            key: RowKey::Create,
            label: CREATE_LABEL.to_owned(),
            current: false,
        });
        rows
    }

    /// The server's helper cannot read branches: the list says so.
    pub fn needs_updated_helper(&mut self) {
        self.list = ListState::NeedsUpdatedHelper;
        self.focus = 0;
    }

    /// Take what the workbench answered.
    pub fn apply_reply(&mut self, reply: BranchReply) {
        match reply {
            BranchReply::List { read, .. } => {
                self.list = match read {
                    BranchListRead::Ready(list) => ListState::Ready(list),
                    BranchListRead::Unavailable { .. } => ListState::Unavailable,
                };
                let count = self.focusable().len();
                self.focus = self.focus.min(count.saturating_sub(1));
            }
            BranchReply::Pending { write, .. } => {
                if let Some(running) = self.running.as_mut().filter(|r| r.write == write) {
                    running.pending = true;
                }
            }
            BranchReply::Write { write, outcome, .. } => self.finish(&write, outcome),
        }
    }

    fn finish(&mut self, write: &BranchWrite, outcome: BranchOutcome) {
        if self.running.as_ref().is_some_and(|r| &r.write == write) {
            self.running = None;
        }
        // Whatever happened, the branches are read again.
        self.requests.push_back(BranchRequest::List);
        self.confirming = None;
        let key = row_key_of(write);
        // Git keeps a branch that is not merged: the row asks once more.
        if self.open
            && self.branch_delete
            && matches!(write, BranchWrite::Delete { .. })
            && outcome.is_not_merged()
        {
            self.message = Some((key.clone(), NOT_MERGED_MESSAGE.to_owned()));
            self.confirming = Some(Confirming { key, force: true });
            self.confirm_focus_pending = true;
            return;
        }
        let (success, message) = match outcome {
            BranchOutcome::Done | BranchOutcome::Unchanged => (true, None),
            BranchOutcome::DoneWithWarning { message } => (true, Some(message)),
            BranchOutcome::Refused { message } => (false, Some(message)),
            BranchOutcome::FileFilters => (false, Some(FILE_FILTERS_MESSAGE.to_owned())),
            BranchOutcome::Invalid { reason } | BranchOutcome::Unavailable { reason } => {
                (false, Some(reason))
            }
        };
        let message = message.map(|message| shown(&message, MESSAGE_CHARS));
        if success {
            match write {
                BranchWrite::Delete { .. }
                | BranchWrite::ForceDelete { .. }
                | BranchWrite::DeleteRemote { .. } => {
                    // The row disappears at once; the read confirms it.
                    if let ListState::Ready(list) = &mut self.list {
                        match &key {
                            RowKey::Local(name) => list.locals.retain(|row| &row.name != name),
                            RowKey::Remote { remote, name } => list
                                .remotes
                                .retain(|row| (&row.remote, &row.name) != (remote, name)),
                            RowKey::Create => {}
                        }
                    }
                    // Its row is gone, so a warning has no row to sit under.
                    if let Some(message) = message {
                        self.notice = Some(message);
                    }
                }
                _ => {
                    if self.open {
                        self.close();
                        // Git did it but spoke: that is worth one notice.
                        if let Some(message) = message {
                            self.notice = Some(message);
                        }
                    } else if let Some(message) = message {
                        self.notice = Some(message);
                    }
                }
            }
        } else if let Some(message) = message {
            if self.open {
                self.message = Some((key, message));
            } else {
                self.notice = Some(message);
            }
        }
    }

    /// Ask for `write` as choosing its row does: it runs unless another write
    /// runs from this list.
    pub fn start_write(&mut self, write: BranchWrite) {
        self.start(write);
    }

    /// The write this list was waiting for belongs to a root that is gone: it
    /// no longer holds the list, and its result is not shown.
    pub fn abandon_write(&mut self) {
        self.running = None;
    }

    fn start(&mut self, write: BranchWrite) {
        if self.running.is_some() {
            return;
        }
        if self.shared_busy {
            self.message = Some((
                row_key_of(&write),
                crate::git_discard_view::BUSY_MESSAGE.to_owned(),
            ));
            return;
        }
        self.message = None;
        self.running = Some(Running {
            write: write.clone(),
            pending: false,
        });
        self.requests.push_back(BranchRequest::Write(write));
    }

    /// The rows the keyboard moves between.
    fn focusable(&self) -> Vec<RowKey> {
        self.rows().into_iter().map(|row| row.key).collect()
    }

    fn activate(&mut self, key: &RowKey) {
        if self.running.is_some() || self.shared_busy {
            return;
        }
        match key {
            RowKey::Local(name) => {
                let current = self.rows().iter().any(|row| row.current && row.key == *key);
                if current {
                    self.close();
                } else if let Some(hint) = self.worktree_hint(key).cloned() {
                    self.worktree_jump = Some(hint.path);
                    self.close();
                } else {
                    self.start(BranchWrite::Switch { name: name.clone() });
                }
            }
            RowKey::Remote { remote, name } => {
                if let Some(hint) = self.worktree_hint(key).cloned() {
                    self.worktree_jump = Some(hint.path);
                    self.close();
                } else {
                    self.start(BranchWrite::SwitchRemote {
                        remote: remote.clone(),
                        name: name.clone(),
                    });
                }
            }
            RowKey::Create => {
                self.message = None;
                self.creating = Some(Creating {
                    text: String::new(),
                    focus_pending: true,
                });
            }
        }
    }

    /// The reason a typed name is refused before any write, or `None`.
    fn name_problem(&self, name: &str) -> Option<String> {
        if name.trim().is_empty() {
            return Some("Enter a branch name.".to_owned());
        }
        let exists = self
            .branches()
            .is_some_and(|list| list.locals.iter().any(|local| local.name == name));
        if exists {
            return Some(format!(
                "A branch named {} already exists.",
                shown(name, NAME_CHARS)
            ));
        }
        None
    }

    fn submit_create(&mut self, name: String) {
        if let Some(problem) = self.name_problem(&name) {
            self.message = Some((RowKey::Create, problem));
            return;
        }
        self.start(BranchWrite::Create { name });
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::Activate(key) => self.activate(&key),
            Action::AskDelete(key) => {
                if self.running.is_none() && !self.shared_busy {
                    self.message = None;
                    self.confirming = Some(Confirming { key, force: false });
                    self.confirm_focus_pending = true;
                }
            }
            Action::ConfirmDelete(Confirming { key, force }) => {
                self.confirming = None;
                // The check is gone while git runs: the keyboard waits on the
                // row, not in the terminal, for the answer may ask again.
                if let Some(index) = self.focusable().iter().position(|row| *row == key) {
                    self.focus = index;
                    self.focus_pending = true;
                }
                match key {
                    RowKey::Local(name) if force => self.start(BranchWrite::ForceDelete { name }),
                    RowKey::Local(name) => self.start(BranchWrite::Delete { name }),
                    RowKey::Remote { remote, name } => {
                        self.start(BranchWrite::DeleteRemote { remote, name });
                    }
                    RowKey::Create => {}
                }
            }
            Action::CancelDelete => self.cancel_delete(),
            Action::Create(name) => self.submit_create(name),
        }
    }

    /// Give up the deletion a row asks to confirm, and what it said about it.
    fn cancel_delete(&mut self) {
        if self.confirming.take().is_some_and(|asked| asked.force) {
            self.message = None;
        }
    }

    /// The row the keyboard is on, if it is on a row.
    fn focused_row(&self, ctx: &egui::Context, ids: &BranchIds) -> Option<RowKey> {
        self.focusable().into_iter().find(|key| {
            let on_row = ctx.memory(|memory| memory.has_focus(ids.row(key)));
            on_row || on_delete_button(ctx, ids, key)
        })
    }

    /// Paint the list below `anchor` and carry out what the user did in it.
    /// `head` is the head line, which gets the keyboard back when the list
    /// closes by keyboard.
    pub fn popup_ui(&mut self, ctx: &egui::Context, ids: &BranchIds, anchor: Rect, width: f32) {
        if !self.open {
            return;
        }
        let frame_nr = ctx.cumulative_frame_nr();
        let opened_frame = *self.opened_frame.get_or_insert(frame_nr);
        let keys = self.focusable();
        for key in &keys {
            ctx.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    ids.row(key),
                    egui::EventFilter {
                        tab: false,
                        horizontal_arrows: false,
                        vertical_arrows: true,
                        escape: false,
                    },
                );
            });
        }
        let field_focused = ctx.memory(|memory| memory.has_focus(ids.create_field()));
        if let Some(index) = self
            .focused_row(ctx, ids)
            .filter(|_| self.refocus == 0)
            .and_then(|key| keys.iter().position(|candidate| *candidate == key))
        {
            self.focus = index;
            self.awaiting_key = false;
        }
        // Keys. Escape peels one layer at a time: the confirmation, the name
        // field, then the list itself.
        let mut close_by_key = false;
        let mut ask_delete = None;
        let focused = self.focused_row(ctx, ids);
        let count = keys.len();
        ctx.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                if self.confirming.is_some() {
                    self.cancel_delete();
                    self.focus_pending = true;
                } else if self.creating.is_some() {
                    self.creating = None;
                    self.message = None;
                    self.focus = count.saturating_sub(1);
                    self.focus_pending = true;
                } else {
                    close_by_key = true;
                }
            }
            if !field_focused && count > 0 {
                for (key, step) in [
                    (egui::Key::ArrowDown, 1_usize),
                    (egui::Key::ArrowUp, count - 1),
                ] {
                    if input.consume_key(egui::Modifiers::NONE, key) {
                        // The first key after a pointer open lands on the
                        // current row.
                        let step = if self.awaiting_key { 0 } else { step };
                        self.refocus = if self.awaiting_key { 2 } else { 0 };
                        self.awaiting_key = false;
                        self.focus = (self.focus + step) % count;
                        self.focus_pending = true;
                        self.cancel_delete();
                    }
                }
                if input.consume_key(egui::Modifiers::NONE, egui::Key::Delete) {
                    ask_delete.clone_from(&focused);
                }
            }
        });
        if let Some(key) = ask_delete.filter(|key| self.is_deletable(key)) {
            self.apply(Action::AskDelete(key));
        }
        if close_by_key {
            self.close();
            ctx.memory_mut(|memory| memory.request_focus(ids.head()));
            return;
        }

        // A confirmation ends when the keyboard leaves its row.
        if let Some(key) = self.confirming.as_ref().map(|asked| asked.key.clone()) {
            let inside = ctx.memory(|memory| {
                memory.has_focus(ids.confirm(&key))
                    || memory.has_focus(ids.cancel(&key))
                    || memory.has_focus(ids.row(&key))
            });
            let elsewhere = !inside && ctx.memory(|memory| memory.focused().is_some());
            if elsewhere && self.confirming.as_ref().is_some_and(|asked| asked.force) {
                // Git's answer asked again, and the keyboard was or went
                // somewhere else: it is never taken from there, so what is
                // typed cannot confirm. What git said stays.
                self.confirming = None;
                self.confirm_focus_pending = false;
            } else if elsewhere && !self.confirm_focus_pending {
                self.cancel_delete();
            }
        }

        let mut actions: Vec<Action> = Vec::new();
        let area = egui::Area::new(ids.popup())
            .order(egui::Order::Foreground)
            .fixed_pos(anchor.left_bottom() + egui::vec2(0.0, 4.0))
            .constrain(true)
            .show(ctx, |ui| {
                theme::floating_frame()
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        self.list_ui(ui, ids, &keys, &mut actions);
                    });
            });
        let rect = area.response.rect;
        let outside = ctx.input(|input| {
            input.pointer.any_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| !rect.contains(pos) && !anchor.contains(pos))
        });
        for action in actions {
            self.apply(action);
        }
        if outside && frame_nr > opened_frame {
            self.close();
        }
    }

    fn list_ui(
        &mut self,
        ui: &mut Ui,
        ids: &BranchIds,
        keys: &[RowKey],
        actions: &mut Vec<Action>,
    ) {
        let message_text = match &self.list {
            ListState::Loading => Some("Reading branches…"),
            ListState::Unavailable => Some(UNAVAILABLE_MESSAGE),
            ListState::NeedsUpdatedHelper => Some(UPDATED_HELPER_MESSAGE),
            ListState::Ready(_) => None,
        };
        if let Some(text) = message_text {
            ui.horizontal(|ui| {
                if matches!(self.list, ListState::Loading) {
                    ui.add(egui::Spinner::new().size(12.0).color(theme::ACCENT));
                }
                ui.label(theme::body(text));
            });
            return;
        }
        let rows = self.rows();
        let split = rows
            .iter()
            .position(|row| matches!(row.key, RowKey::Remote { .. } | RowKey::Create))
            .unwrap_or(rows.len());
        let remote_count = rows
            .iter()
            .filter(|row| matches!(row.key, RowKey::Remote { .. }))
            .count();
        let focus_key = if self.focus_pending {
            keys.get(self.focus).cloned()
        } else {
            None
        };
        ScrollArea::vertical()
            .id_salt(ids.scope.with("branch-scroll"))
            .max_height(MAX_LIST_HEIGHT)
            .min_scrolled_height(MAX_LIST_HEIGHT)
            .auto_shrink([false, true])
            // A focused row scrolls into view at once, so its fill is never
            // seen clipped on the way.
            .animated(false)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for row in &rows[..split] {
                    self.row_ui(ui, ids, row, focus_key.as_ref(), actions);
                }
                if remote_count > 0 {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(REMOTE_LABEL)
                            .font(FontId::proportional(10.5))
                            .color(theme::TEXT_TERTIARY),
                    );
                    for row in &rows[split..] {
                        if matches!(row.key, RowKey::Remote { .. }) {
                            self.row_ui(ui, ids, row, focus_key.as_ref(), actions);
                        }
                    }
                }
            });
        // The create row stays below the scrolling part, always reachable.
        if let Some(row) = rows.iter().find(|row| row.key == RowKey::Create) {
            ui.add_space(2.0);
            self.row_ui(ui, ids, row, focus_key.as_ref(), actions);
        }
        if focus_key.is_some() {
            if self.refocus > 0 {
                self.refocus -= 1;
            } else {
                self.focus_pending = false;
            }
        }
    }

    fn row_ui(
        &mut self,
        ui: &mut Ui,
        ids: &BranchIds,
        row: &BranchRow,
        focus_key: Option<&RowKey>,
        actions: &mut Vec<Action>,
    ) {
        let busy = self.running.as_ref();
        let ctx = ui.ctx().clone();
        if row.key == RowKey::Create && self.creating.is_some() {
            self.create_field_ui(ui, ids, actions);
            return;
        }
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
        let id = ids.row(&row.key);
        let key = &row.key;
        let pointer_in_row = ctx
            .input(|input| input.pointer.hover_pos())
            .is_some_and(|pos| rect.contains(pos));
        let confirming = self.confirming.clone().filter(|asked| asked.key == *key);
        let asked = confirming.is_some();
        // Read before the row registers: Tab takes focus off the row there,
        // and its buttons must exist for Tab to reach them.
        let focused = ctx.memory(|memory| memory.has_focus(id));
        let keyboard_in_row = focused || on_delete_button(&ctx, ids, key);
        let response = ui.interact(rect, id, Sense::click());
        if focus_key == Some(&row.key) {
            ui.memory_mut(|memory| memory.request_focus(id));
            // Keep the whole focus fill inside the list's visible area.
            response.scroll_to_me(None);
        }
        let own = row_key_of_running(busy) == Some(row.key.clone());
        let disabled = (busy.is_some() && !own) || self.shared_busy;
        // Keyboard focus on the row is its inset fill, never a ring, and wins
        // over hover. The fill lies inside the list's visible area.
        let fill = if focused {
            theme::BG_SELECTED
        } else if asked || response.hovered() || keyboard_in_row {
            theme::BG_HOVER
        } else {
            egui::Color32::TRANSPARENT
        };
        ui.painter().rect_filled(
            rect.shrink2(egui::vec2(4.0, 0.0)),
            CornerRadius::same(6),
            fill,
        );
        let hover_name = match &row.key {
            RowKey::Local(name) => shown(name, 400),
            RowKey::Remote { remote, name } => shown(&RowKey::remote_label(remote, name), 400),
            RowKey::Create => CREATE_LABEL.to_owned(),
        };
        let label_color = if disabled {
            theme::TEXT_DISABLED
        } else if row.current || focused {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SECONDARY
        };
        // The current branch is marked by a check glyph, not by color alone.
        let text_left = rect.left() + 30.0;
        match &row.key {
            RowKey::Create => {
                theme::paint_icon(
                    ui.painter(),
                    Rect::from_center_size(
                        egui::pos2(rect.left() + 16.0, rect.center().y),
                        egui::vec2(14.0, 14.0),
                    ),
                    theme::IconGlyph::Plus,
                    label_color,
                );
            }
            _ => {
                if row.current {
                    let mark = Rect::from_center_size(
                        egui::pos2(rect.left() + 16.0, rect.center().y),
                        egui::vec2(14.0, 14.0),
                    );
                    theme::paint_icon(ui.painter(), mark, theme::IconGlyph::Check, theme::ACCENT);
                    ui.interact(mark, ids.row(&row.key).with("current"), Sense::hover())
                        .on_hover_text(CURRENT_TOOLTIP);
                }
            }
        }

        // The right side: busy state, the confirmation, or the trash and worktree cue.
        let hint = self.worktree_hint(key).cloned();
        let mut right = rect.right() - 4.0;
        let slot = Rect::from_center_size(
            egui::pos2(rect.right() - 4.0 - 12.0, rect.center().y),
            egui::vec2(24.0, 24.0),
        );
        let check = slot.translate(egui::vec2(-26.0, 0.0));
        let show_trash = !own
            && !asked
            && self.is_deletable(key)
            && (pointer_in_row || keyboard_in_row)
            && busy.is_none()
            && !self.shared_busy;
        let trash_reveal = row_button_reveal(ui, id.with("trash"), show_trash);
        let confirm_reveal = row_button_reveal(ui, id.with("confirm"), asked && !own);
        if !show_trash && (own || asked || hint.is_none()) {
            fade_row_glyph(ui, slot, theme::IconGlyph::Trash, trash_reveal);
        }
        if !asked || own {
            fade_row_glyph(ui, check, theme::IconGlyph::Check, confirm_reveal);
            fade_row_glyph(ui, slot, theme::IconGlyph::Close, confirm_reveal);
        }
        if own {
            let pending = busy.is_some_and(|running| running.pending);
            let text = if pending {
                "Still running…"
            } else {
                "Working…"
            };
            let galley = ui.painter().layout_no_wrap(
                text.to_owned(),
                FontId::proportional(10.5),
                theme::TEXT_TERTIARY,
            );
            right -= galley.size().x;
            ui.painter().galley(
                egui::pos2(right, rect.center().y - galley.size().y / 2.0),
                galley,
                theme::TEXT_TERTIARY,
            );
            right -= 18.0;
            ui.put(
                Rect::from_center_size(
                    egui::pos2(right + 8.0, rect.center().y),
                    egui::vec2(14.0, 14.0),
                ),
                egui::Spinner::new().size(12.0).color(theme::ACCENT),
            );
            right -= 6.0;
        } else if let Some(question) = &confirming {
            // Left to right, so Tab goes from check to x.
            let confirmed = armed_row_button(
                ui,
                RowButton {
                    id: ids.confirm(key),
                    rect: check,
                    glyph: theme::IconGlyph::Check,
                    name: "Confirm delete",
                    tooltip: None,
                    tone: theme::ACCENT,
                    enabled: !self.shared_busy,
                    reveal: confirm_reveal,
                },
                question,
                &mut self.arming,
            );
            let cancelled = row_button(
                ui,
                RowButton {
                    id: ids.cancel(key),
                    rect: slot,
                    glyph: theme::IconGlyph::Close,
                    name: "Cancel",
                    tooltip: None,
                    tone: theme::ERROR,
                    enabled: true,
                    reveal: confirm_reveal,
                },
            );
            if self.confirm_focus_pending {
                ui.memory_mut(|memory| memory.request_focus(ids.confirm(key)));
                self.confirm_focus_pending = false;
            }
            if confirmed {
                actions.push(Action::ConfirmDelete(question.clone()));
            }
            if cancelled {
                actions.push(Action::CancelDelete);
            }
            right = check.left() - 4.0;
        } else if show_trash {
            let asked = row_button(
                ui,
                RowButton {
                    id: ids.trash(key),
                    rect: slot,
                    glyph: theme::IconGlyph::Trash,
                    name: &format!("Delete branch {}", row.label),
                    tooltip: None,
                    tone: theme::ERROR,
                    enabled: true,
                    reveal: trash_reveal,
                },
            );
            if asked {
                actions.push(Action::AskDelete(key.clone()));
            }
            right = slot.left() - 4.0;
        }

        if let Some(hint) = hint.as_ref().filter(|_| !own && !asked) {
            let cue_color = if disabled {
                theme::TEXT_DISABLED
            } else {
                theme::TEXT_TERTIARY
            };
            let cue_label = if hint.is_session { "session" } else { "view" };
            let galley = ui.painter().layout_no_wrap(
                cue_label.to_owned(),
                FontId::proportional(10.5),
                cue_color,
            );
            let icon_size = theme::LINKED_WORKTREE_ICON;
            let icon_gap = 3.0;
            let cue_right = if show_trash {
                right
            } else {
                rect.right() - 8.0
            };
            let text_x = cue_right - galley.size().x;
            let icon_x = text_x - icon_gap - icon_size;
            if icon_x >= text_left + 8.0 {
                let icon_rect = Rect::from_center_size(
                    egui::pos2(icon_x + icon_size * 0.5, rect.center().y),
                    egui::vec2(icon_size, icon_size),
                );
                theme::paint_icon(
                    ui.painter(),
                    icon_rect,
                    theme::IconGlyph::LinkedWorktree,
                    cue_color,
                );
                ui.painter().galley(
                    egui::pos2(text_x, rect.center().y - galley.size().y / 2.0),
                    galley,
                    cue_color,
                );
                right = icon_x - 6.0;
            }
        }

        let text = match &confirming {
            Some(question) if question.force => format!("Delete {} anyway?", row.label),
            Some(_) => format!("Delete {}?", row.label),
            None => row.label.clone(),
        };
        let width = (right - text_left).max(1.0);
        theme::paint_ellipsized_centered(
            ui.painter(),
            text_left,
            rect.center().y,
            text,
            FontId::proportional(12.5),
            label_color,
            width,
        );
        let tooltip = match key {
            RowKey::Remote { remote, name } if asked => format!(
                "Delete the branch {} on the remote {}",
                shown(name, 400),
                shown(remote, 400)
            ),
            _ if asked => format!("Delete the branch {hover_name}"),
            _ => match hint.as_ref() {
                Some(hint) => format!("{hover_name}\n{}", worktree_hint_tooltip(hint)),
                None => hover_name.clone(),
            },
        };
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                !disabled,
                if row.current {
                    format!("{hover_name}, {CURRENT_TOOLTIP}")
                } else if let Some(hint) = hint.as_ref().filter(|_| !asked) {
                    let cue = if hint.is_session { "session" } else { "view" };
                    format!("{hover_name}, {cue} worktree {}", shown(&hint.folder, 400))
                } else {
                    hover_name.clone()
                },
            )
        });
        let activated = !asked
            && !disabled
            && (response.clicked()
                || (response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter))));
        let _ = response.on_hover_text(tooltip);
        if activated {
            actions.push(Action::Activate(row.key.clone()));
        }
        // Git's message about this row, under it.
        if let Some((key, message)) = &self.message {
            if *key == row.key {
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(8.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(message)
                                .font(FontId::proportional(10.5))
                                .color(theme::ERROR),
                        )
                        .wrap(),
                    );
                });
            }
        }
    }

    fn create_field_ui(&mut self, ui: &mut Ui, ids: &BranchIds, actions: &mut Vec<Action>) {
        let Some(creating) = self.creating.as_mut() else {
            return;
        };
        let id = ids.create_field();
        let focus_pending = std::mem::take(&mut creating.focus_pending);
        let response = ui.add(
            egui::TextEdit::singleline(&mut creating.text)
                .id(id)
                .hint_text("New branch name")
                .desired_width(ui.available_width() - 8.0)
                .font(FontId::proportional(12.5)),
        );
        response.widget_info(|| {
            egui::WidgetInfo::text_edit(true, "", creating.text.clone(), "New branch name")
        });
        if focus_pending {
            response.request_focus();
        }
        let submit = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if submit {
            let text = creating.text.clone();
            actions.push(Action::Create(text));
            // The field keeps the keyboard for a correction.
            response.request_focus();
        }
        if let Some((RowKey::Create, message)) = &self.message {
            ui.horizontal_wrapped(|ui| {
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(message)
                            .font(FontId::proportional(10.5))
                            .color(theme::ERROR),
                    )
                    .wrap(),
                );
            });
        }
        if let Some(running) = self.running.as_ref() {
            if matches!(running.write, BranchWrite::Create { .. }) {
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.add(egui::Spinner::new().size(12.0).color(theme::ACCENT));
                    ui.label(theme::micro(if running.pending {
                        "Still running…"
                    } else {
                        "Working…"
                    }));
                });
            }
        }
    }
}

fn worktree_hint_tooltip(hint: &BranchWorktreeHint) -> String {
    let folder = shown(&hint.folder, 400);
    if hint.is_session {
        format!("Checked out in session worktree {folder} — activate to view that worktree")
    } else {
        format!("Checked out in worktree {folder} — activate to view that worktree")
    }
}

/// Whether the keyboard is on a delete button of the row `key`.
fn on_delete_button(ctx: &egui::Context, ids: &BranchIds, key: &RowKey) -> bool {
    ctx.memory(|memory| {
        [ids.trash(key), ids.confirm(key), ids.cancel(key)]
            .into_iter()
            .any(|id| memory.has_focus(id))
    })
}

fn row_key_of_running(running: Option<&Running>) -> Option<RowKey> {
    running.map(|running| row_key_of(&running.write))
}

/// The head line as a control: its hit rectangle around the text, at least
/// 24 points tall.
pub(crate) fn head_hit_rect(text: Rect, header: Rect) -> Rect {
    let width = (text.width() + 8.0).max(24.0);
    Rect::from_center_size(
        egui::pos2(text.center().x, header.center().y),
        egui::vec2(width, 24.0),
    )
}

/// Paint the notice for a refusal that arrived while the list was closed,
/// at the top of the explorer card. Returns `true` when it was dismissed.
pub(crate) fn notice_ui(ui: &mut Ui, ids: &BranchIds, text: &str) -> bool {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ROW_HEIGHT + 4.0),
        Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, CornerRadius::same(4), theme::ERROR_TINT);
    ui.painter().rect_filled(
        Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
        CornerRadius::same(2),
        theme::ERROR,
    );
    let mut right = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(4.0, 0.0)))
            .layout(egui::Layout::right_to_left(Align::Center)),
    );
    let action = theme::ghost_action(
        &mut right,
        ids.notice_dismiss(),
        "Dismiss",
        false,
        ROW_HEIGHT,
        theme::ERROR_TINT,
    );
    action.response.on_hover_text("Dismiss this notice");
    let left = Rect::from_min_max(
        egui::pos2(rect.left() + 10.0, rect.top()),
        egui::pos2(
            (right.min_rect().left() - 6.0).max(rect.left() + 12.0),
            rect.bottom(),
        ),
    );
    theme::paint_ellipsized(
        ui.painter(),
        egui::pos2(left.left(), rect.center().y - 7.0),
        text,
        FontId::proportional(10.5),
        theme::ERROR,
        left.width(),
    );
    ui.interact(left, ids.scope.with("branch-notice"), Sense::hover())
        .on_hover_text(text.to_owned());
    ui.add_space(4.0);
    action.activated
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{BranchList, BranchListRead, BranchReply, LocalBranch, RemoteBranch};
    use made_explorer::root_switch::RootGeneration;

    fn make_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        ctx
    }

    fn output_text(output: &egui::FullOutput) -> String {
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut parts = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut parts);
        }
        parts.join("\n")
    }

    fn text_shapes(output: &egui::FullOutput) -> Vec<(&str, Rect)> {
        fn collect<'a>(shape: &'a egui::Shape, out: &mut Vec<(&'a str, Rect)>) {
            match shape {
                egui::Shape::Text(text) => {
                    let rect = Rect::from_min_size(text.pos, text.galley.size());
                    out.push((text.galley.job.text.as_str(), rect));
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    fn small_circles(output: &egui::FullOutput) -> Vec<egui::epaint::CircleShape> {
        fn collect(shape: &egui::Shape, out: &mut Vec<egui::epaint::CircleShape>) {
            match shape {
                egui::Shape::Circle(circle) if circle.radius < 1.2 => out.push(*circle),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    fn render_popup_at(
        ctx: &egui::Context,
        switcher: &mut BranchSwitcher,
        ids: &BranchIds,
        time: Option<f64>,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 500.0),
            )),
            time,
            events,
            ..Default::default()
        };
        let anchor = Rect::from_min_size(egui::pos2(16.0, 12.0), egui::vec2(120.0, 24.0));
        let mut output = ctx.run_ui(raw, |ui| {
            switcher.popup_ui(ui.ctx(), ids, anchor, 280.0);
        });
        output.textures_delta.clear();
        output
    }

    fn render_popup(
        ctx: &egui::Context,
        switcher: &mut BranchSwitcher,
        ids: &BranchIds,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        render_popup_at(ctx, switcher, ids, None, events)
    }

    fn settle_popup(
        ctx: &egui::Context,
        switcher: &mut BranchSwitcher,
        ids: &BranchIds,
    ) -> egui::FullOutput {
        let _ = render_popup(ctx, switcher, ids, Vec::new());
        render_popup(ctx, switcher, ids, Vec::new())
    }

    fn open_with_list(list: BranchList) -> BranchSwitcher {
        let mut switcher = BranchSwitcher::new();
        switcher.open();
        assert_eq!(switcher.take_request(), Some(BranchRequest::List));
        switcher.apply_reply(BranchReply::List {
            generation: RootGeneration::INITIAL,
            epoch: 0,
            read: BranchListRead::Ready(list),
        });
        switcher
    }

    fn sample_list() -> BranchList {
        BranchList {
            current: Some("subagent-auth".to_owned()),
            locals: vec![
                LocalBranch {
                    name: "subagent-auth".to_owned(),
                    upstream: Some("refs/remotes/origin/subagent-auth".to_owned()),
                },
                LocalBranch {
                    name: "feat/worktree-repos-view".to_owned(),
                    upstream: Some("refs/remotes/origin/feat/worktree-repos-view".to_owned()),
                },
                LocalBranch {
                    name: "main".to_owned(),
                    upstream: Some("refs/remotes/origin/main".to_owned()),
                },
                LocalBranch {
                    name: "stale-wt".to_owned(),
                    upstream: None,
                },
                LocalBranch {
                    name: "untracked-wt".to_owned(),
                    upstream: None,
                },
            ],
            remotes: vec![
                RemoteBranch {
                    remote: "origin".to_owned(),
                    name: "feat/worktree-repos-view".to_owned(),
                },
                RemoteBranch {
                    remote: "origin".to_owned(),
                    name: "main".to_owned(),
                },
                RemoteBranch {
                    remote: "origin".to_owned(),
                    name: "subagent-auth".to_owned(),
                },
                RemoteBranch {
                    remote: "origin".to_owned(),
                    name: "untracked-wt".to_owned(),
                },
                RemoteBranch {
                    remote: "origin".to_owned(),
                    name: "brand-new".to_owned(),
                },
            ],
        }
    }

    fn sample_hints() -> HashMap<String, BranchWorktreeHint> {
        let mut hints = HashMap::new();
        hints.insert(
            "main".to_owned(),
            BranchWorktreeHint {
                path: PathBuf::from("/work/made"),
                folder: "made".to_owned(),
                is_session: true,
            },
        );
        hints.insert(
            "feat/worktree-repos-view".to_owned(),
            BranchWorktreeHint {
                path: PathBuf::from("/work/wt/feat-worktree-repos-view"),
                folder: "feat-worktree-repos-view".to_owned(),
                is_session: false,
            },
        );
        hints.insert(
            "untracked-wt".to_owned(),
            BranchWorktreeHint {
                path: PathBuf::from("/work/wt/untracked-wt"),
                folder: "untracked-wt".to_owned(),
                is_session: false,
            },
        );
        hints
    }

    fn widget_rect(ctx: &egui::Context, id: egui::Id) -> Rect {
        ctx.read_response(id)
            .unwrap_or_else(|| panic!("missing widget {id:?}"))
            .rect
    }

    fn click_at(
        ctx: &egui::Context,
        switcher: &mut BranchSwitcher,
        ids: &BranchIds,
        pos: egui::Pos2,
    ) {
        let _ = render_popup(ctx, switcher, ids, vec![egui::Event::PointerMoved(pos)]);
        let _ = render_popup(
            ctx,
            switcher,
            ids,
            vec![
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }

    #[test]
    fn local_and_tracked_remote_rows_show_view_and_session_cues_with_tooltips() {
        let ctx = make_ctx();
        let ids = BranchIds::new(egui::Id::unique("wt-cues"));
        let mut switcher = open_with_list(sample_list());
        switcher.set_worktree_hints(sample_hints());

        let output = settle_popup(&ctx, &mut switcher, &ids);
        let texts = text_shapes(&output);
        let circles = small_circles(&output);

        let local_feat = widget_rect(
            &ctx,
            ids.row(&RowKey::Local("feat/worktree-repos-view".to_owned())),
        );
        let local_main = widget_rect(&ctx, ids.row(&RowKey::Local("main".to_owned())));
        let local_stale = widget_rect(&ctx, ids.row(&RowKey::Local("stale-wt".to_owned())));
        let local_current = widget_rect(&ctx, ids.row(&RowKey::Local("subagent-auth".to_owned())));
        let remote_feat = widget_rect(
            &ctx,
            ids.row(&RowKey::Remote {
                remote: "origin".to_owned(),
                name: "feat/worktree-repos-view".to_owned(),
            }),
        );
        let remote_main = widget_rect(
            &ctx,
            ids.row(&RowKey::Remote {
                remote: "origin".to_owned(),
                name: "main".to_owned(),
            }),
        );
        let remote_untracked = widget_rect(
            &ctx,
            ids.row(&RowKey::Remote {
                remote: "origin".to_owned(),
                name: "untracked-wt".to_owned(),
            }),
        );
        let remote_current = widget_rect(
            &ctx,
            ids.row(&RowKey::Remote {
                remote: "origin".to_owned(),
                name: "subagent-auth".to_owned(),
            }),
        );

        let row_has_cue = |row_rect: Rect, cue_word: &str| -> Option<Rect> {
            texts
                .iter()
                .find(|(text, rect)| *text == cue_word && row_rect.contains(rect.center()))
                .map(|(_, rect)| *rect)
        };
        let row_has_fork_before = |row_rect: Rect, cue_rect: Rect| -> bool {
            circles.iter().any(|c| {
                row_rect.contains(c.center)
                    && c.center.x < cue_rect.left()
                    && cue_rect.left() - c.center.x < 18.0
            })
        };

        let feat_cue = row_has_cue(local_feat, "view")
            .expect("non-current local branch in worktree_hints must show 'view' cue");
        assert!(
            row_has_fork_before(local_feat, feat_cue),
            "local 'view' cue needs leading linked-worktree icon"
        );

        let main_cue = row_has_cue(local_main, "session")
            .expect("session worktree branch must show 'session' cue");
        assert!(
            row_has_fork_before(local_main, main_cue),
            "local 'session' cue needs leading linked-worktree icon"
        );

        assert!(
            row_has_cue(local_stale, "view").is_none()
                && row_has_cue(local_stale, "session").is_none(),
            "missing/prunable worktree branch not in worktree_hints must show no cue"
        );
        assert!(
            row_has_cue(local_current, "view").is_none()
                && row_has_cue(local_current, "session").is_none(),
            "current branch must never show a worktree cue"
        );

        let remote_feat_cue = row_has_cue(remote_feat, "view")
            .expect("tracked remote row whose local branch is in worktree_hints must show 'view'");
        assert!(row_has_fork_before(remote_feat, remote_feat_cue));

        let remote_main_cue = row_has_cue(remote_main, "session").expect(
            "tracked remote row whose local branch is in session worktree must show 'session'",
        );
        assert!(row_has_fork_before(remote_main, remote_main_cue));

        assert!(
            row_has_cue(remote_untracked, "view").is_none()
                && row_has_cue(remote_untracked, "session").is_none(),
            "remote row whose local branch does NOT track it must show no cue"
        );
        assert!(
            row_has_cue(remote_current, "view").is_none()
                && row_has_cue(remote_current, "session").is_none(),
            "remote row tracking current branch must show no cue"
        );

        // Hovering a hinted local row shows a tooltip naming the folder and saying activating it views that worktree.
        let moved = vec![egui::Event::PointerMoved(egui::pos2(
            local_feat.left() + 60.0,
            local_feat.center().y,
        ))];
        let _ = render_popup(&ctx, &mut switcher, &ids, moved.clone());
        let _ = render_popup(&ctx, &mut switcher, &ids, moved);
        let tip = output_text(&render_popup(&ctx, &mut switcher, &ids, Vec::new()));
        assert!(
            tip.contains("feat-worktree-repos-view"),
            "tooltip must name worktree folder: {tip}"
        );
        assert!(
            tip.to_lowercase().contains("view") && tip.to_lowercase().contains("worktree"),
            "tooltip must state activating it views that worktree: {tip}"
        );

        // Hovering a hinted tracked-remote row also shows the worktree tooltip.
        let moved_remote = vec![egui::Event::PointerMoved(egui::pos2(
            remote_main.left() + 60.0,
            remote_main.center().y,
        ))];
        let _ = render_popup(&ctx, &mut switcher, &ids, Vec::new());
        let _ = render_popup(&ctx, &mut switcher, &ids, moved_remote.clone());
        let _ = render_popup(&ctx, &mut switcher, &ids, moved_remote);
        let remote_tip = output_text(&render_popup(&ctx, &mut switcher, &ids, Vec::new()));
        assert!(
            remote_tip.contains("made"),
            "remote row tooltip must name session worktree folder: {remote_tip}"
        );
        assert!(
            remote_tip.to_lowercase().contains("view")
                && remote_tip.to_lowercase().contains("worktree"),
            "remote row tooltip must state activating it views that worktree: {remote_tip}"
        );
    }

    #[test]
    fn cue_shifts_left_of_trash_on_hover_and_hides_during_delete_confirm() {
        let ctx = make_ctx();
        let ids = BranchIds::new(egui::Id::unique("wt-hover-confirm"));
        let mut switcher = open_with_list(sample_list());
        switcher.set_worktree_hints(sample_hints());

        let key = RowKey::Local("feat/worktree-repos-view".to_owned());
        let rest_out = settle_popup(&ctx, &mut switcher, &ids);
        let row_rect = widget_rect(&ctx, ids.row(&key));
        let rest_cue = text_shapes(&rest_out)
            .into_iter()
            .find(|(text, rect)| *text == "view" && row_rect.contains(rect.center()))
            .expect("cue at rest")
            .1;

        // Hover the row so the trash button appears.
        let hover_pos = egui::pos2(row_rect.left() + 50.0, row_rect.center().y);
        let _ = render_popup(
            &ctx,
            &mut switcher,
            &ids,
            vec![egui::Event::PointerMoved(hover_pos)],
        );
        let hover_out = render_popup(
            &ctx,
            &mut switcher,
            &ids,
            vec![egui::Event::PointerMoved(hover_pos)],
        );
        let trash_rect = widget_rect(&ctx, ids.trash(&key));
        let hover_cue = text_shapes(&hover_out)
            .into_iter()
            .find(|(text, rect)| *text == "view" && row_rect.contains(rect.center()))
            .expect("cue still visible beside trash on hover")
            .1;
        assert!(
            hover_cue.right() < trash_rect.left(),
            "cue {:?} must sit strictly left of trash button {:?}",
            hover_cue,
            trash_rect
        );
        assert!(
            hover_cue.right() < rest_cue.right(),
            "cue must shift left when trash appears: hover={hover_cue:?} rest={rest_cue:?}"
        );

        // Activate trash to enter inline delete confirmation: cue must hide.
        click_at(&ctx, &mut switcher, &ids, trash_rect.center());
        assert!(switcher.is_confirming(&key));
        let confirm_out = render_popup(&ctx, &mut switcher, &ids, Vec::new());
        let confirm_texts = text_shapes(&confirm_out);
        assert!(
            confirm_texts
                .iter()
                .any(|(t, r)| t.contains("Delete") && row_rect.contains(r.center())),
            "confirmation text must appear on the row"
        );
        assert!(
            !confirm_texts
                .iter()
                .any(|(t, r)| (*t == "view" || *t == "session") && row_rect.contains(r.center())),
            "cue must hide while delete confirmation is showing"
        );

        // Cancel delete confirmation: cue returns.
        let cancel_rect = widget_rect(&ctx, ids.cancel(&key));
        click_at(&ctx, &mut switcher, &ids, cancel_rect.center());
        assert!(!switcher.is_confirming(&key));
        let restored = render_popup(&ctx, &mut switcher, &ids, Vec::new());
        assert!(
            text_shapes(&restored)
                .iter()
                .any(|(t, r)| *t == "view" && row_rect.contains(r.center())),
            "cue must return after cancelling delete confirmation"
        );
    }

    #[test]
    fn activating_hinted_local_or_tracked_remote_emits_worktree_jump_without_git_switch() {
        let ctx = make_ctx();
        let ids = BranchIds::new(egui::Id::unique("wt-activate-local"));
        let mut switcher = open_with_list(sample_list());
        switcher.set_worktree_hints(sample_hints());

        let _ = render_popup(&ctx, &mut switcher, &ids, Vec::new());
        let feat_row = widget_rect(
            &ctx,
            ids.row(&RowKey::Local("feat/worktree-repos-view".to_owned())),
        );
        click_at(
            &ctx,
            &mut switcher,
            &ids,
            egui::pos2(feat_row.left() + 50.0, feat_row.center().y),
        );
        assert!(
            !switcher.is_open(),
            "activating hinted local row closes list"
        );
        assert_eq!(
            switcher.take_worktree_jump(),
            Some(PathBuf::from("/work/wt/feat-worktree-repos-view"))
        );
        assert_eq!(
            switcher.take_worktree_jump(),
            None,
            "take_worktree_jump consumes once"
        );
        assert_eq!(
            switcher.take_request(),
            None,
            "must NOT start git switch for hinted local branch"
        );

        // Activating a tracked remote row whose local branch is in session worktree jumps to session worktree.
        let ids_remote = BranchIds::new(egui::Id::unique("wt-activate-remote"));
        let mut switcher = open_with_list(sample_list());
        switcher.set_worktree_hints(sample_hints());
        let _ = render_popup(&ctx, &mut switcher, &ids_remote, Vec::new());
        let remote_main = widget_rect(
            &ctx,
            ids_remote.row(&RowKey::Remote {
                remote: "origin".to_owned(),
                name: "main".to_owned(),
            }),
        );
        click_at(
            &ctx,
            &mut switcher,
            &ids_remote,
            egui::pos2(remote_main.left() + 50.0, remote_main.center().y),
        );
        assert!(
            !switcher.is_open(),
            "activating hinted remote row closes list"
        );
        assert_eq!(
            switcher.take_worktree_jump(),
            Some(PathBuf::from("/work/made"))
        );
        assert_eq!(
            switcher.take_request(),
            None,
            "must NOT start SwitchRemote for hinted tracked remote branch"
        );
    }

    #[test]
    fn missing_worktree_branch_and_untracked_remote_fall_through_to_normal_switch() {
        let ctx = make_ctx();
        let ids = BranchIds::new(egui::Id::unique("wt-fallthrough"));
        let mut switcher = open_with_list(sample_list());
        switcher.set_worktree_hints(sample_hints());

        let _ = render_popup(&ctx, &mut switcher, &ids, Vec::new());
        let stale_row = widget_rect(&ctx, ids.row(&RowKey::Local("stale-wt".to_owned())));
        click_at(
            &ctx,
            &mut switcher,
            &ids,
            egui::pos2(stale_row.left() + 50.0, stale_row.center().y),
        );
        assert_eq!(switcher.take_worktree_jump(), None);
        assert_eq!(
            switcher.take_request(),
            Some(BranchRequest::Write(BranchWrite::Switch {
                name: "stale-wt".to_owned()
            }))
        );

        // Untracked remote row whose local name happens to be in worktree_hints still runs SwitchRemote.
        let ids2 = BranchIds::new(egui::Id::unique("wt-fallthrough-remote"));
        let mut switcher = open_with_list(sample_list());
        switcher.set_worktree_hints(sample_hints());
        let _ = render_popup(&ctx, &mut switcher, &ids2, Vec::new());
        let remote_untracked = widget_rect(
            &ctx,
            ids2.row(&RowKey::Remote {
                remote: "origin".to_owned(),
                name: "untracked-wt".to_owned(),
            }),
        );
        click_at(
            &ctx,
            &mut switcher,
            &ids2,
            egui::pos2(remote_untracked.left() + 50.0, remote_untracked.center().y),
        );
        assert_eq!(switcher.take_worktree_jump(), None);
        assert_eq!(
            switcher.take_request(),
            Some(BranchRequest::Write(BranchWrite::SwitchRemote {
                remote: "origin".to_owned(),
                name: "untracked-wt".to_owned(),
            }))
        );
    }

    #[test]
    fn confirming_delete_on_hinted_branch_still_starts_branch_delete() {
        let ctx = make_ctx();
        let ids = BranchIds::new(egui::Id::unique("wt-delete-hinted"));
        let mut switcher = open_with_list(sample_list());
        switcher.set_worktree_hints(sample_hints());

        let key = RowKey::Local("feat/worktree-repos-view".to_owned());
        let mut t = 1.0;
        let _ = render_popup_at(&ctx, &mut switcher, &ids, Some(t), Vec::new());
        let row_rect = widget_rect(&ctx, ids.row(&key));
        let hover_pos = egui::pos2(row_rect.left() + 50.0, row_rect.center().y);
        t += 0.05;
        let _ = render_popup_at(
            &ctx,
            &mut switcher,
            &ids,
            Some(t),
            vec![egui::Event::PointerMoved(hover_pos)],
        );
        t += 0.05;
        let _ = render_popup_at(
            &ctx,
            &mut switcher,
            &ids,
            Some(t),
            vec![egui::Event::PointerMoved(hover_pos)],
        );
        let trash_rect = widget_rect(&ctx, ids.trash(&key));
        t += 0.05;
        let _ = render_popup_at(
            &ctx,
            &mut switcher,
            &ids,
            Some(t),
            vec![egui::Event::PointerMoved(trash_rect.center())],
        );
        t += 0.05;
        let _ = render_popup_at(
            &ctx,
            &mut switcher,
            &ids,
            Some(t),
            vec![
                egui::Event::PointerButton {
                    pos: trash_rect.center(),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: trash_rect.center(),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(switcher.is_confirming(&key));

        // Advance synthetic frame time across arming delay so confirm button arms.
        for _ in 0..16 {
            t += 0.04;
            let _ = render_popup_at(&ctx, &mut switcher, &ids, Some(t), Vec::new());
        }
        let confirm_rect = widget_rect(&ctx, ids.confirm(&key));
        t += 0.04;
        let _ = render_popup_at(
            &ctx,
            &mut switcher,
            &ids,
            Some(t),
            vec![egui::Event::PointerMoved(confirm_rect.center())],
        );
        t += 0.04;
        let _ = render_popup_at(
            &ctx,
            &mut switcher,
            &ids,
            Some(t),
            vec![
                egui::Event::PointerButton {
                    pos: confirm_rect.center(),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: confirm_rect.center(),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );

        assert_eq!(switcher.take_worktree_jump(), None);
        assert_eq!(
            switcher.take_request(),
            Some(BranchRequest::Write(BranchWrite::Delete {
                name: "feat/worktree-repos-view".to_owned(),
            }))
        );
    }

    #[test]
    fn keyboard_focus_shifts_cue_left_of_trash_and_enter_emits_jump() {
        let ctx = make_ctx();
        let ids = BranchIds::new(egui::Id::unique("wt-keyboard-jump"));
        let mut switcher = open_with_list(sample_list());
        switcher.set_worktree_hints(sample_hints());

        // Settle initial popup frames so index 0 (current branch) has focus;
        // ArrowDown then moves to index 1 (feat/worktree-repos-view).
        let _ = settle_popup(&ctx, &mut switcher, &ids);
        let _ = render_popup(
            &ctx,
            &mut switcher,
            &ids,
            vec![egui::Event::Key {
                key: egui::Key::ArrowDown,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let focused_out = settle_popup(&ctx, &mut switcher, &ids);
        let key = RowKey::Local("feat/worktree-repos-view".to_owned());
        let row_rect = widget_rect(&ctx, ids.row(&key));
        let trash_rect = widget_rect(&ctx, ids.trash(&key));
        let cue_rect = text_shapes(&focused_out)
            .into_iter()
            .find(|(text, rect)| *text == "view" && row_rect.contains(rect.center()))
            .expect("focused hinted row keeps cue visible beside trash")
            .1;
        assert!(
            cue_rect.right() < trash_rect.left(),
            "focused row cue {:?} must sit left of trash {:?}",
            cue_rect,
            trash_rect
        );

        let _ = render_popup(
            &ctx,
            &mut switcher,
            &ids,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!switcher.is_open());
        assert_eq!(
            switcher.take_worktree_jump(),
            Some(PathBuf::from("/work/wt/feat-worktree-repos-view"))
        );
        assert_eq!(switcher.take_request(), None);
    }

    #[test]
    fn current_branch_in_hints_never_shows_cue_or_emits_jump() {
        let ctx = make_ctx();
        let ids = BranchIds::new(egui::Id::unique("wt-current-in-hints"));
        let mut switcher = open_with_list(sample_list());
        let mut hints = sample_hints();
        hints.insert(
            "subagent-auth".to_owned(),
            BranchWorktreeHint {
                path: PathBuf::from("/work/wt/subagent-auth"),
                folder: "subagent-auth".to_owned(),
                is_session: false,
            },
        );
        switcher.set_worktree_hints(hints);

        let out = settle_popup(&ctx, &mut switcher, &ids);
        let current_rect = widget_rect(&ctx, ids.row(&RowKey::Local("subagent-auth".to_owned())));
        assert!(
            !text_shapes(&out).iter().any(
                |(t, r)| (*t == "view" || *t == "session") && current_rect.contains(r.center())
            ),
            "current branch must not show cue even if present in hints map"
        );
        click_at(
            &ctx,
            &mut switcher,
            &ids,
            egui::pos2(current_rect.left() + 50.0, current_rect.center().y),
        );
        assert!(!switcher.is_open());
        assert_eq!(switcher.take_worktree_jump(), None);
        assert_eq!(switcher.take_request(), None);
    }
}
