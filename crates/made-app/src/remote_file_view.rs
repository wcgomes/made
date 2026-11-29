//! The open file of a remote workspace: an editable document or a media view,
//! and everything the user may lose in it.
//!
//! This is the remote counterpart of the file session the explorer keeps for a
//! local file, built from the same parts: the editor, the media view and the
//! unsaved-edit rulebook of [`crate::unsaved`]. It never touches a filesystem.
//! What the server read arrives as results of the remote workspace; a save
//! leaves as a request the server runs against the version the document was
//! based on, so a file that changed on the server is a conflict and never an
//! overwrite. Edits are never replaced by a read, kept when the connection
//! drops and never sent again by anyone but the user.

use std::path::PathBuf;

use made_explorer::{
    document::{Document, PreparedSave},
    media::{classify, MediaKind},
};
use made_remote::protocol::{
    ErrorCode, FileVersionWire, MediaState, OwningRoot, PreviewKind, RemotePath, SaveWire,
};

use crate::{
    editor_view::EditorView,
    explorer_view::{PreviewLine, PreviewSpan},
    media_view::MediaView,
    remote_workspace::{
        save_outcome, ActionError, RemoteWorkspace, SaveRequest, REASON_CONNECTION_LOST,
    },
    theme,
    unsaved::{Choice, Effect, Intent, Notice, NoticeAction, SaveOutcome, UnsavedEdits},
};

/// The editable text of the open file and the version the server stamped on it.
struct Editing {
    editor: EditorView,
    version: FileVersionWire,
}

/// A save on its way: the bytes' document state, to become the baseline when
/// the server confirms.
struct Saving {
    id: u64,
    prepared: PreparedSave,
}

/// One open remote file.
pub struct RemoteFileView {
    path: RemotePath,
    /// The path as text, for the editor's syntax choice and the header.
    display: PathBuf,
    /// The root that owned the file when the explorer changed root on its own:
    /// the file stays open and saves under it.
    owner: Option<OwningRoot>,
    editing: Option<Editing>,
    /// A text file the user cannot write.
    read_only_text: bool,
    media: Option<MediaView>,
    unsaved: UnsavedEdits,
    saving: Option<Saving>,
    /// A write the rulebook asked for, until it is handed to the workspace:
    /// whether it overwrites a file that changed on the server.
    pending_save: Option<bool>,
    /// The file to open once the unsaved-changes dialog lets the current one go.
    opening: Option<RemotePath>,
    /// The server could not keep the folder this kept document came from.
    retention_lost: Option<Notice>,
}

impl std::fmt::Debug for RemoteFileView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RemoteFileView")
            .field("dirty", &self.is_dirty())
            .field("retained", &self.owner.is_some())
            .finish_non_exhaustive()
    }
}

/// What the file view's owner has to do about an [`Effect`] of the rulebook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing.
    None,
    /// Close the file view and return to the terminal.
    Close,
    /// Open another file.
    Open(RemotePath),
    /// Read the file from the server again.
    Reload,
    /// Close the workspace tab.
    CloseTab,
    /// Replace the file view with a change diff.
    Diff(crate::diff_view::DiffTarget),
}

fn display_path(path: &RemotePath) -> PathBuf {
    crate::explorer_file_ops::remote_display_path(path)
}

/// Text lines in the editor's primary color, until its worker colors them.
fn plain_lines(text: &str) -> Vec<PreviewLine> {
    let color = [
        theme::TEXT_PRIMARY.r(),
        theme::TEXT_PRIMARY.g(),
        theme::TEXT_PRIMARY.b(),
    ];
    text.split('\n')
        .map(|line| PreviewLine {
            spans: vec![PreviewSpan {
                text: line.to_owned(),
                color,
                bold: false,
                italic: false,
                underline: false,
            }],
        })
        .collect()
}

impl RemoteFileView {
    /// A file view waiting for the server's first answer.
    pub fn new(path: RemotePath) -> Self {
        let display = display_path(&path);
        Self {
            unsaved: UnsavedEdits::new(display.clone()),
            path,
            display,
            owner: None,
            editing: None,
            read_only_text: false,
            media: None,
            saving: None,
            pending_save: None,
            opening: None,
            retention_lost: None,
        }
    }

