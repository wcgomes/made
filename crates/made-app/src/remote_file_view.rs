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
//!
//! A Markdown or HTML file has a rendered face as well. Its local images are
//! read on the server, one at a time and only inside the root that owns the
//! document; its remote ones never reach the server.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

use made_explorer::{
    document::{Document, PreparedSave},
    markup::links::byte_target,
    media::{classify, MediaKind},
    root_switch::RootGeneration,
};
use made_remote::protocol::{
    ErrorCode, FileVersionWire, LinkBytes, MediaState, OwningRoot, PreviewKind, ProtocolError,
    RemotePath, SaveWire,
};

use crate::{
    editor_view::EditorView,
    explorer_view::{MarkupSession, PreviewDocument, PreviewLine, PreviewSpan},
    media_view::MediaView,
    remote_workspace::{
        save_outcome, ActionError, ConnectionState, LinkRequest, RemoteWorkspace, SaveRequest,
        REASON_CONNECTION_LOST,
    },
    rendered_images::{DocumentImages, ImageFailure, ImageRequest, ImageService},
    rendered_view::{DocMode, MarkupKind, RenderedView},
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

/// The local images the rendered face asks for, until the server answered.
struct ServerImages {
    requests: Receiver<ImageRequest>,
    waiting: VecDeque<ImageRequest>,
    /// The one that is being read, by the id of its request.
    reading: Option<(u64, ImageRequest)>,
    /// The server let one go unanswered: the others are not asked for until
    /// the user tries again.
    silent: bool,
}

/// One open remote file.
pub struct RemoteFileView {
    /// Names this view: another file, or this one opened again, has another.
    serial: u64,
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
    /// The rendered face of a Markdown or HTML file.
    markup: Option<MarkupSession>,
    /// The read of the read-only text that face shows.
    markup_revision: u64,
    images: Option<ServerImages>,
    /// Where to scroll once the document is rendered.
    anchor: Option<String>,
    /// The line to go to once the text is there.
    line: Option<usize>,
    /// The preview of the file went while it had unsaved edits: it stays open,
    /// whatever becomes of them, until the preview is back or the user closes
    /// it. An image of the conversation never has one.
    kept: bool,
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
    /// Replace the file with an image of the conversation.
    Image(made_chat::Image),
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
        Self::with_image_service(path, ImageService::shared())
    }

    /// Like [`Self::new`], with the service that loads the images of a
    /// rendered document.
    pub fn with_image_service(path: RemotePath, service: Arc<ImageService>) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let display = display_path(&path);
        let mut markup = None;
        let mut images = None;
        if let Some(kind) = MarkupKind::of_path(&display) {
            let (queue, requests) = mpsc::channel();
            let mut view = RenderedView::new(kind);
            view.set_images(DocumentImages::queued(service, queue));
            markup = Some(MarkupSession {
                view,
                mode: DocMode::Rendered,
                read_only_fed: false,
            });
            images = Some(ServerImages {
                requests,
                waiting: VecDeque::new(),
                reading: None,
                silent: false,
            });
        }
        Self {
            serial: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            markup,
            markup_revision: 0,
            images,
            anchor: None,
            line: None,
            kept: false,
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

    /// An image of the conversation, which has its bytes here and no file on
    /// the server. `None` when it cannot be shown.
    pub fn of_image(image: &made_chat::Image) -> Option<Self> {
        let made_chat::ImageSource::Data { bytes, .. } = &image.source else {
            return None;
        };
        let kind = crate::rendered_images::image_kind(bytes)?;
        let name = image.name.as_ref().map_or("Image", |name| name.as_str());
        // No file has this path, so that nothing the server says is about it.
        let mut view = Self::new(RemotePath::new("/").ok()?);
        view.display = name.into();
        let size = bytes.len() as u64;
        let bytes = bytes.to_vec();
        view.media = Some(MediaView::from_remote(
            name,
            kind,
            MediaState::Loaded,
            size,
            bytes,
        ));
        view.kept = true;
        Some(view)
    }

    pub fn path(&self) -> &RemotePath {
        &self.path
    }

    /// The name of an image of the conversation, `None` for a file.
    pub fn image_name(&self) -> Option<String> {
        let is_image = self.path.as_bytes() == b"/";
        is_image.then(|| self.display.to_string_lossy().into_owned())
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

    /// Header mode label (`"EDITOR"` or `"PREVIEW"`) matching the file view
    /// card's own mode logic.
    pub fn header_mode_label(&self) -> &'static str {
        use crate::file_view_label::{mode_label, FileViewState};
        let editing = self.editing.is_some();
        let state = if let Some(markup) = self.markup.as_ref() {
            match markup.mode {
                DocMode::Rendered => FileViewState::Rendered,
                DocMode::Source => FileViewState::Source { editing },
            }
        } else if let Some(media) = self.media.as_ref() {
            match media.svg().map(crate::media_view::SvgContent::mode) {
                Some(crate::media_view::SvgMode::Rendered) => FileViewState::Rendered,
                Some(crate::media_view::SvgMode::Source) => FileViewState::Source { editing },
                None => FileViewState::Media,
            }
        } else {
            FileViewState::Text { editing }
        };
        mode_label(state)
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

    /// Names this view, see the field.
    pub fn serial(&self) -> u64 {
        self.serial
    }

    /// The face of a Markdown or HTML file, `None` for any other.
    pub fn doc_mode(&self) -> Option<DocMode> {
        self.markup.as_ref().map(|markup| markup.mode)
    }

    /// Switches a Markdown or HTML file between its rendering and its source.
    pub fn set_doc_mode(&mut self, mode: DocMode) {
        if let Some(markup) = self.markup.as_mut() {
            markup.mode = mode;
        }
    }

    /// The rendered face of a Markdown or HTML file.
    pub fn rendered_view(&self) -> Option<&RenderedView> {
        self.markup.as_ref().map(|markup| &markup.view)
    }

    pub fn rendered_view_mut(&mut self) -> Option<&mut RenderedView> {
        self.markup.as_mut().map(|markup| &mut markup.view)
    }

    /// Makes the rendered face show the document: the text the editor holds,
    /// or the read-only text of read `revision`, and scrolls it where a link
    /// led once it does.
    pub fn sync_markup(&mut self, document: Option<&PreviewDocument>, revision: u64) {
        let Some(markup) = self.markup.as_mut() else {
            return;
        };
        if markup.mode == DocMode::Source {
            // What a link led to is not waited for behind the source.
            self.anchor = None;
        }
        if self.markup_revision != revision {
            self.markup_revision = revision;
            markup.read_only_fed = false;
        }
        markup.sync(
            self.editing.as_ref().map(|editing| &editing.editor),
            document,
            RootGeneration::INITIAL,
        );
        let scrolled = self
            .anchor
            .as_ref()
            .is_some_and(|anchor| markup.scroll_when_ready(anchor));
        if scrolled {
            self.anchor = None;
        }
    }

    /// Whether the tab has a preview of the file now.
    pub fn note_preview(&mut self, shown: bool) {
        self.kept = !shown && (self.kept || self.is_dirty());
    }

    /// Whether the file stays open without a preview of it.
    pub fn is_kept(&self) -> bool {
        self.kept
    }

    /// Scroll to `anchor` as soon as the document is rendered.
    pub fn scroll_to(&mut self, anchor: Option<String>) {
        self.anchor = anchor;
    }

    /// The line a read-only text file is to open at, once it is shown.
    pub fn take_read_only_line(&mut self) -> Option<usize> {
        if self.editing.is_some() {
            return None;
        }
        self.line.take()
    }

    /// Go to `line` of the source, counted from one, as soon as it is there.
    pub fn go_to_line(&mut self, line: usize) {
        self.set_doc_mode(DocMode::Source);
        match self.editing.as_mut() {
            Some(editing) => editing.editor.go_to_line(line),
            None => self.line = Some(line),
        }
    }

    /// The request for a relative link written as `raw`, `None` for a link
    /// that is no path.
    pub fn link_request(&self, raw: &str) -> Option<Result<LinkRequest, ProtocolError>> {
        let written = byte_target(raw)?;
        // An empty path, as of a link that is only a query, is the folder.
        let path = if written.path.is_empty() {
            b".".to_vec()
        } else {
            written.path
        };
        Some(LinkBytes::new(path).map(|target| LinkRequest {
            document: self.path.clone(),
            target,
            owner: self.owner.clone(),
            fragment: written.fragment,
        }))
    }

    /// Ask the server for the next local image of the rendered face, inside
    /// the root that owns the document. What can never be read is answered at
    /// once, and so is everything while the server is not there.
    pub fn pump_images(&mut self, workspace: &mut RemoteWorkspace) {
        let Some(images) = self.images.as_mut() else {
            return;
        };
        images.waiting.extend(images.requests.try_iter());
        images.waiting.retain(|request| !request.is_cancelled());
        if let Some((id, request)) = images.reading.take() {
            if workspace.is_pending(id) {
                images.reading = Some((id, request));
                return;
            }
            // A root change dropped it: it is asked for again.
            if !request.is_cancelled() {
                images.waiting.push_front(request);
            }
        }
        let connected = workspace.connection() == ConnectionState::Connected;
        if connected && !images.silent && workspace.features().is_none() {
            // The helper has not said yet what it can do.
            return;
        }
        while let Some(request) = images.waiting.pop_front() {
            if !connected || images.silent {
                request.answer(Err(ImageFailure::NotConnected));
                continue;
            }
            // A name that is too long is none on the server either.
            let Ok(target) = LinkBytes::new(request.written()) else {
                request.answer(Err(ImageFailure::Missing));
                continue;
            };
            let failure = match workspace.read_document_image(
                self.path.clone(),
                target,
                self.owner.clone(),
            ) {
                Ok(id) => {
                    images.reading = Some((id, request));
                    return;
                }
                // Too much is asked of the server already: later.
                Err(ActionError::Rejected(ProtocolError::Limit)) => {
                    images.waiting.push_front(request);
                    return;
                }
                Err(ActionError::NeedsUpdatedHelper) => ImageFailure::NeedsHelper,
                Err(ActionError::Rejected(ProtocolError::Path)) => ImageFailure::OutsideRoot,
                Err(_) => ImageFailure::NotConnected,
            };
            request.answer(Err(failure));
        }
    }

    /// The server read an image.
    pub fn image_result(&mut self, id: u64, state: MediaState, bytes: Vec<u8>) {
        let Some(images) = self.images.as_mut() else {
            return;
        };
        if let Some((_, request)) = images.reading.take_if(|(reading, _)| *reading == id) {
            request.answer(match state {
                MediaState::Loaded => Ok(bytes),
                MediaState::TooLarge => Err(ImageFailure::TooLarge),
                MediaState::Missing => Err(ImageFailure::Missing),
                MediaState::NotMedia | MediaState::Unreadable | MediaState::NotRegular => {
                    Err(ImageFailure::Unreadable)
                }
            });
        }
    }

    /// The image that was being read ended without an answer.
    pub fn image_failed(&mut self, code: ErrorCode) {
        let Some(images) = self.images.as_mut() else {
            return;
        };
        images.silent |= code == ErrorCode::Timeout;
        if let Some((_, request)) = images.reading.take() {
            request.answer(Err(match code {
                ErrorCode::Unauthorized => ImageFailure::OutsideRoot,
                ErrorCode::Timeout | ErrorCode::SessionLost => ImageFailure::NotConnected,
                _ => ImageFailure::Unreadable,
            }));
        }
    }

    /// Try the images that are not shown again.
    pub fn refresh_images(&mut self) {
        if let Some(images) = self.images.as_mut() {
            images.silent = false;
        }
        if let Some(markup) = self.markup.as_mut() {
            markup.view.refresh_images();
        }
    }

    /// The editor, the media view and the rendered face for one frame.
    pub(crate) fn all_parts(
        &mut self,
    ) -> (
        Option<&mut EditorView>,
        Option<&mut MediaView>,
        Option<&mut MarkupSession>,
    ) {
        self.sync_svg();
        (
            self.editing.as_mut().map(|editing| &mut editing.editor),
            self.media.as_mut(),
            self.markup.as_mut(),
        )
    }

    /// The editor and the media view for one frame. An SVG's media view follows
    /// the text the editor holds.
    pub fn parts(&mut self) -> (Option<&mut EditorView>, Option<&mut MediaView>) {
        let (editor, media, _) = self.all_parts();
        (editor, media)
    }

    fn sync_svg(&mut self) {
        if let (Some(media), Some(editing)) = (self.media.as_mut(), self.editing.as_ref()) {
            media.sync_svg_source(
                editing.editor.text(),
                !editing.editor.is_modified(),
                Some(editing.version.size),
            );
        }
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
                if !writable && !dirty {
                    self.editing = None;
                    self.unsaved.discarded();
                    return Outcome::None;
                }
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
                        if let Some(line) = self.line.take() {
                            editor.go_to_line(line);
                        }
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
            Intent::OpenImage(image) => Outcome::Image(image),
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
            // Relative images are those of the new folder.
            if let Some(markup) = self.markup.as_mut() {
                markup.view.read_images_again();
            }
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
            ..RemoteFeatures::default()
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

    /// CV-10: an image of the conversation takes the place of a file only when
    /// the user lets its edits go.
    #[test]
    fn an_image_of_the_conversation_asks_before_it_replaces_edits() {
        let mut file = opened("text");
        type_text(&mut file, "more");
        let image = made_chat::Image {
            source: made_chat::ImageSource::Missing,
            name: None,
        };
        let opens = Outcome::Image(image.clone());
        assert_eq!(
            file.request(Intent::OpenImage(image.clone())),
            Outcome::None
        );
        assert_eq!(file.prompt(), Some(&Intent::OpenImage(image.clone())));
        assert_eq!(file.choose(Choice::DontSave), opens);
        assert_eq!(file.request(Intent::OpenImage(image.clone())), opens);
        assert!(RemoteFileView::of_image(&image).is_none());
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

    /// A rendered document whose server is answered by hand.
    struct Rendered {
        file: RemoteFileView,
        workspace: RemoteWorkspace,
        ctx: eframe::egui::Context,
    }

    impl Rendered {
        fn new(text: &str) -> Self {
            let ctx = eframe::egui::Context::default();
            theme::install(&ctx);
            let mut file = RemoteFileView::new(path("/project/docs/guide.md"));
            file.apply_document(
                PreviewKind::Text,
                Some(version(text.as_bytes())),
                true,
                text,
            );
            let mut workspace = workspace();
            let all = workspace.features().unwrap();
            workspace.set_features(RemoteFeatures {
                document_image: true,
                link_resolve: true,
                ..all
            });
            Self {
                file,
                workspace,
                ctx,
            }
        }

        fn frame(&mut self) {
            self.file.sync_markup(None, 0);
            let view = self.file.rendered_view_mut().unwrap();
            let mut output = self.ctx.run_ui(eframe::egui::RawInput::default(), |ui| {
                view.ui(ui, &crate::rendered_view::RenderedParams::default());
            });
            output.textures_delta.clear();
        }

        fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
            let limit = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while !done(self) {
                assert!(std::time::Instant::now() < limit, "{what}");
                self.frame();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }

        /// The next read that is asked for.
        fn asked(&mut self) -> WireEnvelope {
            let mut asked = None;
            self.until("a read", |doc| {
                doc.file.pump_images(&mut doc.workspace);
                while let Some(request) = doc.workspace.next_command() {
                    if matches!(request.operation, Operation::DocumentImageRead { .. }) {
                        assert!(asked.is_none(), "one at a time");
                        asked = Some(request);
                    }
                }
                asked.is_some()
            });
            asked.unwrap()
        }

        /// Some ticks in which nothing is asked for.
        fn nothing_asked(&mut self) {
            for _ in 0..40 {
                self.frame();
                self.file.pump_images(&mut self.workspace);
                while let Some(request) = self.workspace.next_command() {
                    assert!(!matches!(
                        request.operation,
                        Operation::DocumentImageRead { .. }
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }

        fn answer(&mut self, request: &WireEnvelope, state: MediaState, bytes: &[u8]) {
            let Operation::DocumentImageRead {
                document, target, ..
            } = &request.operation
            else {
                panic!("a read")
            };
            let answered = self.workspace.accept(WireEnvelope::new(
                request.identity.clone(),
                request.request_id,
                Operation::DocumentImageResult {
                    document: document.clone(),
                    target: target.clone(),
                    state,
                    size: bytes.len() as u64,
                    offset: 0,
                    data: made_remote::protocol::Chunk::new(bytes.to_vec()).unwrap(),
                    done: true,
                },
            ));
            let Ok(Some(crate::remote_workspace::RemoteResult::DocumentImage {
                request_id,
                state,
                bytes,
            })) = answered
            else {
                panic!("the image")
            };
            self.file.image_result(request_id, state, bytes);
        }

        fn failures(&mut self, count: usize) -> Vec<ImageFailure> {
            self.until("the failures", |doc| {
                doc.file.pump_images(&mut doc.workspace);
                doc.images().failures().len() >= count
            });
            self.images().failures()
        }

        fn images(&self) -> &DocumentImages {
            self.file.rendered_view().unwrap().images().unwrap()
        }
    }

    /// The document and the image asked for, and the owning root.
    fn named(request: &WireEnvelope) -> (String, Option<&OwningRoot>) {
        let Operation::DocumentImageRead {
            document,
            target,
            owner,
            ..
        } = &request.operation
        else {
            panic!("a read")
        };
        let target = std::str::from_utf8(target.as_bytes()).unwrap();
        (
            format!("{} {target}", document.to_utf8().unwrap()),
            owner.as_ref(),
        )
    }

    fn png(side: u32) -> Vec<u8> {
        made_platform::ClipboardImage::new(side, side, vec![0; (side * side * 4) as usize])
            .unwrap()
            .to_png()
            .unwrap()
    }

    #[test]
    fn images_are_asked_for_one_at_a_time_and_each_answer_is_its_own() {
        let mut doc = Rendered::new(&format!(
            "![a](a.png)\n\n![b](/b.png)\n\n![c]({})\n",
            "x".repeat(made_remote::protocol::MAX_PATH_BYTES + 1)
        ));
        let first = doc.asked();
        let (name, owner) = named(&first);
        assert!(owner.is_none());
        doc.nothing_asked();
        // The answer to another request is not this image.
        doc.file
            .image_result(first.request_id + 1, MediaState::Loaded, b"not it".to_vec());
        assert!(doc.images().is_loading());
        doc.answer(&first, MediaState::Loaded, &png(7));
        let second = doc.asked();
        assert_ne!(named(&second).0, name);
        let mut names = [name, named(&second).0];
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "/project/docs/guide.md /b.png",
                "/project/docs/guide.md a.png"
            ]
        );
        doc.answer(&second, MediaState::TooLarge, b"");
        assert_eq!(
            doc.failures(2)
                .iter()
                .filter(|f| **f == ImageFailure::Missing)
                .count(),
            1,
            "a name that is too long is not asked for"
        );
        doc.nothing_asked();
        doc.until("the picture", |doc| {
            doc.images().retained_sizes() == [[7, 7]]
        });
    }

    #[test]
    fn a_kept_or_moved_document_asks_in_its_own_root_and_its_new_folder() {
        let mut doc = Rendered::new("![a](a.png)\n\n![b](/b.png)\n");
        let before = doc.asked();
        let owner = OwningRoot {
            generation: 1,
            path: path("/project"),
        };
        // The root changes while one is asked for: it is asked for again, in
        // the root that owns the document.
        doc.workspace.select_root(path("/next")).unwrap();
        while let Some(request) = doc.workspace.next_command() {
            if let Operation::RootSelect { path } = &request.operation {
                doc.workspace
                    .accept(WireEnvelope::new(
                        request.identity.clone(),
                        request.request_id,
                        Operation::RootResult {
                            requested: path.clone(),
                            path: path.clone(),
                            generation: 2,
                        },
                    ))
                    .unwrap();
            }
        }
        assert_eq!(doc.workspace.root(), &path("/next"));
        assert!(doc.file.retain(owner.clone()));
        let again = doc.asked();
        assert_ne!(again.request_id, before.request_id);
        assert_eq!(named(&again), (named(&before).0, Some(&owner)));
        doc.answer(&again, MediaState::Missing, b"");
        let other = doc.asked();
        assert_eq!(named(&other).1, Some(&owner));
        assert!(named(&other).0.starts_with("/project/"));
        doc.answer(&other, MediaState::Missing, b"");
        doc.failures(2);
        let link = doc.file.link_request("a.md").unwrap().unwrap();
        assert_eq!(link.owner.as_ref(), Some(&owner));
        assert_eq!(link.document, path("/project/docs/guide.md"));
        // Moved: the images are those of the new folder.
        let to = path("/project/guides/guide.md");
        doc.file.retarget(&path("/project/docs/guide.md"), &to);
        let mut names = Vec::new();
        for _ in 0..2 {
            let request = doc.asked();
            names.push(named(&request).0);
            doc.answer(&request, MediaState::Missing, b"");
        }
        names.sort();
        assert_eq!(
            names,
            [
                "/project/guides/guide.md /b.png",
                "/project/guides/guide.md a.png"
            ]
        );
        assert_eq!(doc.file.link_request("a.md").unwrap().unwrap().document, to);
    }

    #[test]
    fn images_wait_for_the_helper_s_word_and_give_up_on_a_server_that_is_silent_or_gone() {
        let mut doc = Rendered::new("![a](a.png)\n\n![b](b.png)\n\n![c](c.png)\n");
        let all = doc.workspace.features().unwrap();
        doc.workspace.disconnect();
        doc.workspace.reattach(2).unwrap();
        assert!(doc.workspace.features().is_none());
        doc.nothing_asked();
        assert!(doc.images().failures().is_empty(), "they wait");
        doc.workspace.set_features(all);
        // One is not answered: the others are not asked for either.
        doc.asked();
        doc.workspace
            .expire(std::time::Instant::now() + made_remote::protocol::RPC_BOUND)
            .unwrap();
        let lost = doc.workspace.take_lost();
        assert!(lost
            .iter()
            .any(|failure| { failure.kind == crate::remote_workspace::ActionKind::DocumentImage }));
        doc.file.image_failed(ErrorCode::Timeout);
        assert_eq!(doc.failures(3), vec![ImageFailure::NotConnected; 3]);
        doc.nothing_asked();
        // Until the user tries again.
        doc.file.refresh_images();
        let request = doc.asked();
        doc.answer(&request, MediaState::Missing, b"");
        let request = doc.asked();
        doc.file.image_failed(ErrorCode::Unauthorized);
        assert!(doc.workspace.is_pending(request.request_id));
        // Gone while one is asked for.
        doc.asked();
        doc.workspace.disconnect();
        doc.file.image_failed(ErrorCode::SessionLost);
        let mut failures = doc.failures(3);
        failures.sort_by_key(|failure| format!("{failure:?}"));
        assert_eq!(
            failures,
            [
                ImageFailure::Missing,
                ImageFailure::NotConnected,
                ImageFailure::OutsideRoot
            ]
        );
        // A helper that cannot read them says so, and is not asked.
        let mut doc = Rendered::new("![a](a.png)\n");
        doc.workspace.set_features(RemoteFeatures {
            document_image: false,
            ..all
        });
        assert_eq!(doc.failures(1), [ImageFailure::NeedsHelper]);
        doc.nothing_asked();
    }

    #[test]
    fn header_mode_label_tracks_rendered_and_source_modes() {
        let mut doc = Rendered::new("# Heading\n");
        assert_eq!(doc.file.header_mode_label(), "PREVIEW");
        doc.file.set_doc_mode(DocMode::Source);
        assert_eq!(doc.file.header_mode_label(), "EDITOR");
    }
}
