//! The unsaved-edit protection state machine for one open document.
//!
//! While a document has unsaved edits, nothing may throw them away without the
//! user's explicit choice. This module is the rulebook, with no filesystem, no
//! egui and no clock: the file view feeds it what happened (an action was
//! requested, the user chose, a save finished, the file changed on disk) and it
//! answers with the [`Effect`] to carry out.
//!
//! - An action that would discard the edits ([`Intent`]: close the file view,
//!   open another file or a diff, Refresh, close the workspace tab) first asks the user
//!   to Save, Don't Save or Cancel. Cancel changes nothing, Don't Save discards
//!   and continues, Save continues only when the write succeeded; a failed or
//!   conflicting save cancels the action and keeps the edits.
//! - A change on disk under a dirty document never replaces the edits: it shows
//!   a [`Notice`] with Reload and Keep my edits. A save that finds the file
//!   changed asks Overwrite or Cancel. A file deleted on disk keeps the edits
//!   and the next save recreates it.
//! - The document follows an explorer rename or move, and tells the explorer
//!   when deleting would lose edits.
//!
//! Quitting the application is not an [`Intent`]: it spans workspaces and is
//! asked once by the application, which only needs [`UnsavedEdits::is_dirty`]
//! and the path of each dirty document.

use std::path::{Path, PathBuf};

use made_explorer::save::FileVersion;

use crate::diff_view::DiffTarget;

/// An action that would discard a document's unsaved edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    /// Close the file view and return to the terminal.
    Close,
    /// Replace the file view with another file.
    OpenFile(PathBuf),
    /// Replace the file view with the diff of a changed file.
    OpenDiff(DiffTarget),
    /// Replace the file view with an image that is no file.
    OpenImage(made_chat::Image),
    /// Reload the file from disk.
    Refresh,
    /// Close the workspace tab.
    CloseTab,
}

/// The user's answer to the unsaved-changes dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Write the document, then continue.
    Save,
    /// Discard the edits, then continue.
    DontSave,
    /// Do nothing.
    Cancel,
}

/// How a save ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveOutcome {
    /// The bytes are on disk. `still_dirty` when text typed during the write is
    /// not in them.
    Saved {
        /// Whether the document differs from what was written.
        still_dirty: bool,
    },
    /// The file on disk is not the version the edits are based on.
    Conflict,
    /// The write failed; nothing changed on disk.
    Failed(String),
}

/// A state of the document that needs the user's attention, shown as a band
/// inside the file view card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// The file changed on disk while there are unsaved edits.
    DiskChanged,
    /// A save found the file changed on disk and did not write.
    Conflict,
    /// The file no longer exists; saving recreates it.
    Deleted,
    /// A save failed, with the reason.
    SaveFailed(String),
    /// The server's helper predates editing: the text reads but cannot be
    /// saved.
    NeedsUpdatedHelper,
    /// The server no longer keeps the folder this document came from, so it
    /// cannot be saved there; the edits are kept.
    KeptRootUnavailable,
}

/// Why a document whose folder the server no longer keeps cannot be saved.
pub const REASON_KEPT_ROOT_UNAVAILABLE: &str =
    "This file's folder is no longer available to save to. Your edits are kept.";

/// What a [`Notice`] can be answered with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeAction {
    /// Discard the edits and load the file from disk.
    Reload,
    /// Keep the edits; the disk change is acknowledged.
    KeepMyEdits,
    /// Write the document over the changed file.
    Overwrite,
    /// Write nothing and keep the edits.
    CancelOverwrite,
    /// Hide a failure message.
    Dismiss,
}

/// What the file view must do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Nothing.
    None,
    /// Nothing stands in the way of the action: carry it out.
    Proceed(Intent),
    /// Discard the edits (reloading the file when the view stays open), then
    /// carry out the action.
    Discard(Intent),
    /// Write the document. With `overwrite`, over a file that changed on disk.
    Save {
        /// Replace a file that no longer matches the version the edits are based on.
        overwrite: bool,
    },
    /// Replace the document with the file on disk.
    Reload,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Saving {
    /// The action to carry out when the write succeeds.
    then: Option<Intent>,
}

/// The unsaved-edit state of one document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsavedEdits {
    path: PathBuf,
    dirty: bool,
    prompt: Option<Intent>,
    saving: Option<Saving>,
    notice: Option<Notice>,
    /// The disk version the current [`Notice::DiskChanged`] is about.
    pending_disk: Option<Option<FileVersion>>,
    /// The disk version the user already chose to keep their edits over.
    acknowledged: Option<Option<FileVersion>>,
}