    pub fn path(&self) -> &RemotePath {
        &self.path
    }

    pub fn display_path(&self) -> &std::path::Path {
        &self.display
    }

    pub fn is_dirty(&self) -> bool {
        self.editing
            .as_ref()
            .is_some_and(|editing| editing.editor.is_modified())
    }

    /// Whether a save is waiting for the server.
    pub fn is_saving(&self) -> bool {
        self.saving.is_some()
    }

    /// Whether the editor holds the document (and not a read-only message).
    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }

    pub fn read_only_text(&self) -> bool {
        self.read_only_text
    }

    pub fn owner(&self) -> Option<&OwningRoot> {
        self.owner.as_ref()
    }

    /// The rulebook, told what the editor holds right now.
    fn unsaved(&mut self) -> &mut UnsavedEdits {
        let dirty = self.is_dirty();
        self.unsaved.edited(dirty);
        &mut self.unsaved
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.unsaved.notice().or(self.retention_lost.as_ref())
    }

    /// The server could not keep the folder this kept document came from: it
    /// can no longer be saved there. The edits stay, a notice says so, and a
    /// save fails at once with the reason instead of being sent.
    pub fn retention_failed(&mut self) {
        if self.owner.is_some() {
            self.retention_lost = Some(Notice::KeptRootUnavailable);
        }
    }

    /// The action waiting for the user's choice in the unsaved-changes dialog.
    pub fn prompt(&self) -> Option<&Intent> {
        self.unsaved.prompt()
    }

    pub fn blocks_input(&self) -> bool {
        self.unsaved.blocks_input()
    }

    pub fn editor_mut(&mut self) -> Option<&mut EditorView> {
        self.editing.as_mut().map(|editing| &mut editing.editor)
    }

    pub fn file_size(&self) -> Option<u64> {
        self.editing.as_ref().map(|editing| editing.version.size)
    }

    /// The editor and the media view for one frame. An SVG's media view follows
    /// the text the editor holds.
    pub fn parts(&mut self) -> (Option<&mut EditorView>, Option<&mut MediaView>) {
        if let (Some(media), Some(editing)) = (self.media.as_mut(), self.editing.as_ref()) {
            media.sync_svg_source(
                editing.editor.text(),
                !editing.editor.is_modified(),
                Some(editing.version.size),
            );
        }
        (
            self.editing.as_mut().map(|editing| &mut editing.editor),
            self.media.as_mut(),
        )
    }

    /// Finish what the workers started: highlighting and decoding.
    pub fn poll(&mut self) {
        if let Some(editing) = self.editing.as_mut() {
            editing.editor.poll();
        }
        if let Some(media) = self.media.as_mut() {
            media.poll();
        }
    }

    /// The server read the document. A clean document takes it; a document
    /// with unsaved edits never does: the read only says whether the server's
    /// file still is what the edits are based on.
    pub fn apply_document(
        &mut self,
        kind: PreviewKind,
        version: Option<FileVersionWire>,
        writable: bool,
        text: &str,
    ) -> Outcome {
        let dirty = self.is_dirty();
        match (kind, version) {
            (PreviewKind::Text, Some(version)) => {
                self.read_only_text = !writable;
                if dirty {
                    let same = self.editing.as_ref().is_some_and(|editing| {
                        (editing.version.size, editing.version.hash) == (version.size, version.hash)
                    });
                    if same {
                        if let Some(editing) = self.editing.as_mut() {
                            editing.version = version;
                        }
                        self.unsaved.disk_matches();
                        return Outcome::None;
                    }
                    let effect = self.unsaved().disk_changed(Some(version.to_version()));
                    return self.carry_out(effect);
                }
                match self.editing.as_mut() {
                    // What the editor already shows, as after this view's own save.
                    Some(editing)
                        if (editing.version.size, editing.version.hash)
                            == (version.size, version.hash) =>
                    {
                        editing.version = version;
                    }
                    _ => {
                        let document = Document::parse(text);
                        let mut editor =
                            EditorView::new(document, self.display.clone(), plain_lines(text));
                        // The colors are made off the UI thread.
                        editor.note_document_changed();
                        self.editing = Some(Editing { editor, version });
                    }
                }
                self.unsaved.disk_matches();
                Outcome::None
            }
            (PreviewKind::Missing, _) if dirty => {
                let effect = self.unsaved().file_deleted();
                self.carry_out(effect)
            }
            _ if dirty => {
                let effect = self.unsaved().disk_changed(None);
                self.carry_out(effect)
            }
            _ => {
                self.read_only_text = false;
                self.editing = None;
                Outcome::None
            }
        }
    }

    /// The server read the bytes of an image, SVG or font.
    pub fn apply_media(&mut self, state: MediaState, size: u64, bytes: Vec<u8>) {
        let Some(kind) = classify(&self.display) else {
            return;
        };
        // A document with unsaved edits is not replaced by a read, and an SVG's
        // rendering follows its editor.
        if kind == MediaKind::Svg && self.is_dirty() {
            return;
        }
        self.media = Some(MediaView::from_remote(
            self.display.clone(),
            kind,
            state,
            size,
            bytes,
        ));
    }

    /// An action that would discard the edits (see [`Intent`]).
    pub fn request(&mut self, intent: Intent) -> Outcome {
        let effect = self.unsaved().request(intent);
        self.carry_out(effect)
    }

    /// Ask to open another file; the dialog decides what happens to the edits.
    pub fn request_open(&mut self, path: RemotePath) -> Outcome {
        self.opening = Some(path.clone());
        self.request(Intent::OpenFile(display_path(&path)))
    }

    /// Ask to show a diff in place of this file; the dialog decides what
    /// happens to the edits.
    pub fn request_diff(&mut self, target: crate::diff_view::DiffTarget) -> Outcome {
        self.request(Intent::OpenDiff(target))
    }

    /// The user answered the unsaved-changes dialog.
    pub fn choose(&mut self, choice: Choice) -> Outcome {
        let effect = self.unsaved().choose(choice);
        self.carry_out(effect)
    }

    /// The user answered the notice band.
    pub fn answer_notice(&mut self, action: NoticeAction) -> Outcome {
        let effect = self.unsaved().notice_action(action);
        self.carry_out(effect)
    }

    /// The Save control or the save shortcut.
    pub fn save_requested(&mut self) -> Outcome {
        let effect = self.unsaved().save_requested();
        self.carry_out(effect)
    }

    /// Carry out what the rulebook asked for, except what needs the workspace.
    fn carry_out(&mut self, effect: Effect) -> Outcome {
        match effect {
            Effect::None => Outcome::None,
            Effect::Proceed(intent) => self.run(intent),
            Effect::Discard(intent) => {
                self.discard_edits();
                self.run(intent)
            }
            Effect::Reload => {
                self.discard_edits();
                Outcome::Reload
            }
            // The write needs the workspace: see `begin_save`.
            Effect::Save { overwrite } => {
                self.pending_save = Some(overwrite);
                Outcome::None
            }
        }
    }

    fn run(&mut self, intent: Intent) -> Outcome {
        match intent {
            Intent::Close => Outcome::Close,
            Intent::OpenFile(_) => self.opening.take().map_or(Outcome::None, Outcome::Open),
            Intent::Refresh => Outcome::Reload,
            Intent::CloseTab => Outcome::CloseTab,
            Intent::OpenDiff(target) => Outcome::Diff(target),
        }
    }

    /// Drop the edits: the document is the file as last read or saved.
    fn discard_edits(&mut self) {
        if let Some(editing) = self.editing.as_mut() {
            editing.editor.document_mut().discard_edits();
            editing.editor.note_document_changed();
            editing.editor.reset_history();
        }
        self.unsaved.discarded();
    }

    /// Start the write the rulebook asked for, if it asked for one. The bytes
    /// are the document's text with its own line endings; the server compares
    /// the file with the version the document was based on and writes in one
    /// step. During a disconnection or against an older helper nothing is
    /// queued: the edits stay and the reason is shown.
    pub fn begin_save(&mut self, workspace: &mut RemoteWorkspace) -> Outcome {
        let Some(overwrite) = self.pending_save.take() else {
            return Outcome::None;
        };
        if self.retention_lost.is_some() {
            let effect = self.unsaved.save_finished(SaveOutcome::Failed(
                crate::unsaved::REASON_KEPT_ROOT_UNAVAILABLE.to_owned(),
            ));
            return self.carry_out(effect);
        }
        let Some(editing) = self.editing.as_mut() else {
            return Outcome::None;
        };
        let prepared = editing.editor.document().prepare_save();
        let request = SaveRequest {
            path: self.path.clone(),
            bytes: prepared.bytes.clone(),
            expected: editing.version,
            overwrite,
            owner: self.owner.clone(),
        };
        match workspace.save_document(request) {
            Ok(id) => {
                self.saving = Some(Saving { id, prepared });
                Outcome::None
            }
            Err(error) => {
                let reason = match error {
                    ActionError::Busy => "A save is already being written.".to_owned(),
                    other => other.reason().to_owned(),
                };
                let effect = self.unsaved.save_finished(SaveOutcome::Failed(reason));
                self.carry_out(effect)
            }
        }
    }

    /// The server's answer to the save with `id`.
    pub fn save_result(&mut self, id: u64, outcome: &SaveWire) -> Outcome {
        let Some(saving) = self.saving.take_if(|saving| saving.id == id) else {
            return Outcome::None;
        };
        let mapped = match outcome {
            SaveWire::Saved { version, .. } => {
                if let Some(editing) = self.editing.as_mut() {
                    editing.editor.document_mut().apply_saved(saving.prepared);
                    editing.editor.refresh_modified();
                    editing.version = *version;
                }
                SaveOutcome::Saved {
                    still_dirty: self.is_dirty(),
                }
            }
            other => save_outcome(other),
        };
        let effect = self.unsaved().save_finished(mapped);
        self.carry_out(effect)
    }

    /// A save ended without a result: the connection dropped, the server did
    /// not answer in time, or it refused the request. The edits are kept and
    /// nothing is sent again.
    pub fn save_failed(&mut self, id: Option<u64>, code: ErrorCode) -> Outcome {
        if id.is_none_or(|id| self.saving.as_ref().is_some_and(|saving| saving.id == id)) {
            self.saving = None;
        } else {
            return Outcome::None;
        }
        let reason = match code {
            ErrorCode::SessionLost => REASON_CONNECTION_LOST.to_owned(),
            ErrorCode::Timeout => "The server did not answer in time. The file may or may not \
                have been written; saving again checks."
                .to_owned(),
            _ => "The save could not be completed. Nothing was confirmed written.".to_owned(),
        };
        let effect = self.unsaved().save_finished(SaveOutcome::Failed(reason));
        self.carry_out(effect)
    }

    /// The explorer changed root on its own: this file stays open on its own
    /// path and saves under the root that owned it.
    /// Whether this call started the retention (the first one), which is when
    /// the server is told to keep the root.
    pub fn retain(&mut self, owner: OwningRoot) -> bool {
        if self.owner.is_some() {
            return false;
        }
        self.owner = Some(owner);
        true
    }

    /// The file was renamed or moved through the explorer.
    pub fn retarget(&mut self, from: &RemotePath, to: &RemotePath) {
        let moved = if &self.path == from {
            Some(to.clone())
        } else if self.path.is_within(from) {
            let rest = &self.path.as_bytes()[from.as_bytes().len()..];
            let mut bytes = to.as_bytes().to_vec();
            bytes.extend_from_slice(rest);
            RemotePath::new(bytes).ok()
        } else {
            None
        };
        if let Some(path) = moved {
            self.unsaved
                .retarget(&display_path(from), &display_path(to));
            self.display = display_path(&path);
            self.path = path;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote_workspace::RemoteFeatures;
    use made_remote::protocol::{
        AuthorityId, DiskWire, Identity, Operation, SaveFailure, TabCapability, WireEnvelope,
    };

    fn path(text: &str) -> RemotePath {
        RemotePath::new(text.as_bytes().to_vec()).unwrap()
    }

    fn workspace() -> RemoteWorkspace {
        let mut workspace = RemoteWorkspace::new(
            Identity {
                authority: AuthorityId([3; 16]),
                tab: TabCapability::random().unwrap(),
                epoch: 1,
                generation: 1,
            },
            path("/project"),
        )
        .unwrap();
        workspace.set_features(RemoteFeatures {
            editing: true,
            media: true,
            file_ops: true,
            git_diff: true,
            git_branches: true,
            git_discard: true,
        });
        workspace
    }

    fn version(bytes: &[u8]) -> FileVersionWire {
        FileVersionWire::from_version(&made_explorer::save::FileVersion::of_contents(bytes, None))
    }

    fn opened(text: &str) -> RemoteFileView {
        let mut file = RemoteFileView::new(path("/project/a.txt"));
        let outcome = file.apply_document(
            PreviewKind::Text,
            Some(version(text.as_bytes())),
            true,
            text,
        );
        assert_eq!(outcome, Outcome::None);
        file
    }

    fn type_text(file: &mut RemoteFileView, extra: &str) {
        let editor = file.editor_mut().expect("an editable document");
        editor.document_mut().text_mut().push_str(extra);
        editor.note_document_changed();
    }

    /// Acknowledge a whole save and return its commit request.
    fn acknowledge_to_commit(workspace: &mut RemoteWorkspace) -> (Vec<u8>, WireEnvelope) {
        let mut bytes = Vec::new();
        while let Some(request) = workspace.next_command() {
            match &request.operation {
                Operation::SaveChunk { data, .. } => bytes.extend_from_slice(data.as_bytes()),
                Operation::SaveCommit { .. } => return (bytes, request),
                _ => {}
            }
            workspace
                .accept(WireEnvelope::new(
                    request.identity.clone(),
                    request.request_id,
                    Operation::Ack,
                ))
                .unwrap();
        }
        panic!("the save never reached its commit")
    }

    fn save_started(file: &mut RemoteFileView, workspace: &mut RemoteWorkspace) -> u64 {
        assert_eq!(file.save_requested(), Outcome::None);
        assert_eq!(file.begin_save(workspace), Outcome::None);
        assert!(file.is_saving());
        match workspace.next_command().map(|request| request.operation) {
            Some(Operation::SaveBegin { save_id, .. }) => save_id,
            other => panic!("expected the save to begin: {other:?}"),
        }
    }

    #[test]
    fn a_kept_document_whose_root_could_not_be_kept_says_so_and_never_sends_a_save() {
        let mut workspace = workspace();
        let mut file = opened("one\n");
        type_text(&mut file, "two\n");
        assert!(file.retain(OwningRoot {
            generation: 1,
            path: path("/project"),
        }));
        file.retention_failed();
        assert_eq!(file.notice(), Some(&Notice::KeptRootUnavailable));
        // The edits are kept, and the save fails at once with the reason.
        assert!(file.is_dirty());
        assert_eq!(file.save_requested(), Outcome::None);
        assert_eq!(file.begin_save(&mut workspace), Outcome::None);
        assert!(
            workspace.next_command().is_none(),
            "nothing is sent for a folder the server no longer keeps"
        );
        assert!(file.is_dirty() && !file.is_saving());
        assert!(matches!(file.notice(), Some(Notice::SaveFailed(_))));
        file.answer_notice(NoticeAction::Dismiss);
        assert_eq!(file.notice(), Some(&Notice::KeptRootUnavailable));
        // A document that was never kept has nothing to lose.
        let mut plain = opened("one\n");
        plain.retention_failed();
        assert!(plain.notice().is_none());
    }

    #[test]
    fn a_remote_document_saves_its_exact_bytes_with_crlf_and_is_clean_afterwards() {
        let mut workspace = workspace();
        let original = "one\r\ntwo\r\n";
        let mut file = opened(original);
        assert!(!file.is_dirty());
        type_text(&mut file, "three\n");
        assert!(file.is_dirty());
        assert_eq!(file.save_requested(), Outcome::None);
        assert_eq!(file.begin_save(&mut workspace), Outcome::None);
        // The begin goes first; then every chunk, then the commit.
        let begin = workspace.next_command().unwrap();
        let Operation::SaveBegin {
            save_id,
            expected,
            overwrite,
            owner,
            total,
            ..
        } = begin.operation.clone()
        else {
            panic!("SaveBegin")
        };
        assert_eq!(expected, version(original.as_bytes()));
        assert!(!overwrite && owner.is_none());
        workspace
            .accept(WireEnvelope::new(
                begin.identity.clone(),
                begin.request_id,
                Operation::Ack,
            ))
            .unwrap();
        let (sent, commit) = acknowledge_to_commit(&mut workspace);
        assert_eq!(
            sent, b"one\r\ntwo\r\nthree\r\n",
            "CRLF preserved, new line in the file's style"
        );
        assert_eq!(total, sent.len() as u64);
        let saved_version = version(&sent);
        let reply = made_remote::protocol::SaveWire::Saved {
            version: saved_version,
            recreated: false,
        };
        workspace
            .accept(WireEnvelope::new(
                commit.identity.clone(),
                commit.request_id,
                Operation::SaveResult {
                    save_id,
                    outcome: reply,
                },
            ))
            .unwrap();
        assert_eq!(file.save_result(save_id, &reply), Outcome::None);
        assert!(!file.is_dirty() && !file.is_saving());
        assert_eq!(file.file_size(), Some(sent.len() as u64));
        // A re-read of what was just saved is the same document: no reset.
        let text = "one\ntwo\nthree\n";
        assert_eq!(
            file.apply_document(PreviewKind::Text, Some(saved_version), true, text),
            Outcome::None
        );
        assert!(file.notice().is_none());
    }

    #[test]
    fn a_save_conflict_keeps_the_edits_and_overwrites_only_on_the_users_choice() {
        let mut workspace = workspace();
        let mut file = opened("one\n");
        type_text(&mut file, "mine\n");
        let id = save_started(&mut file, &mut workspace);
        let conflict = made_remote::protocol::SaveWire::Conflict {
            disk: DiskWire::Changed,
        };
        assert_eq!(file.save_result(id, &conflict), Outcome::None);
        assert_eq!(file.notice(), Some(&Notice::Conflict));
        assert!(file.is_dirty(), "the edits are kept");
        // Cancel writes nothing.
        assert_eq!(
            file.answer_notice(NoticeAction::CancelOverwrite),
            Outcome::None
        );
        assert!(file.notice().is_none());
        while workspace.next_command().is_some() {}
        assert_eq!(
            workspace.pending_count(),
            1,
            "only the unanswered first begin"
        );
        // Save again, conflict again, then Overwrite: the next write says so.
        let id = {
            workspace.cancel_save(id);
            while workspace.next_command().is_some() {}
            save_started(&mut file, &mut workspace)
        };
        assert_eq!(file.save_result(id, &conflict), Outcome::None);
        assert_eq!(file.answer_notice(NoticeAction::Overwrite), Outcome::None);
        assert_eq!(file.begin_save(&mut workspace), Outcome::None);
        let Some(Operation::SaveBegin { overwrite, .. }) =
            workspace.next_command().map(|request| request.operation)
        else {
            panic!("an overwriting save began")
        };
        assert!(overwrite);
    }

    #[test]
    fn a_save_while_disconnected_fails_with_the_ssh_reason_and_keeps_the_edits() {
        let mut workspace = workspace();
        let mut file = opened("one\n");
        type_text(&mut file, "more\n");
        workspace.disconnect();
        assert_eq!(file.save_requested(), Outcome::None);
        assert_eq!(file.begin_save(&mut workspace), Outcome::None);
        assert_eq!(
            file.notice(),
            Some(&Notice::SaveFailed(REASON_CONNECTION_LOST.to_owned()))
        );
        assert!(file.is_dirty() && !file.is_saving());
        assert!(workspace.next_command().is_none());
        // The connection returns: nothing was replayed, and saving again
        // succeeds in being sent.
        workspace.reattach(2).unwrap();
        workspace.set_features(RemoteFeatures {
            editing: true,
            ..RemoteFeatures::default()
        });
        while workspace.next_command().is_some() {}
        assert_eq!(file.answer_notice(NoticeAction::Dismiss), Outcome::None);
        let _ = save_started(&mut file, &mut workspace);
    }

    #[test]
    fn a_save_lost_to_the_connection_is_a_failure_with_edits_kept_and_never_resent() {
        let mut workspace = workspace();
        let mut file = opened("one\n");
        type_text(&mut file, "more\n");
        let id = save_started(&mut file, &mut workspace);
        workspace.disconnect();
        let lost = workspace.take_lost();
        assert!(lost.iter().any(|failure| failure.save_id == Some(id)));
        for failure in lost {
            let _ = file.save_failed(failure.save_id, failure.code);
        }
        assert!(!file.is_saving() && file.is_dirty());
        assert_eq!(
            file.notice(),
            Some(&Notice::SaveFailed(REASON_CONNECTION_LOST.to_owned()))
        );
        workspace.reattach(2).unwrap();
        while let Some(request) = workspace.next_command() {
            assert!(!matches!(
                request.operation,
                Operation::SaveBegin { .. }
                    | Operation::SaveChunk { .. }
                    | Operation::SaveCommit { .. }
            ));
        }
    }

    #[test]
    fn edits_are_never_replaced_by_a_read_and_a_server_change_shows_the_disk_notice() {
        let mut file = opened("one\n");
        type_text(&mut file, "mine\n");
        // The same file read again: nothing to say.
        assert_eq!(
            file.apply_document(PreviewKind::Text, Some(version(b"one\n")), true, "one\n"),
            Outcome::None
        );
        assert!(file.notice().is_none());
        // Another server process changed it.
        assert_eq!(
            file.apply_document(
                PreviewKind::Text,
                Some(version(b"theirs\n")),
                true,
                "theirs\n"
            ),
            Outcome::None
        );
        assert_eq!(file.notice(), Some(&Notice::DiskChanged));
        assert_eq!(file.editor_mut().unwrap().text(), "one\nmine\n");
        // It was deleted.
        let mut other = opened("one\n");
        type_text(&mut other, "mine\n");
        assert_eq!(
            other.apply_document(PreviewKind::Missing, None, false, ""),
            Outcome::None
        );
        assert_eq!(other.notice(), Some(&Notice::Deleted));
        assert!(other.is_dirty());
        // Reload takes the server's text and drops the edits.
        assert_eq!(file.answer_notice(NoticeAction::Reload), Outcome::Reload);
        assert!(!file.is_dirty());
        // A clean document just takes the read.
        let mut clean = opened("one\n");
        clean.apply_document(PreviewKind::Text, Some(version(b"new\n")), true, "new\n");
        assert_eq!(clean.editor_mut().unwrap().text(), "new\n");
    }

    #[test]
    fn closing_or_opening_another_file_asks_first_and_only_a_successful_save_continues() {
        let mut workspace = workspace();
        let mut file = opened("one\n");
        type_text(&mut file, "mine\n");
        // Close: the dialog opens, Cancel changes nothing.
        assert_eq!(file.request(Intent::Close), Outcome::None);
        assert_eq!(file.prompt(), Some(&Intent::Close));
        assert_eq!(file.choose(Choice::Cancel), Outcome::None);
        assert!(file.is_dirty());
        // Don't Save discards and closes.
        assert_eq!(file.request(Intent::Close), Outcome::None);
        let mut discarding = opened("one\n");
        type_text(&mut discarding, "mine\n");
        assert_eq!(discarding.request(Intent::Close), Outcome::None);
        assert_eq!(discarding.choose(Choice::DontSave), Outcome::Close);
        // Save then continue: only after the server confirms.
        file.choose(Choice::Cancel);
        let target = path("/project/b.txt");
        assert_eq!(file.request_open(target.clone()), Outcome::None);
        assert_eq!(file.choose(Choice::Save), Outcome::None);
        assert_eq!(file.begin_save(&mut workspace), Outcome::None);
        assert!(file.is_saving());
        let Some(Operation::SaveBegin { save_id, .. }) =
            workspace.next_command().map(|request| request.operation)
        else {
            panic!("the save began")
        };
        // A refused save cancels the action and keeps the edits.
        let refused = made_remote::protocol::SaveWire::Failed {
            reason: SaveFailure::ReadOnly,
        };
        assert_eq!(file.save_result(save_id, &refused), Outcome::None);
        assert!(file.is_dirty());
        assert!(matches!(file.notice(), Some(Notice::SaveFailed(_))));
        // The retry that succeeds continues with the open.
        file.answer_notice(NoticeAction::Dismiss);
        assert_eq!(file.request_open(target.clone()), Outcome::None);
        assert_eq!(file.choose(Choice::Save), Outcome::None);
        assert_eq!(file.begin_save(&mut workspace), Outcome::None);
        let Some(Operation::SaveBegin { save_id, .. }) =
            std::iter::from_fn(|| workspace.next_command())
                .map(|request| request.operation)
                .last()
        else {
            panic!("the save began")
        };
        let saved = made_remote::protocol::SaveWire::Saved {
            version: version(b"one\nmine\n"),
            recreated: false,
        };
        assert_eq!(file.save_result(save_id, &saved), Outcome::Open(target));
        assert!(!file.is_dirty());
    }

    #[test]
    fn a_file_kept_open_across_a_root_change_saves_under_the_root_that_owned_it() {
        let mut workspace = workspace();
        let mut file = opened("one\n");
        let owner = workspace.owning_root();
        type_text(&mut file, "mine\n");
        file.retain(owner.clone());
        assert_eq!(file.owner(), Some(&owner));
        assert_eq!(file.save_requested(), Outcome::None);
        assert_eq!(file.begin_save(&mut workspace), Outcome::None);
        let Some(Operation::SaveBegin {
            owner: sent,
            path: target,
            ..
        }) = workspace.next_command().map(|request| request.operation)
        else {
            panic!("SaveBegin")
        };
        assert_eq!(sent, Some(owner));
        assert_eq!(target, path("/project/a.txt"));
        // A second retain (a later root change) never moves it to a newer root.
        file.retain(made_remote::protocol::OwningRoot {
            generation: 9,
            path: path("/elsewhere"),
        });
        assert_eq!(file.owner().unwrap().generation, 1);
    }

    #[test]
    fn a_file_the_user_cannot_write_or_that_is_not_text_stays_read_only() {
        let mut file = RemoteFileView::new(path("/project/a.txt"));
        file.apply_document(
            PreviewKind::Text,
            Some(version(b"locked\n")),
            false,
            "locked\n",
        );
        assert!(file.read_only_text());
        let mut binary = RemoteFileView::new(path("/project/b.bin"));
        assert_eq!(
            binary.apply_document(PreviewKind::Binary, None, false, ""),
            Outcome::None
        );
        assert!(!binary.is_editing() && !binary.is_dirty());
        assert_eq!(binary.save_requested(), Outcome::None, "nothing to save");
    }

    #[test]
    fn a_renamed_file_keeps_its_edits_and_follows_its_new_path() {
        let mut file = opened("one\n");
        type_text(&mut file, "mine\n");
        file.retarget(&path("/project/a.txt"), &path("/project/dir/b.txt"));
        assert_eq!(file.path(), &path("/project/dir/b.txt"));
        assert!(file.is_dirty());
        file.retarget(&path("/project/dir"), &path("/project/moved"));
        assert_eq!(file.path(), &path("/project/moved/b.txt"));
    }
}
