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

use std::collections::VecDeque;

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
                } else {
                    self.start(BranchWrite::Switch { name: name.clone() });
                }
            }
            RowKey::Remote { remote, name } => self.start(BranchWrite::SwitchRemote {
                remote: remote.clone(),
                name: name.clone(),
            }),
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

        // The right side: busy state, the confirmation, or the trash.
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
        if !show_trash {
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
            _ => hover_name.clone(),
        };
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                !disabled,
                if row.current {
                    format!("{hover_name}, {CURRENT_TOOLTIP}")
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