impl UnsavedEdits {
    /// A document without unsaved edits, open from `path`.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            dirty: false,
            prompt: None,
            saving: None,
            notice: None,
            pending_disk: None,
            acknowledged: None,
        }
    }

    /// The path of the document, followed through renames and moves.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the document has unsaved edits.
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// The action waiting for the user's choice, while the dialog is open.
    #[must_use]
    pub fn prompt(&self) -> Option<&Intent> {
        self.prompt.as_ref()
    }

    /// The band the file view shows, if any.
    #[must_use]
    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// Whether a save is being written.
    #[must_use]
    pub const fn is_saving(&self) -> bool {
        self.saving.is_some()
    }

    /// Whether the document must not be edited right now: the dialog is open,
    /// or a save is being written for an action that continues afterwards and
    /// would lose any text typed meanwhile.
    #[must_use]
    pub fn blocks_input(&self) -> bool {
        self.prompt.is_some()
            || self
                .saving
                .as_ref()
                .is_some_and(|saving| saving.then.is_some())
    }

    /// Records whether the document currently has unsaved edits.
    pub fn edited(&mut self, dirty: bool) {
        self.dirty = dirty;
    }

    /// An action that would discard the edits was requested.
    ///
    /// A clean document lets it through. A dirty one opens the dialog and waits
    /// for [`UnsavedEdits::choose`]. While the dialog is open or a save is
    /// being written, further requests are ignored: the first ask stands.
    pub fn request(&mut self, intent: Intent) -> Effect {
        if self.prompt.is_some() || self.saving.is_some() {
            return Effect::None;
        }
        if !self.dirty {
            return Effect::Proceed(intent);
        }
        self.prompt = Some(intent);
        Effect::None
    }

    /// The user answered the dialog.
    pub fn choose(&mut self, choice: Choice) -> Effect {
        let Some(intent) = self.prompt.take() else {
            return Effect::None;
        };
        match choice {
            Choice::Cancel => Effect::None,
            Choice::DontSave => {
                self.discarded();
                Effect::Discard(intent)
            }
            Choice::Save => {
                self.saving = Some(Saving { then: Some(intent) });
                Effect::Save { overwrite: false }
            }
        }
    }

    /// The Save control or the save shortcut. Saves only a dirty document, one
    /// write at a time.
    pub fn save_requested(&mut self) -> Effect {
        if !self.dirty || self.saving.is_some() || self.prompt.is_some() {
            return Effect::None;
        }
        self.saving = Some(Saving { then: None });
        Effect::Save { overwrite: false }
    }

    /// The write ended.
    pub fn save_finished(&mut self, outcome: SaveOutcome) -> Effect {
        let Some(saving) = self.saving.take() else {
            return Effect::None;
        };
        match outcome {
            SaveOutcome::Saved { still_dirty } => {
                self.dirty = still_dirty;
                self.notice = None;
                self.pending_disk = None;
                self.acknowledged = None;
                match saving.then {
                    Some(intent) => Effect::Proceed(intent),
                    None => Effect::None,
                }
            }
            SaveOutcome::Conflict => {
                // The pending action is cancelled; the edits stay.
                self.notice = Some(Notice::Conflict);
                Effect::None
            }
            SaveOutcome::Failed(reason) => {
                self.notice = Some(Notice::SaveFailed(reason));
                Effect::None
            }
        }
    }

    /// The file on disk is not what the document was read from. `version`
    /// describes it, or is `None` when it is no longer editable text.
    ///
    /// A clean document simply reloads. A dirty one keeps its edits and shows
    /// [`Notice::DiskChanged`], unless the user already chose to keep their
    /// edits over this very version.
    pub fn disk_changed(&mut self, version: Option<FileVersion>) -> Effect {
        if !self.dirty {
            return Effect::Reload;
        }
        if self.acknowledged.as_ref() == Some(&version) {
            return Effect::None;
        }
        if matches!(self.notice, Some(Notice::Conflict)) {
            return Effect::None;
        }
        self.pending_disk = Some(version);
        self.notice = Some(Notice::DiskChanged);
        Effect::None
    }

    /// The file on disk is what the edits are based on again, as when another
    /// program put its old content back: a band about a change or a deletion
    /// no longer applies.
    pub fn disk_matches(&mut self) {
        if matches!(self.notice, Some(Notice::DiskChanged | Notice::Deleted)) {
            self.notice = None;
        }
        self.pending_disk = None;
    }

    /// The file was deleted or renamed away on disk.
    ///
    /// A dirty document keeps its edits and says so; a save recreates the file.
    /// A clean document has nothing to protect: the file view shows its
    /// unavailable message.
    pub fn file_deleted(&mut self) -> Effect {
        if self.dirty {
            self.notice = Some(Notice::Deleted);
        }
        Effect::None
    }

    /// The user answered a [`Notice`].
    pub fn notice_action(&mut self, action: NoticeAction) -> Effect {
        match action {
            NoticeAction::Reload => {
                self.discarded();
                Effect::Reload
            }
            NoticeAction::KeepMyEdits => {
                if matches!(self.notice, Some(Notice::DiskChanged)) {
                    self.acknowledged = self.pending_disk.take();
                    self.notice = None;
                }
                Effect::None
            }
            NoticeAction::Overwrite => {
                if matches!(self.notice, Some(Notice::Conflict)) && self.saving.is_none() {
                    self.notice = None;
                    self.saving = Some(Saving { then: None });
                    return Effect::Save { overwrite: true };
                }
                Effect::None
            }
            NoticeAction::CancelOverwrite | NoticeAction::Dismiss => {
                self.notice = None;
                Effect::None
            }
        }
    }

    /// The edits were dropped: the document is what is on disk again.
    pub fn discarded(&mut self) {
        self.dirty = false;
        self.notice = None;
        self.pending_disk = None;
        self.acknowledged = None;
    }

    /// The file or a folder above it was renamed or moved through the explorer.
    /// The document follows; its edits and state stay. Returns whether the path
    /// changed.
    pub fn retarget(&mut self, from: &Path, to: &Path) -> bool {
        let Ok(rest) = self.path.strip_prefix(from) else {
            return false;
        };
        self.path = if rest.as_os_str().is_empty() {
            to.to_path_buf()
        } else {
            to.join(rest)
        };
        true
    }

    /// Whether deleting `deleted` (the file or a folder above it) would throw
    /// unsaved edits away. The delete confirmation says so.
    #[must_use]
    pub fn edits_lost_by_deleting(&self, deleted: &Path) -> bool {
        self.dirty && self.path.starts_with(deleted)
    }
}
