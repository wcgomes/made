//! Explorer tree and the full-left file view.
//!
//! The right-hand surface is a full-height lazy tree backed by [`TreeModel`].
//! The file view replaces the terminal across the left pane and is never
//! stacked below the tree. Directory reads, file reads and saves, and syntax
//! highlighting run on background workers; the egui thread only drains bounded
//! results and applies them through generation-checked model APIs.
//!
//! A text file the user can write opens as an editable document
//! ([`crate::editor_view`]); an image or font opens in the media view
//! ([`crate::media_view`]), read-only; an SVG opens rendered and its `Source`
//! mode is that same document editor, so its unsaved state, Save and every
//! unsaved-edit prompt are the document's in both modes. Everything else
//! opens read-only or as a safe message. The writes are the explicit save of
//! that document, through [`made_explorer::save`] under the guard of the root
//! that owned the file when it was opened, and the explicit create, rename,
//! move and delete of tree entries ([`crate::explorer_file_ops`]), under the
//! guard of the tree's current root. [`PREVIEW_ACTIONS`] is the complete action
//! set of the file view. File view shortcuts apply only while the file view is
//! the visible left surface; the
//! terminal keeps Ctrl+S as XOFF.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Label, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, TextFormat, TextWrapMode, Ui, UiBuilder,
};
use made_explorer::document::{Document, PreparedSave};
use made_explorer::highlight::Highlighter;
use made_explorer::markup::links::{outside_file, resolve_file, Resolution};
use made_explorer::media::{self, MediaKind, MediaLoader};
use made_explorer::paths::{PathError, PathGuard};
use made_explorer::preview::{Preview, PreviewKind, PreviewLoader};
use made_explorer::preview_refresh::{
    DocumentState, PreviewRefresher, PreviewSelection, RefreshOutcome, DEFAULT_PREVIEW_DEBOUNCE,
};
use made_explorer::root_switch::RootGeneration;
use made_explorer::save::{DiskState, FileSaver, FileVersion, SaveError, SavedFile};
use made_explorer::tree::{DirListing, DirRequest, EntryKind, TreeModel, TreeRow};
use made_explorer::watch::{FsWatcher, WatchEvent, WatchEventKind};

use crate::branch_switcher::{
    self, BranchIds, BranchRequest, BranchSwitcher, BranchWorktreeHint, SWITCH_BRANCH,
};
use crate::commit_history_view::{CommitFileOpen, CommitHistory, CommitHistoryIds};
use crate::diagnostics::{DiagnosticLog, LogLevel};
use crate::diff_view::{
    commit_mode_id, diff_card_ui, CommitFile, CommitFileMode, DiffAction, DiffBody, DiffCard,
    DiffIds, DiffTarget, DiffView,
};
use crate::editor_view::{shared_highlighter, EditorParams, EditorView, GUTTER_WIDTH, ROW_HEIGHT};
use crate::explorer_file_ops::{ExplorerFileOps, OpsEnv, OpsFrame, TreeEffect};
use crate::explorer_icons;
use crate::file_view_label::{mode_label, FileViewState};
use crate::git_discard_view::{self, DiscardIds, Discards, Place, RowView, Slot};
use crate::git_sync::SyncTabState;
use crate::git_sync_view::{self, SyncCardView, SyncIds, SyncRequest, SyncUi};
use crate::media_view::{MediaView, SvgMode};
use crate::offload::Offloaded;
use crate::rendered_images::{
    root_reader, DocumentImages, ImageFailure, ImageService, LocalReader,
};
use crate::rendered_view::pool::Pool;
use crate::rendered_view::{DocMode, LinkActivation, MarkupKind, RenderedParams, RenderedView};
use crate::sanitize::sanitize_display;
use crate::tab_mode::TabModes;
use crate::theme;
use crate::tooltip;
use crate::unsaved::{Choice, Effect, Intent, Notice, NoticeAction, SaveOutcome, UnsavedEdits};
use crate::wake::AppWake;
use crate::worktree::{
    BranchReply, ChangeKind, DiffRequest, DiffSide, FolderMark, GitDiffRead, GitStatusRow,
    GitStatusSnapshot, GROUP_CHANGES, GROUP_MERGE, GROUP_STAGED, GROUP_UNTRACKED,
};
use crate::worktree_section::{
    self, PeekAction, PeekInfo, WorktreePick, WorktreeSection, WorktreeSectionIds,
};

/// The detail that marks a root whose folder no longer exists, as when a
/// branch switch removed it. The explorer then says so instead of the generic
/// unavailable-root message.
pub(crate) const ROOT_GONE: &str = "the folder no longer exists";

/// Edge of the square icon slot that file and folder rows reserve, in points.
const ENTRY_ICON_SIZE: f32 = 16.0;

/// Status-dot hover strip width. Full row height, flush to the row's right edge.
const STATUS_DOT_HIT_WIDTH: f32 = 28.0;

const MAX_TREE_RESULTS_PER_FRAME: usize = 64;
const MAX_WATCH_EVENTS_PER_FRAME: usize = 512;
const MAX_RELOAD_DIRS_PER_EVENT: usize = 64;
/// How long a written file settles before its open diff is read again.
const DIFF_REREAD_DELAY: Duration = Duration::from_millis(150);
const MAX_PREVIEW_RESULTS_PER_FRAME: usize = 8;
const MAX_PENDING_TREE_LOADS: usize = 64;
const MAX_PENDING_TREE_RETRIES_PER_TICK: usize = 8;

/// Actions the file view exposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewAction {
    /// Write the document's text to its file.
    Save,
    /// Re-read the selected file.
    Refresh,
    /// Copy the selected file's path.
    CopyPath,
    /// Close the file view.
    Close,
}

impl PreviewAction {
    /// Every action the file view exposes.
    pub const ALL: [Self; 4] = [Self::Save, Self::Refresh, Self::CopyPath, Self::Close];

    /// Label used by the UI and by tests.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Save => "Save",
            Self::Refresh => "Refresh",
            Self::CopyPath => "Copy path",
            Self::Close => "Close",
        }
    }
}

/// The complete file view action set.
pub const PREVIEW_ACTIONS: [PreviewAction; 4] = PreviewAction::ALL;

/// The height of the one thin row under the header of a Markdown, HTML or SVG
/// file: the info text at the left and the `Rendered`/`Source` toggle at the
/// right end. It keeps the 24px target of the buttons in it.
pub const FILE_INFO_ROW_HEIGHT: f32 = 24.0;

/// Resolve a keyboard shortcut for the file view.
///
/// Cmd+S on macOS and Ctrl+S elsewhere (egui's `command` modifier) is Save,
/// but only while the file view is the visible left surface: while the
/// terminal is visible it is the terminal's key, and the terminal still sends
/// Ctrl+S to its program as XOFF. A shifted or alt chord is not Save.
pub fn preview_shortcut_action(
    key: egui::Key,
    modifiers: egui::Modifiers,
    file_view_visible: bool,
) -> Option<PreviewAction> {
    if !file_view_visible {
        return None;
    }
    if key == egui::Key::S && modifiers.command && !modifiers.shift && !modifiers.alt {
        return Some(PreviewAction::Save);
    }
    if key == egui::Key::F5 {
        return Some(PreviewAction::Refresh);
    }
    if modifiers.command && modifiers.shift && key == egui::Key::C {
        return Some(PreviewAction::CopyPath);
    }
    None
}

/// One styled span in the read-only preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewSpan {
    /// Text in the span.
    pub text: String,
    /// RGB foreground.
    pub color: [u8; 3],
    /// Bold.
    pub bold: bool,
    /// Italic.
    pub italic: bool,
    /// Underlined.
    pub underline: bool,
}

/// One preview source line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PreviewLine {
    /// Styled spans in source order.
    pub spans: Vec<PreviewSpan>,
}

impl PreviewLine {
    /// Reconstruct the plain text of the line.
    pub fn text(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }
}

/// Owned, display-ready result of one read-only preview load.
///
/// Binary, oversized, invalid-UTF-8, missing, and forbidden files contain only
/// a safe message and no content lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewDocument {
    /// Canonical path that was requested.
    pub path: PathBuf,
    /// Classification from the loader.
    pub kind: PreviewKind,
    /// File size when known.
    pub size: Option<u64>,
    /// Safe message for non-text results.
    pub message: Option<String>,
    /// Syntax name when highlighting was applied.
    pub syntax: Option<String>,
    /// `true` when the plain-text fallback was used.
    pub plain_text: bool,
    /// Display lines. Empty for non-text results.
    pub lines: Vec<PreviewLine>,
}

impl PreviewDocument {
    /// Convert a loader result into display data.
    ///
    /// The highlighter is consulted only for text within
    /// [`HIGHLIGHT_SIZE_LIMIT`]; everything else falls back to plain spans.
    pub fn from_preview(preview: Preview, highlighter: &Highlighter) -> Self {
        let path = preview.path().to_path_buf();
        let kind = preview.kind();
        let size = preview.size();
        match preview {
            Preview::Text {
                content,
                size: content_size,
                ..
            } => Self::from_text(path, &content, content_size, highlighter),
            other => {
                let message = other
                    .message()
                    .map(str::to_owned)
                    .unwrap_or_else(|| "Preview is unavailable.".to_owned());
                Self {
                    path,
                    kind,
                    size,
                    message: Some(message),
                    syntax: None,
                    plain_text: true,
                    lines: Vec::new(),
                }
            }
        }
    }

    /// Build a display document from a completed remote preview read.
    ///
    /// The path is used only for display and syntax selection; no host file is
    /// read. Text size comes from the received byte length because the remote
    /// preview reply carries content, not metadata.
    pub fn from_remote(
        path: &made_remote::protocol::RemotePath,
        kind: made_remote::protocol::PreviewKind,
        data: &[u8],
        highlighter: &Highlighter,
    ) -> Self {
        let display = path
            .to_utf8()
            .map(str::to_owned)
            .unwrap_or_else(|_| String::from_utf8_lossy(path.as_bytes()).into_owned());
        let path = PathBuf::from(display);
        if kind == made_remote::protocol::PreviewKind::Text {
            if let Ok(content) = std::str::from_utf8(data) {
                return Self::from_text(path, content, data.len() as u64, highlighter);
            }
        }
        let (kind, message) = match kind {
            made_remote::protocol::PreviewKind::Text
            | made_remote::protocol::PreviewKind::InvalidUtf8 => (
                PreviewKind::InvalidUtf8,
                "The file is not valid UTF-8; raw bytes are not shown.",
            ),
            made_remote::protocol::PreviewKind::Binary => (
                PreviewKind::Binary,
                "Binary file. Preview shows no raw bytes.",
            ),
            made_remote::protocol::PreviewKind::TooLarge => {
                (PreviewKind::TooLarge, "File is too large to preview.")
            }
            made_remote::protocol::PreviewKind::Missing => {
                (PreviewKind::Missing, "The file no longer exists.")
            }
            made_remote::protocol::PreviewKind::Unreadable => {
                (PreviewKind::Unreadable, "The file could not be read.")
            }
            made_remote::protocol::PreviewKind::NotRegular => {
                (PreviewKind::Unreadable, "The path is not a regular file.")
            }
        };
        Self {
            path,
            kind,
            size: None,
            message: Some(message.to_owned()),
            syntax: None,
            plain_text: true,
            lines: Vec::new(),
        }
    }

    pub(crate) fn from_text(
        path: PathBuf,
        content: &str,
        size: u64,
        highlighter: &Highlighter,
    ) -> Self {
        let highlighted = highlighter.highlight(&path, content);
        let lines = highlighted
            .lines
            .into_iter()
            .map(|line| PreviewLine {
                spans: line
                    .spans
                    .into_iter()
                    .map(|span| PreviewSpan {
                        text: span.text,
                        color: ensure_preview_contrast(
                            [
                                span.style.foreground.r,
                                span.style.foreground.g,
                                span.style.foreground.b,
                            ],
                            [theme::BG_CARD.r(), theme::BG_CARD.g(), theme::BG_CARD.b()],
                        ),
                        bold: span.style.bold,
                        italic: span.style.italic,
                        underline: span.style.underline,
                    })
                    .collect(),
            })
            .collect();
        Self {
            path,
            kind: PreviewKind::Text,
            size: Some(size),
            message: None,
            syntax: highlighted.syntax,
            plain_text: highlighted.plain_text,
            lines,
        }
    }

    /// Whether this document has renderable text lines.
    pub fn is_text(&self) -> bool {
        self.kind.is_text()
    }

    /// Number of display lines.
    pub fn line_count(&self) -> usize {
        self.lines.len()
    }
}

/// Blend a syntax color toward the primary text color until it reaches AA
/// contrast against the preview card. This runs once when a document is built
/// on the worker thread, never per frame.
pub(crate) fn ensure_preview_contrast(color: [u8; 3], background: [u8; 3]) -> [u8; 3] {
    const MIN_RATIO: f32 = 4.5;
    let target = [
        theme::TEXT_PRIMARY.r(),
        theme::TEXT_PRIMARY.g(),
        theme::TEXT_PRIMARY.b(),
    ];
    if contrast_ratio(color, background) >= MIN_RATIO {
        return color;
    }
    for step in 1..=20 {
        let amount = step as f32 / 20.0;
        let mixed = [
            blend_channel(color[0], target[0], amount),
            blend_channel(color[1], target[1], amount),
            blend_channel(color[2], target[2], amount),
        ];
        if contrast_ratio(mixed, background) >= MIN_RATIO {
            return mixed;
        }
    }
    target
}

fn blend_channel(from: u8, to: u8, amount: f32) -> u8 {
    (from as f32 + (to as f32 - from as f32) * amount)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f32 {
    let a = relative_luminance(a);
    let b = relative_luminance(b);
    let (lighter, darker) = if a > b { (a, b) } else { (b, a) };
    (lighter + 0.05) / (darker + 0.05)
}

fn relative_luminance(color: [u8; 3]) -> f32 {
    let linear = |channel: u8| {
        let value = channel as f32 / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color[0]) + 0.7152 * linear(color[1]) + 0.0722 * linear(color[2])
}

/// Search the visible rows for a path.
fn row_index(rows: &[TreeRow], path: &Path) -> Option<usize> {
    // Row paths are nearly always spelled like `path`, and comparing the
    // spelling is much cheaper than comparing the components of every row.
    rows.iter()
        .position(|row| row.path.as_os_str() == path.as_os_str())
        .or_else(|| rows.iter().position(|row| row.path == path))
}

struct TreeJob {
    request: DirRequest,
    guard: PathGuard,
}

struct TreeResult {
    request: DirRequest,
    listing: Result<DirListing, String>,
}

struct TreeWorker {
    jobs: SyncSender<TreeJob>,
    results: Receiver<TreeResult>,
}

impl TreeWorker {
    fn start(wake: AppWake) -> Self {
        let (jobs, job_rx) = mpsc::sync_channel::<TreeJob>(64);
        let (result_tx, results) = mpsc::sync_channel::<TreeResult>(256);
        thread::Builder::new()
            .name("made-tree-loader".to_owned())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    let listing = job
                        .request
                        .load(&job.guard)
                        .map_err(|error| error.to_string());
                    if result_tx
                        .send(TreeResult {
                            request: job.request,
                            listing,
                        })
                        .is_err()
                    {
                        break;
                    }
                    wake.wake();
                }
            })
            .ok();
        Self { jobs, results }
    }

    fn request(&self, request: DirRequest, guard: PathGuard) -> bool {
        self.jobs.try_send(TreeJob { request, guard }).is_ok()
    }

    fn try_recv(&self) -> Option<TreeResult> {
        self.results.try_recv().ok()
    }

    #[cfg(test)]
    fn blocked() -> Self {
        // A dropped job receiver makes every try_send fail without spawning a
        // consumer, so saturation can be exercised deterministically.
        let (jobs, job_rx) = mpsc::sync_channel::<TreeJob>(1);
        drop(job_rx);
        let (_result_tx, results) = mpsc::sync_channel::<TreeResult>(1);
        Self { jobs, results }
    }
}

#[derive(Default)]
struct PendingTreeLoads {
    jobs: Vec<(DirRequest, PathGuard)>,
}

impl PendingTreeLoads {
    /// Returns the request it had to drop to make room, if any.
    fn offer(&mut self, request: DirRequest, guard: PathGuard) -> Option<DirRequest> {
        if let Some(existing) = self
            .jobs
            .iter_mut()
            .find(|(queued, _)| queued.dir() == request.dir())
        {
            *existing = (request, guard);
            return None;
        }
        let dropped = if self.jobs.len() >= MAX_PENDING_TREE_LOADS {
            // Keep the newest work; the caller must unmark the dropped folder.
            Some(self.jobs.remove(0).0)
        } else {
            None
        };
        self.jobs.push((request, guard));
        dropped
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.jobs.len()
    }

    fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    fn take(&mut self) -> Vec<(DirRequest, PathGuard)> {
        std::mem::take(&mut self.jobs)
    }
}

struct WatcherJob {
    root: PathBuf,
    generation: RootGeneration,
}

struct WatcherResult {
    generation: RootGeneration,
    watcher: Result<FsWatcher, String>,
}

struct WatcherInstaller {
    jobs: SyncSender<WatcherJob>,
    results: Receiver<WatcherResult>,
}

impl WatcherInstaller {
    fn start(wake: AppWake) -> Self {
        let (jobs, job_rx) = mpsc::sync_channel::<WatcherJob>(4);
        let (result_tx, results) = mpsc::sync_channel::<WatcherResult>(8);
        thread::Builder::new()
            .name("made-watcher-installer".to_owned())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    let watcher = FsWatcher::new(&job.root, job.generation)
                        .map(|mut watcher| {
                            // Linked git worktrees and subdirectories of a git
                            // repository keep `.git` metadata outside `job.root`.
                            // Watch those external git dirs too so commits and
                            // ref updates still trigger git status refreshes.
                            let external_git = external_git_watch_targets(watcher.root());
                            if !external_git.is_empty() {
                                let _ = watcher.watch_paths(&external_git);
                            }
                            // The watcher's events reach the UI through its
                            // own queue; the window wakes for each.
                            watcher.set_wake(wake.callback());
                            watcher
                        })
                        .map_err(|error| error.to_string());
                    if result_tx
                        .send(WatcherResult {
                            generation: job.generation,
                            watcher,
                        })
                        .is_err()
                    {
                        break;
                    }
                    wake.wake();
                }
            })
            .ok();
        Self { jobs, results }
    }

    fn request(&self, root: PathBuf, generation: RootGeneration) -> bool {
        self.jobs.try_send(WatcherJob { root, generation }).is_ok()
    }

    fn try_recv(&self) -> Option<WatcherResult> {
        self.results.try_recv().ok()
    }

    #[cfg(test)]
    fn blocked() -> Self {
        let (jobs, job_rx) = mpsc::sync_channel::<WatcherJob>(1);
        drop(job_rx);
        let (_result_tx, results) = mpsc::sync_channel::<WatcherResult>(1);
        Self { jobs, results }
    }
}

/// Returns git metadata directories outside `watched_root` that should be
/// watched alongside it (for linked worktrees and repo subdirectories).
fn external_git_watch_targets(watched_root: &Path) -> Vec<(PathBuf, bool)> {
    let canonical_root =
        std::fs::canonicalize(watched_root).unwrap_or_else(|_| watched_root.to_path_buf());
    let Some(dirs) = made_remote::git::resolve_git_dirs(&canonical_root) else {
        return Vec::new();
    };
    let mut targets = Vec::new();
    let mut push_if_external = |path: PathBuf, recursive: bool| {
        if !path.starts_with(&canonical_root) && !targets.iter().any(|(p, _)| p == &path) {
            targets.push((path, recursive));
        }
    };
    push_if_external(dirs.git_dir.clone(), false);
    if dirs.common_dir != dirs.git_dir {
        push_if_external(dirs.common_dir.clone(), false);
    }
    if let Some(refs) = made_remote::git::refs_directory(&dirs.common_dir) {
        push_if_external(refs, true);
    }
    targets
}

/// What the file worker reads for one load.
struct TextLoad {
    /// The document, for text the user can write.
    document: Option<Document>,
    /// Size, modification time and content hash of the bytes read.
    version: FileVersion,
    /// Whether the user can write the file.
    writable: bool,
}

/// Display data and, for text, the editable document of one load.
struct LoadedFile {
    display: PreviewDocument,
    text: Option<TextLoad>,
}

impl LoadedFile {
    fn from_preview(preview: Preview, highlighter: &Highlighter) -> Self {
        let text = match &preview {
            Preview::Text {
                content,
                writable,
                version,
                ..
            } => Some(TextLoad {
                document: writable.then(|| Document::parse(content)),
                version: version.clone(),
                writable: *writable,
            }),
            _ => None,
        };
        Self {
            display: PreviewDocument::from_preview(preview, highlighter),
            text,
        }
    }
}

/// Work for a file view's worker thread. Results come back as [`FileEvent`]s.
enum FileJob {
    /// Read the file for a document in `state`: a clean document loads, a
    /// dirty one only learns whether the disk still matches its edits.
    Load {
        request: u64,
        token: PreviewSelection,
        loader: PreviewLoader,
        path: PathBuf,
        state: DocumentState,
    },
    Save {
        id: u64,
        saver: FileSaver,
        path: PathBuf,
        /// The document as it was when the save was asked for. Encoding it
        /// (the line alignment) is the worker's work, not the frame's.
        document: Box<Document>,
        expected: FileVersion,
        overwrite: bool,
    },
}

enum FileEvent {
    Loaded {
        request: u64,
        token: PreviewSelection,
        loaded: Box<LoadedFile>,
    },
    /// A dirty document's file is what the edits are based on.
    DiskUnchanged { token: PreviewSelection },
    /// A dirty document's file changed. `based_on` is the version the edits
    /// started from, so a result about an older base can be told apart.
    DiskChanged {
        token: PreviewSelection,
        based_on: FileVersion,
        version: Option<FileVersion>,
    },
    /// A dirty document's file is gone or unreadable.
    DiskGone {
        token: PreviewSelection,
        based_on: FileVersion,
    },
    Saved {
        id: u64,
        prepared: PreparedSave,
        result: Result<SavedFile, SaveError>,
    },
}

/// One background thread per open file: it reads and saves that file and
/// nothing else, and ends when the file view is dropped.
struct FileWorker {
    jobs: SyncSender<FileJob>,
    results: Receiver<FileEvent>,
}

impl FileWorker {
    fn start(wake: AppWake) -> Self {
        let (jobs, job_rx) = mpsc::sync_channel::<FileJob>(8);
        let (result_tx, results) = mpsc::channel::<FileEvent>();
        thread::Builder::new()
            .name("made-preview-loader".to_owned())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    let event = match job {
                        FileJob::Load {
                            request,
                            token,
                            loader,
                            path,
                            state,
                        } => {
                            let Ok(outcome) =
                                loader.refresh_document(&path, token.generation(), &state)
                            else {
                                continue;
                            };
                            let loaded = |preview| {
                                Box::new(LoadedFile::from_preview(preview, shared_highlighter()))
                            };
                            match (outcome, state) {
                                (RefreshOutcome::Reloaded(preview), _)
                                | (RefreshOutcome::Unavailable(preview), DocumentState::Clean) => {
                                    FileEvent::Loaded {
                                        request,
                                        token,
                                        loaded: loaded(preview),
                                    }
                                }
                                (RefreshOutcome::Unchanged, _) => {
                                    FileEvent::DiskUnchanged { token }
                                }
                                (
                                    RefreshOutcome::DiskChanged { version },
                                    DocumentState::Dirty { based_on },
                                ) => FileEvent::DiskChanged {
                                    token,
                                    based_on,
                                    version,
                                },
                                (
                                    RefreshOutcome::Unavailable(_),
                                    DocumentState::Dirty { based_on },
                                ) => FileEvent::DiskGone { token, based_on },
                                // A clean document is never told its edits
                                // are safe, and a dirty one is never handed
                                // content: the loader pairs them that way.
                                _ => continue,
                            }
                        }
                        FileJob::Save {
                            id,
                            saver,
                            path,
                            document,
                            expected,
                            overwrite,
                        } => {
                            let prepared = document.prepare_save();
                            let result = saver.save(&path, &prepared.bytes, &expected, overwrite);
                            FileEvent::Saved {
                                id,
                                prepared,
                                result,
                            }
                        }
                    };
                    if result_tx.send(event).is_err() {
                        break;
                    }
                    wake.wake();
                }
            })
            .ok();
        Self { jobs, results }
    }

    fn request(&self, job: FileJob) -> bool {
        self.jobs.try_send(job).is_ok()
    }

    fn try_recv(&self) -> Option<FileEvent> {
        self.results.try_recv().ok()
    }
}

#[derive(Default)]
struct PreviewState {
    path: Option<PathBuf>,
    document: Option<PreviewDocument>,
    loading: bool,
    error: Option<String>,
    /// An image that is no file; `path` is its name.
    image: Option<MediaView>,
    pending_request: Option<u64>,
    last_applied: u64,
    next_request: u64,
}

impl PreviewState {
    fn begin_request(&mut self, path: &Path, request: u64) {
        if self.path.as_deref() != Some(path) {
            // A new selection must never display the previous file's content.
            self.document = None;
        }
        self.path = Some(path.to_path_buf());
        self.image = None;
        self.loading = true;
        self.error = None;
        self.pending_request = Some(request);
    }

    /// An image or a font: the media view owns what is shown, so there is no
    /// text document to wait for.
    fn begin_media(&mut self, path: &Path) {
        self.image = None;
        self.path = Some(path.to_path_buf());
        self.document = None;
        self.loading = false;
        self.error = None;
        self.pending_request = None;
    }

    fn begin_error(&mut self, path: PathBuf, error: impl Into<String>) {
        self.image = None;
        if self.path.as_deref() != Some(path.as_path()) {
            self.document = None;
        }
        self.path = Some(path);
        self.loading = false;
        self.error = Some(error.into());
        self.pending_request = None;
    }
}

/// The editable text of the open file and what it was based on.
struct Editing {
    editor: EditorView,
    /// Size, modification time and content hash of the file as last read or
    /// written, checked against the disk at every save.
    version: FileVersion,
}

/// Everything about the open file except what it looks like.
struct FileSession {
    /// Guard of the root that owned the file when it was opened. Saves go
    /// through it, whatever root the explorer shows later.
    owner: PathGuard,
    generation: RootGeneration,
    /// Selection token, parent-folder watcher and loader for this file.
    refresher: Offloaded<PreviewRefresher>,
    worker: FileWorker,
    editing: Option<Editing>,
    /// A text file the user cannot write.
    read_only_text: bool,
    /// What may discard the edits, and what the user must be asked.
    unsaved: UnsavedEdits,
    /// Id of the save being written, if any.
    save: Option<u64>,
    next_save: u64,
    /// A disk check for unsaved edits is owed: the last one found the worker's
    /// queue full, and is asked for again on the next frame.
    disk_check_wanted: bool,
    /// The file was open when the explorer changed root on its own, and stays
    /// open on its original path until the user closes or replaces it.
    retained: bool,
    /// The media view of an image, font or SVG. An SVG's source is the
    /// document in `editing`; the view follows it.
    media: Option<MediaView>,
    /// What the extension says the file is, when it is media.
    media_kind: Option<MediaKind>,
    /// A new SVG opens in its `Source` mode once its media view is ready.
    open_in_source: bool,
    /// The rendered face of a Markdown or HTML file, with the face shown.
    markup: Option<MarkupSession>,
}

/// Why a link of a document kept open after a root change is not followed.
pub(crate) const LINK_OUTSIDE_FOLDER: &str =
    "This link points outside the current folder and was not opened.";

/// A relative link of a document being resolved on a worker.
struct LinkLookup {
    /// The file view the link is in.
    serial: u64,
    fragment: Option<String>,
    result: Receiver<(Resolution, Option<PathBuf>)>,
}

/// The rendered face of the open Markdown or HTML file, local or of a server.
pub(crate) struct MarkupSession {
    pub(crate) view: RenderedView,
    pub(crate) mode: DocMode,
    /// The read-only text was handed to the view; a reload clears it.
    pub(crate) read_only_fed: bool,
}

impl MarkupSession {
    /// Makes the rendered view show the document: the editor's text, unsaved
    /// edits included, or the read-only text once per load.
    pub(crate) fn sync(
        &mut self,
        editor: Option<&EditorView>,
        document: Option<&PreviewDocument>,
        generation: RootGeneration,
    ) {
        if let Some(editor) = editor {
            self.view.set_source(editor.text(), generation);
        } else if let Some(document) = document.filter(|document| document.is_text()) {
            if !self.read_only_fed {
                let text = document
                    .lines
                    .iter()
                    .map(|line| {
                        line.spans
                            .iter()
                            .map(|span| span.text.as_str())
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                self.view.set_source(&text, generation);
                self.read_only_fed = true;
            }
        }
    }

    /// Scrolls to `anchor` once the rendered document shows its newest text.
    /// Whether it did.
    pub(crate) fn scroll_when_ready(&mut self, anchor: &str) -> bool {
        let ready = self.mode == DocMode::Rendered
            && self
                .view
                .document()
                .is_some_and(|document| document.is_current(self.view.current_key()));
        if ready {
            self.view.scroll_to_anchor(anchor);
        }
        ready
    }
}

impl FileSession {
    fn new(
        owner: PathGuard,
        generation: RootGeneration,
        mut refresher: PreviewRefresher,
        path: PathBuf,
        wake: &AppWake,
    ) -> Self {
        refresher.set_wake(wake.callback());
        Self {
            owner,
            generation,
            refresher: Offloaded::new(refresher),
            worker: FileWorker::start(wake.clone()),
            editing: None,
            read_only_text: false,
            unsaved: UnsavedEdits::new(path),
            save: None,
            next_save: 0,
            disk_check_wanted: false,
            retained: false,
            media: None,
            media_kind: None,
            open_in_source: false,
            markup: None,
        }
    }

    /// Makes the rendered view show the document.
    fn sync_markup(&mut self, document: Option<&PreviewDocument>) {
        if let Some(markup) = self.markup.as_mut() {
            let editor = self.editing.as_ref().map(|editing| &editing.editor);
            markup.sync(editor, document, self.generation);
        }
    }

    /// Whether the text of the file is loaded as a document: everything but an
    /// image or a font.
    fn loads_text(&self) -> bool {
        matches!(self.media_kind, None | Some(MediaKind::Svg))
    }

    /// Makes the media view of an SVG show the document the editor holds.
    fn sync_svg(&mut self) {
        let (Some(media), Some(editing)) = (self.media.as_mut(), self.editing.as_ref()) else {
            return;
        };
        media.sync_svg_source(
            editing.editor.text(),
            !editing.editor.is_modified(),
            Some(editing.version.size()),
        );
    }

    fn is_dirty(&self) -> bool {
        self.editing
            .as_ref()
            .is_some_and(|editing| editing.editor.is_modified())
    }

    /// The state machine, told what the editor holds right now.
    fn unsaved(&mut self) -> &mut UnsavedEdits {
        let dirty = self.is_dirty();
        self.unsaved.edited(dirty);
        &mut self.unsaved
    }

    fn document_state(&self) -> DocumentState {
        match self.editing.as_ref() {
            Some(editing) if editing.editor.is_modified() => DocumentState::Dirty {
                based_on: editing.version.clone(),
            },
            _ => DocumentState::Clean,
        }
    }
}

/// An open file view taken out of an [`ExplorerPane`] so it can outlive the
/// root change that replaces the pane.
///
/// It keeps the document with its edits, the guard of the root that owned the
/// file, and its watcher and worker: it saves to and refreshes from the
/// original path whatever root the explorer shows next.
pub struct RetainedFileView {
    preview: PreviewState,
    file: FileSession,
    /// The editor had the keyboard focus when the view was taken out.
    editor_focused: bool,
}

impl std::fmt::Debug for RetainedFileView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RetainedFileView")
            .field("path", &self.preview.path)
            .field("dirty", &self.file.is_dirty())
            .finish_non_exhaustive()
    }
}

/// Reads the images of `document`: those inside the root of `guard`, and those
/// of folders allowed read-only that the user did not decline.
fn image_reader(guard: PathGuard, document: PathBuf, answers: Arc<Mutex<TabModes>>) -> LocalReader {
    let read = root_reader(guard.clone(), document.clone());
    Arc::new(move |target| {
        if let Resolution::File(path) = resolve_file(&guard, &document, target) {
            let known = answers.lock().unwrap_or_else(PoisonError::into_inner);
            let answers = known.clone();
            drop(known);
            if !guard.contains(&path) && crate::outside::declined_local(&answers, &path) {
                return Err(ImageFailure::OutsideRoot);
            }
        }
        read(target)
    })
}

/// Whether deleting `path` (the file or a folder above it) would throw away the
/// unsaved edits of `file`.
fn session_loses_edits(file: Option<&FileSession>, path: &Path) -> bool {
    file.is_some_and(|file| file.is_dirty() && file.unsaved.path().starts_with(path))
}

/// The text on the system clipboard, or nothing when it cannot be read.
pub(crate) fn system_clipboard_text() -> Option<String> {
    use made_platform::Platform;
    made_platform::host_platform()
        .clipboard()
        .ok()?
        .get_text()
        .ok()
}

/// What the unsaved-changes dialog shows: which file, and which action is
/// waiting for the user's choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptView {
    /// Display name of the file with unsaved edits.
    pub file_name: String,
    /// The action that would discard them.
    pub intent: Intent,
}

/// Result requested from the full-left preview surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreviewUiAction {
    /// Stay on the preview.
    #[default]
    None,
    /// Close the preview and return to the terminal.
    Close,
}

/// Display state for the shared full-left preview card.
pub(crate) struct PreviewCardState<'a> {
    pub(crate) path_name: Option<&'a str>,
    pub(crate) path_full: Option<&'a str>,
    pub(crate) document: Option<&'a PreviewDocument>,
    pub(crate) loading: bool,
    pub(crate) error: Option<&'a str>,
    pub(crate) focus_pending: bool,
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct PreviewCardResult {
    pub(crate) surface: PreviewUiAction,
    pub(crate) refresh: bool,
    pub(crate) copy_path: bool,
    pub(crate) save: bool,
    pub(crate) notice_action: Option<NoticeAction>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PreviewCardIds {
    pub(crate) focus: egui::Id,
    pub(crate) close: egui::Id,
    pub(crate) refresh: egui::Id,
}

/// Which explorer body the shared card is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExplorerViewKind {
    Files,
    Git,
}

/// One interaction chosen from the shared explorer card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExplorerRowAction {
    /// Pointer activation: select and then activate the row.
    Click(usize),
    /// Keyboard movement: select without opening or toggling.
    Select(usize),
    /// Pointer selection of several rows: select without opening, toggling or
    /// scrolling.
    Mark(usize),
    /// Keyboard expand/collapse: select and toggle a directory.
    Toggle(usize),
    /// Enter/Space: activate the already selected row.
    Activate(usize),
}

/// The head line of the git view painted as the control that opens the branch
/// list.
#[derive(Debug, Clone, Copy)]
struct HeadControl {
    /// Where the control is, which the list hangs from.
    rect: egui::Rect,
    activated: bool,
}

#[derive(Debug, Default)]
struct ExplorerCardResult {
    switch: Option<ExplorerViewKind>,
    row: Option<ExplorerRowAction>,
    git_row: Option<(usize, usize)>,
    /// A file of a commit was activated.
    commit_file: Option<CommitFileOpen>,
    retry: bool,
    head: Option<HeadControl>,
    branch_notice_dismissed: bool,
    discard_notice_dismissed: bool,
    worktree_notice_dismissed: bool,
    /// A non-missing, non-active row in `WORKTREES` was activated.
    worktree_pick: Option<WorktreePick>,
    /// The `Session` return button in the peek strip was activated.
    return_to_session: bool,
    /// `Set as terminal folder` in the peek strip was activated.
    set_terminal_folder: bool,
    /// What the user asked of the sync coordinator.
    sync: Vec<SyncRequest>,
    /// The fetch control's menu was asked for.
    sync_menu: Option<git_sync_view::MenuOpen>,
}

/// A tooltip source for a tree row. Local rows keep their path borrowed; remote
/// rows carry an already-rendered POSIX path.
enum RowTooltip<'a> {
    Path(&'a Path),
    Text(&'a str),
}

impl RowTooltip<'_> {
    fn text(&self) -> String {
        match self {
            Self::Path(path) => path.display().to_string(),
            Self::Text(text) => (*text).to_owned(),
        }
    }
}

/// A change mark shown at the right edge of a tree row.
enum RowMark<'a> {
    Local(&'a FolderMark),
    Remote(&'a [ChangeKind]),
}

impl RowMark<'_> {
    fn color(&self) -> Color32 {
        match self {
            Self::Local(mark) => folder_mark_color(mark),
            Self::Remote(kinds) => change_kinds_color(kinds),
        }
    }

    fn tooltip(&self) -> String {
        match self {
            Self::Local(mark) => mark.tooltip(),
            Self::Remote(kinds) => kinds
                .iter()
                .map(|kind| kind.label())
                .collect::<Vec<_>>()
                .join(", "),
        }
    }
}

/// One visible tree row, independent of whether it came from the host
/// filesystem or a remote projection.
struct ExplorerRowView<'a> {
    name: Cow<'a, str>,
    depth: usize,
    kind: EntryKind,
    expanded: bool,
    selected: bool,
    error: Option<&'a str>,
    tooltip: RowTooltip<'a>,
    mark: Option<RowMark<'a>>,
    icon: Option<explorer_icons::IconId>,
}

/// Lazily supplies visible rows so the shared renderer can stay virtualized.
trait ExplorerRowSource {
    fn row_count(&self) -> usize;
    fn row(&self, index: usize) -> ExplorerRowView<'_>;
    fn selected_index(&self) -> Option<usize> {
        (0..self.row_count()).find(|&index| self.row(index).selected)
    }
}

struct GitRowView {
    name: String,
    kind: ChangeKind,
    selected: bool,
    icon: Option<explorer_icons::IconId>,
    tooltip: String,
    original: Option<String>,
    /// The row's place in the discard rows, when Undo is offered at all.
    undo: Option<usize>,
}

/// What painting the git view needs of Undo: its state, the rows it sees and
/// the ids of its controls.
struct DiscardFrame<'a> {
    state: &'a mut Discards,
    rows: &'a [RowView],
    ids: DiscardIds,
    /// Another write of the tab runs.
    gate_busy: bool,
}

/// What the git view paints that keeps a state of its own.
struct GitFrame<'a, 'b> {
    discard: Option<&'a mut DiscardFrame<'b>>,
    history: Option<&'a mut CommitHistory>,
}

struct GitGroupView {
    title: &'static str,
    rows: Vec<GitRowView>,
}

struct GitBodyView {
    has_status: bool,
    failed: bool,
    stale: bool,
    groups: Vec<GitGroupView>,
}

enum ExplorerTreeBody<'a> {
    Rows(&'a dyn ExplorerRowSource),
    Loading,
    Empty,
    Error(String),
}

/// Everything the shared explorer card needs to paint one frame.
struct ExplorerCardView<'a> {
    git_open: bool,
    show_icon: bool,
    root_name: Option<(String, String)>,
    git_header: Option<&'a GitHeader>,
    source_control_tooltip: SourceControlTooltip,
    source_control_rings: theme::SourceControlRings,
    /// The sync carets of the source-control icon.
    sync_carets: theme::SyncCarets,
    /// The strip under the header of the git view and its notice.
    sync: Option<SyncCardView>,
    root_unavailable: Option<String>,
    tree: ExplorerTreeBody<'a>,
    git: Option<GitBodyView>,
    scroll_to_selection: bool,
    /// Only offer Retry when the caller can actually re-request the root.
    retry_available: bool,
    /// The head line opens the branch list, with these ids. Only a local
    /// workspace offers it.
    branch_ids: Option<BranchIds>,
    /// A refusal of a branch write that arrived while the list was closed.
    branch_notice: Option<String>,
    /// What a discard did, when its row is not shown to carry it.
    discard_notice: Option<String>,
    /// Active peek strip context when viewing a non-session worktree.
    peek: Option<&'a PeekInfo>,
    /// Dismissible `WARNING_TINT` notice shown after a peeked worktree is removed.
    worktree_notice: Option<&'a str>,
    /// Workspace's owning session root (for the mark of its row in `WORKTREES`).
    session_root: Option<&'a Path>,
    /// Currently viewed root (for the active row highlight in `WORKTREES`).
    viewed_root: Option<&'a Path>,
}

/// Branch and worktree facts the explorer header needs. Made never invents a branch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitHeader {
    /// Icon is shown only when metadata is known and the root is a worktree.
    pub show_icon: bool,
    /// Attached branch, when metadata reported one.
    pub branch: Option<String>,
    /// Whether HEAD is detached.
    pub detached: bool,
    /// `rev-parse --short=8 HEAD` when detached. May be longer than 8 characters.
    pub commit_abbrev: Option<String>,
    /// Commit subject when detached. Empty means the subject was empty.
    pub commit_subject: Option<String>,
    /// Whether this directory is a linked worktree.
    pub is_linked_worktree: bool,
    /// Worktree directory name. Shown only when it differs from the visible head.
    pub directory_name: Option<String>,
}

/// Status snapshot pushed in from the workbench worker. The explorer never runs git.
#[derive(Debug, Clone, Default)]
pub struct ExplorerGitChrome {
    /// Header facts for the icon and branch line.
    pub header: GitHeader,
    /// Latest successful status, if any.
    pub status: Option<GitStatusSnapshot>,
    /// The last read failed and there is no snapshot to keep.
    pub failed: bool,
    /// A status read is in flight and no snapshot is ready yet.
    pub loading: bool,
    /// Counts the status reads that finished, so an open diff is read again
    /// after each one: staging outside Made writes only the index and may leave
    /// the listed rows as they were.
    pub serial: u64,
}

/// Explorer + preview surface for one active root.
pub struct ExplorerPane {
    /// Wakes the window from this pane's workers.
    wake: AppWake,
    root: Option<PathBuf>,
    generation: RootGeneration,
    tree: Option<TreeModel>,
    watcher: Option<Offloaded<FsWatcher>>,
    watcher_installer: WatcherInstaller,
    watcher_loading: bool,
    watcher_error: Option<String>,
    root_error: Option<String>,
    root_unavailable: Option<String>,
    tree_worker: TreeWorker,
    pending_tree_loads: PendingTreeLoads,
    rows: Vec<TreeRow>,
    /// Icon for each row in `rows`, resolved once when the rows are rebuilt.
    row_icons: Vec<Option<explorer_icons::IconId>>,
    rows_dirty: bool,
    row_rebuilds: u64,
    pending_expand: Vec<PathBuf>,
    /// Directories whose reload was requested while a load of them was
    /// already in flight. That load may predate the change, so it is read
    /// again once it lands instead of the request being dropped.
    reload_after: BTreeSet<PathBuf>,
    /// Directories waiting for a background reload, oldest first, each once.
    /// A watcher burst can name more than one tick may start; the rest waits
    /// here instead of being dropped.
    reload_queue: VecDeque<PathBuf>,
    /// What the file view shows: path, loaded display data, loading and error.
    preview: PreviewState,
    /// The open file: its owner root, watcher, worker and editor.
    file: Option<FileSession>,
    /// Reads the system clipboard for a paste into the editor.
    paste_source: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    /// The user chose to close the file view and nothing stands in the way.
    close_ready: bool,
    /// The user chose to close the workspace tab and nothing stands in the way.
    close_tab_ready: bool,
    preview_opened: bool,
    /// Whether the open file or diff is currently hidden behind the terminal
    /// member in the tab slot.
    preview_hidden: bool,
    preview_focus_pending: bool,
    /// The editor had the keyboard focus at the end of the last frame.
    editor_focused: bool,
    /// Give the editor the keyboard focus on the next frame.
    editor_focus_pending: bool,
    ui_scope: egui::Id,
    switched_at: Option<(Instant, RootGeneration)>,
    switch_latency: Option<Duration>,
    root_ready: bool,
    scroll_to_selection: bool,
    native_backdrop_applied: bool,
    source_control_open: bool,
    source_control_opened: bool,
    /// The git view returns once this root is known to be a git worktree.
    source_control_pending: bool,
    fs_activity: bool,
    git_header: GitHeader,
    git_status: Option<GitStatusSnapshot>,
    git_status_failed: bool,
    git_status_loading: bool,
    git_selected: Option<PathBuf>,
    /// Create, rename, delete and move: menu, inline field, dialog, drag, notice.
    file_ops: ExplorerFileOps,
    /// A file just created, which opens as text.
    created_open: Option<PathBuf>,
    /// A conflicted file opened from `Merge Changes`, which opens as source.
    conflicted_open: Option<PathBuf>,
    /// A web link the user activated, waiting for the pane's confirmation card.
    web_link: Option<String>,
    /// A card over the file view owns the keyboard.
    modal_card: bool,
    /// Why a link was not opened, waiting to be shown.
    link_notice: Option<String>,
    /// A heading to scroll to once the file a link opened is shown.
    pending_anchor: Option<(PathBuf, String)>,
    outside_link: Option<(PathBuf, Option<String>)>,
    /// What the user answered about folders outside the root. Those who read
    /// the images of a document look here every time.
    outside_answers: Arc<Mutex<TabModes>>,
    /// The line to show of the file that is being opened.
    pending_line: Option<(PathBuf, usize)>,
    /// A relative link being resolved on a worker.
    link_lookup: Option<LinkLookup>,
    /// Resolves one link at a time; of those that wait, only the newest.
    link_pool: Arc<Pool>,
    /// A folder was revealed and the explorer should show it.
    reveal_requested: bool,
    /// Changes whenever something else shows in the file view.
    view_serial: u64,
    /// The diff of a changed file, shown in place of a file view.
    diff: Option<DiffView>,
    /// A diff read the workbench has not taken yet.
    pending_diff: Option<DiffRequest>,
    /// What the status said of the open diff's file when last looked: how it
    /// changed and the path it came from. A different answer re-reads the diff.
    diff_entry: Option<(ChangeKind, Option<PathBuf>)>,
    /// The serial of the status read last seen.
    status_serial: u64,
    /// A diff read was handed to the workbench and has not answered.
    diff_in_flight: bool,
    /// The diff should be read again as soon as the read in flight answers.
    diff_reread: bool,
    /// When the file of the open diff was last seen to change on disk, until
    /// the diff is read again.
    diff_dirty_at: Option<Instant>,
    /// The commit list below the changes.
    history: CommitHistory,
    /// The branch list popup of the head line.
    branches: BranchSwitcher,
    /// Undo in the git view: the inline question, the dialog and the result.
    discards: Discards,
    /// What the git view lists, as the discard actions see it, in the order
    /// of the status groups.
    discard_rows: Vec<RowView>,
    /// The submodules of the working tree.
    submodules: std::collections::BTreeSet<PathBuf>,
    /// Undo is offered: the explorer root's place in its working tree is known.
    discard_ready: bool,
    /// Another write of the tab runs, so no Undo starts and no branch action
    /// acts.
    write_busy: bool,
    /// What the sync coordinator says of this tab, and what the user asked of it.
    sync: SyncUi,
    /// Collapsible `WORKTREES` section anchored at the bottom of `EXPLORER`.
    worktree_section: WorktreeSection,
    /// Workspace's owning session root (falls back to `self.root` when unset).
    session_root: Option<PathBuf>,
    /// Context for the `24px` peek strip when viewing a non-session worktree.
    peek_info: Option<PeekInfo>,
    /// Dismissible `WARNING_TINT` notice shown after a peeked worktree is removed.
    worktree_notice: Option<String>,
    /// Worktree row activated by the user, waiting to be taken by the workbench.
    pending_worktree_pick: Option<WorktreePick>,
    /// `Session` return control activated in the peek strip, waiting to be taken.
    pending_return_to_session: bool,
}

impl std::fmt::Debug for ExplorerPane {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ExplorerPane")
            .field("root", &self.root)
            .field("generation", &self.generation)
            .field("root_error", &self.root_error)
            .field("watcher_error", &self.watcher_error)
            .field("preview_path", &self.preview.path)
            .finish_non_exhaustive()
    }
}

impl ExplorerPane {
    /// Install a root and begin loading its first listing in the background.
    pub fn new(root: impl AsRef<Path>, generation: RootGeneration) -> Self {
        Self::with_wake(root, generation, AppWake::new())
    }

    /// [`Self::new`] whose workers wake the window through `wake` when they
    /// deliver.
    pub fn with_wake(root: impl AsRef<Path>, generation: RootGeneration, wake: AppWake) -> Self {
        let mut pane = Self {
            wake: wake.clone(),
            root: None,
            generation,
            tree: None,
            watcher: None,
            watcher_installer: WatcherInstaller::start(wake.clone()),
            watcher_loading: false,
            watcher_error: None,
            root_error: None,
            root_unavailable: None,
            tree_worker: TreeWorker::start(wake.clone()),
            pending_tree_loads: PendingTreeLoads::default(),
            rows: Vec::new(),
            row_icons: Vec::new(),
            rows_dirty: true,
            row_rebuilds: 0,
            pending_expand: Vec::new(),
            reload_after: BTreeSet::new(),
            reload_queue: VecDeque::new(),
            preview: PreviewState::default(),
            file: None,
            paste_source: Arc::new(system_clipboard_text),
            close_ready: false,
            close_tab_ready: false,
            preview_opened: false,
            preview_hidden: false,
            preview_focus_pending: false,
            editor_focused: false,
            editor_focus_pending: false,
            ui_scope: egui::Id::unique("made-explorer"),
            switched_at: None,
            switch_latency: None,
            root_ready: false,
            scroll_to_selection: false,
            native_backdrop_applied: false,
            source_control_open: false,
            source_control_opened: false,
            source_control_pending: false,
            fs_activity: false,
            git_header: GitHeader::default(),
            git_status: None,
            git_status_failed: false,
            git_status_loading: false,
            git_selected: None,
            file_ops: ExplorerFileOps::for_host(wake.clone()),
            created_open: None,
            conflicted_open: None,
            web_link: None,
            modal_card: false,
            link_notice: None,
            pending_anchor: None,
            outside_link: None,
            outside_answers: Arc::default(),
            pending_line: None,
            link_lookup: None,
            link_pool: Arc::new(Pool::new("made-link-lookup", 1)),
            reveal_requested: false,
            view_serial: 0,
            diff: None,
            pending_diff: None,
            diff_entry: None,
            status_serial: 0,
            diff_in_flight: false,
            diff_reread: false,
            diff_dirty_at: None,
            history: CommitHistory::default(),
            branches: BranchSwitcher::new(),
            discards: Discards::new(
                Place::Local,
                matches!(
                    made_platform::PlatformFamily::current(),
                    made_platform::PlatformFamily::Windows
                ),
            ),
            discard_rows: Vec::new(),
            submodules: std::collections::BTreeSet::new(),
            discard_ready: false,
            write_busy: false,
            sync: SyncUi::default(),
            worktree_section: WorktreeSection::default(),
            session_root: None,
            peek_info: None,
            worktree_notice: None,
            pending_worktree_pick: None,
            pending_return_to_session: false,
        };
        pane.install_root(root.as_ref());
        pane
    }

    /// The branch checked out at the root, and the commit of a detached HEAD.
    pub(crate) fn head(&self) -> (Option<String>, Option<String>) {
        let header = &self.git_header;
        (header.branch.clone(), header.commit_abbrev.clone())
    }

    /// Canonical active root, when it could be installed.
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// Set the workspace-scoped egui id used by every custom explorer widget.
    pub fn set_ui_scope(&mut self, id: egui::Id) {
        self.ui_scope = id;
    }

    /// Stable widget id for one visible tree row.
    pub fn row_widget_id(&self, index: usize) -> egui::Id {
        self.ui_scope.with(("tree-row", index))
    }

    /// The single focusable tree container.
    pub fn tree_focus_id(&self) -> egui::Id {
        self.ui_scope.with("tree-focus")
    }

    /// Number of full visible-row rebuilds. Selection movement must not change
    /// this while the tree contents are unchanged.
    pub fn row_rebuilds(&self) -> u64 {
        self.row_rebuilds
    }

    /// Stable widget id for a preview header action.
    pub fn preview_action_id(&self, action: PreviewAction) -> egui::Id {
        self.ui_scope.with(("preview-action", action.label()))
    }

    /// The preview card's focus id.
    pub fn preview_focus_id(&self) -> egui::Id {
        self.ui_scope.with("preview-focus")
    }

    /// The id of the text editor of an editable document.
    pub fn editor_id(&self) -> egui::Id {
        self.ui_scope.with("preview-editor")
    }

    /// The id of the unsaved-changes dot, present only while it is painted.
    pub fn unsaved_indicator_id(&self) -> egui::Id {
        self.ui_scope.with("preview-unsaved")
    }

    /// Read-only access to the `WORKTREES` section state.
    pub fn worktree_section(&self) -> &WorktreeSection {
        &self.worktree_section
    }

    /// Mutable access to the `WORKTREES` section state.
    pub fn worktree_section_mut(&mut self) -> &mut WorktreeSection {
        &mut self.worktree_section
    }

    /// Stable widget ids for the `WORKTREES` section, peek strip, and removal notice.
    pub fn worktree_section_ids(&self) -> WorktreeSectionIds {
        WorktreeSectionIds::new(self.ui_scope)
    }

    /// Record the workspace's owning session root so the mark of its row tracks it
    /// even while viewing another worktree or a subdirectory.
    pub fn set_session_root(&mut self, root: Option<PathBuf>) {
        self.session_root = root;
    }

    /// Configure the `24px` peek strip shown while viewing a non-session worktree.
    pub fn set_peek_info(&mut self, peek: Option<PeekInfo>) {
        self.peek_info = peek;
    }

    /// What the tab runs now, which can change while the strip is shown.
    pub(crate) fn set_peek_session(&mut self, agent: bool, terminal_folder_offered: bool) {
        if let Some(peek) = &mut self.peek_info {
            peek.agent = agent;
            peek.terminal_folder_offered = terminal_folder_offered;
        }
    }

    /// Active peek strip context, if any.
    pub fn peek_info(&self) -> Option<&PeekInfo> {
        self.peek_info.as_ref()
    }

    /// Set or clear the dismissible `WARNING_TINT` worktree removal notice.
    pub fn set_worktree_notice(&mut self, notice: Option<String>) {
        self.worktree_notice = notice;
    }

    /// Active worktree removal notice text, if any.
    pub fn worktree_notice(&self) -> Option<&str> {
        self.worktree_notice.as_deref()
    }

    /// Whether the git view (`REPOS`) is currently showing instead of the file tree (`EXPLORER`).
    pub const fn is_source_control_open(&self) -> bool {
        self.source_control_open
    }

    /// Take the latest user-activated worktree pick from `WORKTREES`, if any.
    pub fn take_worktree_pick(&mut self) -> Option<WorktreePick> {
        self.pending_worktree_pick.take()
    }

    /// Take whether the user activated the peek strip's `Session` return control.
    pub fn take_return_to_session(&mut self) -> bool {
        std::mem::take(&mut self.pending_return_to_session)
    }

    /// Record whether the open file or diff is hidden behind the terminal.
    pub fn set_preview_hidden(&mut self, hidden: bool) {
        self.preview_hidden = hidden;
    }

    /// Ask to close the open file or diff view (prompting if unsaved edits exist).
    pub fn request_close_preview(&mut self) {
        self.request_intent(Intent::Close);
    }

    /// Whether a close request may close the file/diff view immediately.
    pub fn take_close_ready(&mut self) -> bool {
        std::mem::take(&mut self.close_ready)
    }

    /// Metadata for the currently open file or git diff, for the workspace tab
    /// slot's coupled file member.
    pub fn file_tab_summary(&self) -> Option<crate::workbench::FileTabSummary> {
        if let Some(diff) = self.diff.as_ref() {
            let path = &diff.target().path;
            let label = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            return Some(crate::workbench::FileTabSummary {
                label,
                path: path.display().to_string(),
                mode: "DIFF",
                is_diff: true,
                dirty: false,
            });
        }
        let path = self.preview.path.as_ref()?;
        let label = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let editing = self.file.as_ref().is_some_and(|f| f.editing.is_some());
        let media = self.media();
        let markup_mode = self
            .file
            .as_ref()
            .and_then(|f| f.markup.as_ref().map(|m| m.mode));
        let label_state =
            file_view_label_state(editing, media, self.preview.document.as_ref(), markup_mode);
        Some(crate::workbench::FileTabSummary {
            label,
            path: path.display().to_string(),
            mode: mode_label(label_state),
            is_diff: false,
            dirty: self.has_unsaved_edits(),
        })
    }

    /// Whether a file-open event is waiting to select the preview surface.
    pub fn take_preview_opened(&mut self) -> bool {
        std::mem::take(&mut self.preview_opened)
    }

    /// Mark the preview for explicit keyboard focus on its next frame.
    pub fn focus_preview(&mut self) {
        self.preview_focus_pending = true;
    }

    /// Surrender preview focus before returning to the terminal.
    pub fn release_preview_focus(&mut self, ctx: &egui::Context) {
        let id = self.preview_focus_id();
        ctx.memory_mut(|memory| {
            if memory.has_focus(id) {
                memory.surrender_focus(id);
            }
        });
    }

    /// Surrender focus owned by the explorer when its panel is hidden.
    pub fn release_focus(&self, ctx: &egui::Context) {
        let focused = ctx.memory(|memory| memory.focused());
        let Some(focused) = focused else {
            return;
        };
        if focused == self.tree_focus_id() {
            ctx.memory_mut(|memory| memory.surrender_focus(focused));
        }
    }

    /// The directory watched for the shown file now.
    pub fn preview_watched_directory(&self) -> Option<PathBuf> {
        self.file.as_ref()?.refresher.watched_directory()
    }

    /// How often a file operation took the watch of the shown file away, and
    /// how often it was put back.
    pub fn preview_watch_pauses(&self) -> Option<(usize, usize)> {
        Some(self.file.as_ref()?.refresher.watch_pauses())
    }

    /// Loaded preview document, if any. Never exposes a write path.
    pub fn preview_document(&self) -> Option<&PreviewDocument> {
        self.preview.document.as_ref()
    }

    /// Active root generation.
    pub fn generation(&self) -> RootGeneration {
        self.generation
    }

    /// Root-level failure message. The rest of the app stays usable.
    pub fn root_error(&self) -> Option<&str> {
        self.root_error.as_deref()
    }

    /// Whether the first root listing has been applied (or failed visibly).
    pub fn is_root_ready(&self) -> bool {
        self.root_ready
    }

    /// Watcher failure, when automatic tree refresh is unavailable.
    pub fn watcher_error(&self) -> Option<&str> {
        self.watcher_error.as_deref()
    }

    /// Whether a live watcher is installed.
    pub fn has_watcher(&self) -> bool {
        self.watcher.is_some()
    }

    /// Whether the watcher installation worker is still running.
    pub fn watcher_loading(&self) -> bool {
        self.watcher_loading
    }

    /// Active-session root unavailable banner, while the last tree is retained.
    pub fn root_unavailable(&self) -> Option<&str> {
        self.root_unavailable.as_deref()
    }

    /// Mark the active session root unavailable without discarding the tree.
    pub fn mark_root_unavailable(&mut self, detail: impl Into<String>) {
        self.root_unavailable = Some(detail.into());
    }

    /// Clear the active-session root unavailable banner after recovery.
    pub fn clear_root_unavailable(&mut self) {
        self.root_unavailable = None;
    }

    /// Visible (flattened) row count, for diagnostics and UI tests.
    pub fn visible_row_count(&mut self) -> usize {
        self.ensure_rows();
        self.rows.len()
    }

    /// Selected path in the tree.
    pub fn selected_path(&self) -> Option<&Path> {
        self.tree.as_ref().and_then(TreeModel::selection)
    }

    /// Start measuring active-session switch latency for this root. Called when
    /// a session-follow root switch creates the pane, not on initial startup.
    pub fn begin_switch_measurement(&mut self) {
        self.switched_at = Some((Instant::now(), self.generation));
    }

    /// Take the measured active-session switch latency once the new root's
    /// first listing has been applied.
    pub fn take_switch_latency(&mut self) -> Option<Duration> {
        self.switch_latency.take()
    }

    /// Retry installing the current root after a failure.
    pub fn retry(&mut self) {
        if let Some(root) = self.root.clone() {
            self.install_root(&root);
        }
    }

    /// The create, rename, delete and move state of this tree.
    pub fn file_ops(&self) -> &ExplorerFileOps {
        &self.file_ops
    }

    /// The create, rename, delete and move state of this tree, mutably: the
    /// recoverability determination and the trash are installed here.
    pub fn file_ops_mut(&mut self) -> &mut ExplorerFileOps {
        &mut self.file_ops
    }

    /// The workspace-scoped id the explorer's custom widgets are derived from.
    pub fn ui_scope(&self) -> egui::Id {
        self.ui_scope
    }

    /// Whether the tree shows the folder `dir` expanded.
    pub fn is_dir_expanded(&self, dir: &Path) -> bool {
        self.tree.as_ref().is_some_and(|tree| tree.is_expanded(dir))
    }

    /// Paths of the visible tree rows, in order.
    pub fn visible_row_paths(&mut self) -> Vec<PathBuf> {
        self.ensure_rows();
        self.rows.iter().map(|row| row.path.clone()).collect()
    }

    /// What the file operations act in: this root, as of this generation.
    fn ops_env(&self) -> Option<OpsEnv> {
        let guard = self.tree.as_ref()?.path_guard().clone();
        Some(OpsEnv {
            guard,
            generation: self.generation,
        })
    }

    /// Applies what finished file operations mean for the tree, the selection
    /// and the open document.
    fn apply_file_op_effects(&mut self, log: &mut DiagnosticLog) {
        for effect in self.file_ops.take_effects() {
            match effect {
                TreeEffect::ExpandFolder(dir) => {
                    let expanded = self
                        .tree
                        .as_ref()
                        .is_some_and(|tree| tree.is_expanded(&dir));
                    if !expanded && self.root.as_deref() != Some(dir.as_path()) {
                        self.toggle_dir(dir);
                    }
                }
                TreeEffect::Created { path, kind } => {
                    self.apply_tree_events(vec![WatchEvent::created(&path, self.generation)], log);
                    self.apply_selection_path(&path);
                    match kind {
                        EntryKind::Directory => {
                            if !self.pending_expand.contains(&path) {
                                self.pending_expand.push(path.clone());
                            }
                            self.queue_load(path);
                        }
                        _ => {
                            self.created_open = Some(path.clone());
                            self.open_preview(path);
                        }
                    }
                }
                TreeEffect::Moved { from, to } => {
                    self.apply_tree_events(
                        vec![WatchEvent::renamed(&from, &to, self.generation)],
                        log,
                    );
                    // The folders that were expanded below the moved entry keep
                    // their expansion; their listings are read again at the
                    // new path.
                    let expanded: Vec<PathBuf> = self
                        .tree
                        .as_ref()
                        .map(|tree| {
                            tree.expanded_dirs()
                                .filter(|dir| dir.starts_with(&to))
                                .map(Path::to_path_buf)
                                .collect()
                        })
                        .unwrap_or_default();
                    for dir in expanded {
                        self.queue_reload(dir);
                    }
                    self.apply_selection_path(&to);
                    self.retarget_document(&from, &to);
                }
                TreeEffect::Deleted { path } => {
                    self.apply_tree_events(vec![WatchEvent::deleted(&path, self.generation)], log);
                    self.close_document_inside(&path);
                }
                TreeEffect::PartiallyDeleted { path } => {
                    // Part of the entry is gone and part remains: read every
                    // cached folder again rather than guess which.
                    self.apply_tree_events(
                        vec![WatchEvent::new(
                            WatchEventKind::Rescan,
                            &path,
                            self.generation,
                        )],
                        log,
                    );
                }
            }
        }
    }

    /// Closes the file view when it shows `deleted` or something inside it. A
    /// document with unsaved edits was warned about at the confirmation, so its
    /// edits go with the file.
    fn close_document_inside(&mut self, deleted: &Path) {
        let inside = self
            .file
            .as_ref()
            .is_some_and(|file| file.unsaved.path().starts_with(deleted));
        if inside {
            self.discard_edits();
            self.close_ready = true;
        }
    }

    fn install_root(&mut self, requested: &Path) {
        self.tree = None;
        self.watcher = None;
        self.watcher_loading = false;
        self.watcher_error = None;
        self.root_error = None;
        self.root_unavailable = None;
        self.pending_tree_loads = PendingTreeLoads::default();
        self.rows.clear();
        self.row_icons.clear();
        self.rows_dirty = true;
        self.pending_expand.clear();
        self.file_ops.reset();
        self.discards.abandon();
        self.history.reset();
        self.reload_after.clear();
        self.reload_queue.clear();
        if !self.keeps_file_view_across_root_change() {
            // A file view with unsaved edits, or one kept open across a root
            // change, is not the tree's to discard.
            self.preview = PreviewState::default();
            self.file = None;
            self.preview_focus_pending = false;
        }
        self.preview_opened = false;
        self.root_ready = false;

        match TreeModel::new(requested, self.generation) {
            Ok(tree) => {
                self.root = Some(tree.root().to_path_buf());
                let root = tree.root().to_path_buf();
                self.tree = Some(tree);
                self.pending_expand.push(root.clone());
                self.queue_load(root.clone());
                self.watcher_loading = true;
                if !self.watcher_installer.request(root, self.generation) {
                    self.watcher_loading = false;
                    self.watcher_error = Some("the live-update watcher queue is busy".to_owned());
                }
            }
            Err(error) => {
                self.root = Some(requested.to_path_buf());
                self.root_error = Some(root_error_message(requested, &error));
                self.root_ready = true;
            }
        }
    }

    fn queue_load(&mut self, dir: PathBuf) {
        let Some((request, guard)) = self.begin_load(dir, false) else {
            return;
        };
        self.queue_tree_request(request, guard);
    }

    fn queue_tree_request(&mut self, request: DirRequest, guard: PathGuard) {
        if self.tree_worker.request(request.clone(), guard.clone()) {
            return;
        }
        // Queue saturation must not fabricate error rows. Keep the request
        // (coalesced by directory) and retry without blocking the UI.
        if let Some(dropped) = self.pending_tree_loads.offer(request, guard) {
            // Its folder would stay marked loading for ever. Unmark it and ask
            // for it again once the backlog has room.
            let dir = dropped.dir().to_path_buf();
            if let Some(tree) = self.tree.as_mut() {
                tree.cancel_load(&dir);
            }
            if !self.reload_queue.contains(&dir) {
                self.reload_queue.push_back(dir);
            }
        }
    }

    fn retry_pending_tree_loads(&mut self) {
        if self.pending_tree_loads.is_empty() {
            return;
        }
        let pending = self.pending_tree_loads.take();
        let mut remaining = Vec::new();
        let mut attempted = 0;
        for (request, guard) in pending {
            if request.generation() != self.generation {
                continue;
            }
            let still_loading = self
                .tree
                .as_ref()
                .is_some_and(|tree| tree.is_loading(request.dir()));
            if !still_loading {
                continue;
            }
            if attempted < MAX_PENDING_TREE_RETRIES_PER_TICK
                && self.tree_worker.request(request.clone(), guard.clone())
            {
                attempted += 1;
                continue;
            }
            remaining.push((request, guard));
        }
        for job in remaining {
            self.pending_tree_loads.offer(job.0, job.1);
        }
    }

    fn has_pending_reloads(&self) -> bool {
        !self.reload_queue.is_empty()
    }

    /// Starts at most [`MAX_RELOAD_DIRS_PER_EVENT`] queued reloads.
    fn drain_reload_queue(&mut self) {
        if self.tree.is_none() {
            self.reload_queue.clear();
            return;
        }
        if !self.pending_tree_loads.is_empty() {
            // The worker has not caught up; starting more would only push
            // requests out of the waiting list.
            return;
        }
        let mut started = 0;
        while started < MAX_RELOAD_DIRS_PER_EVENT {
            let Some(dir) = self.reload_queue.pop_front() else {
                break;
            };
            let wanted = self.pending_expand.contains(&dir)
                || self
                    .tree
                    .as_ref()
                    .is_some_and(|tree| tree.is_loaded(&dir) || tree.is_expanded(&dir));
            if wanted {
                self.queue_reload(dir);
                started += 1;
            }
        }
    }

    /// Start a background read even when a cached listing exists.
    fn queue_reload(&mut self, dir: PathBuf) {
        let Some((request, guard)) = self.begin_load(dir, true) else {
            return;
        };
        self.queue_tree_request(request, guard);
    }

    fn begin_load(&mut self, dir: PathBuf, force: bool) -> Option<(DirRequest, PathGuard)> {
        let tree = self.tree.as_mut()?;
        if !force && (tree.is_loaded(&dir) || tree.is_loading(&dir)) {
            return None;
        }
        if force && tree.is_loading(&dir) {
            self.reload_after.insert(dir);
            return None;
        }
        match tree.begin_load(&dir) {
            Ok(request) => Some((request, tree.path_guard().clone())),
            Err(error) => {
                // Do not perform a synchronous read on the UI thread. An
                // outside-root load is rejected by apply_load; a missing or
                // unreadable child becomes a visible error row.
                let listing = DirListing::error_listing(dir, self.generation, error.to_string());
                let _ = tree.apply_load(listing);
                self.rows_dirty = true;
                None
            }
        }
    }

    fn toggle_dir(&mut self, dir: PathBuf) {
        enum Toggle {
            Collapse,
            ExpandLoaded,
            Load,
        }
        let action = {
            let Some(tree) = self.tree.as_ref() else {
                return;
            };
            if tree.is_expanded(&dir) {
                Toggle::Collapse
            } else if tree.is_loaded(&dir) {
                Toggle::ExpandLoaded
            } else {
                Toggle::Load
            }
        };
        match action {
            Toggle::Collapse => {
                if let Some(tree) = self.tree.as_mut() {
                    tree.collapse(&dir);
                }
                self.pending_expand.retain(|path| path != &dir);
                self.rows_dirty = true;
            }
            Toggle::ExpandLoaded => {
                if let Some(tree) = self.tree.as_mut() {
                    tree.expand(&dir).ok();
                }
                self.rows_dirty = true;
            }
            Toggle::Load => {
                if !self.pending_expand.contains(&dir) {
                    self.pending_expand.push(dir.clone());
                }
                self.queue_load(dir);
            }
        }
    }

    /// Update the tree selection without activating the row.
    fn apply_selection_path(&mut self, path: &Path) {
        let Some(tree) = self.tree.as_mut() else {
            return;
        };
        tree.select(path).ok();
        // A folder's error row has the folder's own path: both are selected.
        let selected = row_index(&self.rows, path).map(|index| self.rows[index].path.clone());
        for visible in &mut self.rows {
            visible.selected = selected
                .as_ref()
                .is_some_and(|selected| visible.path.as_os_str() == selected.as_os_str());
        }
        if selected.is_none() {
            // The path is not in the current flattened view (for example a
            // parent revealed by collapsing a subtree). Fall back to a single
            // rebuild rather than leaving a stale selected flag.
            self.rows_dirty = true;
        }
        self.scroll_to_selection = true;
    }

    /// Activate a row: Enter/Space opens files and toggles directories.
    fn activate_row(&mut self, row: &TreeRow) {
        match row.kind {
            EntryKind::File => self.open_preview(row.path.clone()),
            EntryKind::Directory => {
                self.apply_selection_path(&row.path);
                self.toggle_dir(row.path.clone());
                if let Some(tree) = self.tree.as_mut() {
                    tree.select(&row.path).ok();
                }
                self.rows_dirty = true;
            }
            // Error/symlink/other rows are inspectable but never become a
            // preview or a directory action.
            EntryKind::Error | EntryKind::Symlink | EntryKind::Other => {}
        }
    }

    /// Click behavior: select immediately and open files as before.
    fn select_row_click(&mut self, row: &TreeRow) {
        self.apply_selection_path(&row.path);
        self.activate_row(row);
    }

    /// Open a real file in the file view.
    ///
    /// Replacing a document that has unsaved edits first asks the user.
    pub fn open_preview(&mut self, path: PathBuf) {
        if self.created_open.as_deref() != Some(path.as_path()) {
            self.created_open = None;
        }
        if self.conflicted_open.as_deref() != Some(path.as_path()) {
            self.conflicted_open = None;
        }
        self.pending_anchor = None;
        self.pending_line = None;
        self.preview_opened = true;
        self.focus_preview();
        if self.preview_hidden
            && self.diff.is_none()
            && self.conflicted_open.is_none()
            && self.preview.path.as_deref() == Some(path.as_path())
        {
            // Re-selecting the already-open file while it is hidden behind the
            // terminal simply restores it with scroll, cursor, and edits intact.
            return;
        }
        if self.file.is_some() && self.preview.path.as_deref() == Some(path.as_path()) {
            // The same file again: reload it unless it has unsaved edits. A
            // conflicted file shows its markers.
            if self.conflicted_open.take().is_some() {
                self.set_doc_mode(DocMode::Source);
            }
            self.refresh_preview();
            return;
        }
        self.request_intent(Intent::OpenFile(path));
    }

    /// Open a file in the file view at `line`, counted from one.
    pub(crate) fn open_preview_at(&mut self, path: PathBuf, line: usize) {
        self.open_preview(path.clone());
        self.pending_line = Some((path, line));
    }

    /// Open `path` and scroll its rendered face to the heading `anchor`.
    pub(crate) fn open_preview_at_anchor(&mut self, path: PathBuf, anchor: String) {
        self.open_preview(path.clone());
        self.pending_anchor = Some((path, anchor));
    }

    /// Follow what the user answers about folders outside.
    pub(crate) fn set_outside_answers(&mut self, answers: &TabModes) {
        *self
            .outside_answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = answers.clone();
    }

    /// Grant `root` read-only for previews of this pane and its open file.
    pub(crate) fn allow_read_root(&mut self, root: &Path) -> bool {
        self.tree
            .as_mut()
            .is_some_and(|tree| tree.add_read_root(root).is_ok())
    }

    /// Whether a canonical path is inside the pane's writable roots.
    pub(crate) fn can_write_path(&self, canonical: &Path) -> bool {
        self.tree
            .as_ref()
            .is_some_and(|tree| tree.path_guard().contains(canonical))
    }

    /// Whether a canonical path is inside the pane's writable or read-only
    /// roots.
    pub(crate) fn can_read_path(&self, canonical: &Path) -> bool {
        self.tree
            .as_ref()
            .is_some_and(|tree| tree.path_guard().contains_read(canonical))
    }

    /// Open a conflicted file from `Merge Changes`: a Markdown or HTML file
    /// opens in `Source`, where its conflict markers are.
    pub fn open_conflicted_preview(&mut self, path: PathBuf) {
        self.conflicted_open = Some(path.clone());
        self.open_preview(path);
    }

    /// Open the diff of the git view row `row` of the section `title`. A row
    /// of `Merge Changes` opens the working-tree file for resolution, a
    /// directory opens nothing. Replacing a document with unsaved edits first
    /// asks the user.
    fn open_git_change(&mut self, title: &str, row: &GitStatusRow) {
        if !row.opens_preview() {
            return;
        }
        if title == GROUP_MERGE {
            self.open_conflicted_preview(row.path.clone());
            return;
        }
        let side = match title {
            GROUP_STAGED => DiffSide::Staged,
            GROUP_UNTRACKED => DiffSide::Untracked,
            _ => DiffSide::WorkingTree,
        };
        let target = DiffTarget {
            request: DiffRequest {
                side,
                path: row.relative.clone(),
                original: row.original_relative.clone(),
            },
            path: row.path.clone(),
            deleted: row.kind == ChangeKind::Deleted,
            commit: None,
        };
        self.open_diff(target);
    }

    /// Open a file of a commit at what the commit changed.
    fn open_commit_file(&mut self, open: &CommitFileOpen) {
        let Some(root) = self.root.as_deref() else {
            return;
        };
        let path = root.join(open.file.native_path());
        self.open_diff(commit_diff_target(open, path));
    }

    fn open_diff(&mut self, target: DiffTarget) {
        self.preview_opened = true;
        self.focus_preview();
        if self.preview_hidden
            && self
                .diff
                .as_ref()
                .is_some_and(|diff| diff.target().request == target.request)
        {
            return;
        }
        self.request_intent(Intent::OpenDiff(target));
    }

    /// The commit list of the git view.
    pub const fn history(&self) -> &CommitHistory {
        &self.history
    }

    /// The commit list, driven by the workbench.
    pub fn history_mut(&mut self) -> &mut CommitHistory {
        &mut self.history
    }

    /// The ids of the commit list's widgets.
    pub fn history_ids(&self) -> CommitHistoryIds {
        CommitHistoryIds::new(self.ui_scope)
    }

    /// Open an image of a conversation that is no file in the file view.
    pub(crate) fn open_image(&mut self, image: made_chat::Image) {
        self.created_open = None;
        self.conflicted_open = None;
        self.pending_anchor = None;
        self.pending_line = None;
        self.preview_opened = true;
        self.focus_preview();
        self.request_intent(Intent::OpenImage(image));
    }

    fn start_image(&mut self, image: &made_chat::Image) {
        let made_chat::ImageSource::Data { bytes, .. } = &image.source else {
            return;
        };
        let _ambient = self.wake.enter();
        self.view_serial += 1;
        self.focus_preview();
        self.diff = None;
        self.pending_diff = None;
        self.file = None;
        let name = image.name.as_ref().map_or("Image", |name| name.as_str());
        match crate::rendered_images::image_kind(bytes) {
            Some(kind) => {
                self.preview.begin_media(Path::new(name));
                self.preview.image = Some(MediaView::from_remote(
                    name,
                    kind,
                    made_remote::protocol::MediaState::Loaded,
                    bytes.len() as u64,
                    bytes.to_vec(),
                ));
            }
            None => self
                .preview
                .begin_error(name.into(), "The image cannot be read."),
        }
    }

    /// Replace the file view with the diff of `target`.
    fn start_diff(&mut self, target: DiffTarget) {
        self.view_serial += 1;
        self.focus_preview();
        self.file = None;
        self.preview = PreviewState::default();
        self.created_open = None;
        self.pending_diff = Some(target.request.clone());
        let title = diff_group_title(target.request.side);
        self.diff_entry = self.git_status.as_ref().and_then(|status| {
            status
                .groups
                .iter()
                .filter(|group| Some(group.title) == title)
                .flat_map(|group| group.rows.iter())
                .find(|row| row.path == target.path)
                .map(|row| (row.kind, row.original_relative.clone()))
        });
        self.diff_dirty_at = None;
        self.diff_in_flight = false;
        self.diff_reread = false;
        self.diff = Some(DiffView::new(target));
    }

    /// The next branch read or write the workbench should run.
    pub fn take_branch_request(&mut self) -> Option<BranchRequest> {
        self.branches.take_request()
    }

    /// Supply non-missing sibling worktrees by local branch name for the
    /// branch switcher.
    pub fn set_branch_worktree_hints(&mut self, hints: HashMap<String, BranchWorktreeHint>) {
        self.branches.set_worktree_hints(hints);
    }

    /// The worktree path requested by activating a branch already checked out
    /// in another non-missing worktree, if any.
    pub fn take_branch_worktree_jump(&mut self) -> Option<PathBuf> {
        self.branches.take_worktree_jump()
    }

    /// Take what the workbench answered for the branch list.
    pub fn apply_branch_reply(&mut self, reply: BranchReply) {
        self.branches.apply_reply(reply);
    }

    /// The workbench could not start a write: another one still runs.
    pub fn branch_write_busy(&mut self) {
        self.branches.write_busy();
    }

    /// Close the branch list, as when the workspace is left.
    pub fn close_branch_list(&mut self) {
        self.branches.close();
    }

    /// The branch list popup.
    pub fn branch_switcher(&self) -> &BranchSwitcher {
        &self.branches
    }

    /// The ids of the branch list's widgets.
    pub fn branch_ids(&self) -> BranchIds {
        BranchIds::new(self.ui_scope)
    }

    /// The diff read the workbench should start, once.
    pub fn take_diff_request(&mut self) -> Option<DiffRequest> {
        let request = self.pending_diff.take();
        self.diff_in_flight |= request.is_some();
        request
    }

    /// The read of the open diff answered: ask again if something changed
    /// while it ran.
    fn diff_read_answered(&mut self) {
        self.diff_in_flight = false;
        if std::mem::take(&mut self.diff_reread) {
            self.ask_for_diff();
        }
    }

    /// Show what git answered for `request`. An answer for anything but the
    /// diff that is open is dropped.
    pub fn apply_diff_reply(&mut self, request: &DiffRequest, read: GitDiffRead) {
        if let Some(diff) = self.diff.as_mut() {
            if diff.target().request == *request {
                diff.apply(read);
                self.diff_read_answered();
            }
        }
    }

    /// [`Self::apply_diff_reply`] for an answer whose fingerprint a worker
    /// already computed.
    pub fn apply_diff_reply_fingerprinted(
        &mut self,
        request: &DiffRequest,
        read: GitDiffRead,
        fingerprint: u64,
    ) {
        if let Some(diff) = self.diff.as_mut() {
            if diff.target().request == *request {
                diff.apply_fingerprinted(read, fingerprint);
                self.diff_read_answered();
            }
        }
    }

    /// The open diff, if any.
    pub fn diff_view(&self) -> Option<&DiffView> {
        self.diff.as_ref()
    }

    /// Stable widget id for one mode of the open file of a commit.
    pub fn commit_mode_id(&self, mode: CommitFileMode) -> egui::Id {
        commit_mode_id(self.ui_scope.with("diff"), mode)
    }

    /// Stable widget id for a diff header action.
    pub fn diff_action_id(&self, action: DiffAction) -> egui::Id {
        match action {
            DiffAction::Close => self.preview_action_id(PreviewAction::Close),
            DiffAction::CopyPath => self.preview_action_id(PreviewAction::CopyPath),
            other => self.ui_scope.with(("diff-action", other.label())),
        }
    }

    /// Replace the file view with a new one for `path`.
    fn start_file_view(&mut self, path: PathBuf) {
        // The views and workers this starts wake this pane's window, also
        // when the call comes from outside a frame.
        let _ambient = self.wake.enter();
        self.view_serial += 1;
        self.focus_preview();
        self.diff = None;
        self.pending_diff = None;
        let Some(guard) = self.tree.as_ref().map(|tree| tree.path_guard().clone()) else {
            self.file = None;
            self.preview
                .begin_error(path, "Automatic preview is unavailable for this root.");
            return;
        };
        let mut refresher =
            PreviewRefresher::from_guard(guard.clone(), self.generation, DEFAULT_PREVIEW_DEBOUNCE);
        let token = match refresher.select(&path) {
            Ok(token) => token,
            Err(error) => {
                self.file = None;
                self.preview.begin_error(path, error.to_string());
                return;
            }
        };
        let loader = refresher.loader().clone();
        let canonical = refresher
            .current_path()
            .map_or_else(|| path.clone(), Path::to_path_buf);
        let mut session = FileSession::new(
            guard.clone(),
            self.generation,
            refresher,
            canonical.clone(),
            &self.wake,
        );
        // A file the user just created is empty text whatever its extension:
        // an empty `.png` is not an image to decode. An empty SVG opens as its
        // source.
        let created = self.created_open.take().is_some_and(|new| new == path);
        session.media_kind =
            media::classify(&path).filter(|kind| !created || *kind == MediaKind::Svg);
        session.open_in_source = created && session.media_kind == Some(MediaKind::Svg);
        if session.media_kind.is_some() {
            session.media = Some(MediaView::open(
                MediaLoader::from_guard(guard, self.generation),
                canonical,
            ));
        }
        let conflicted = self.conflicted_open.take().is_some_and(|open| open == path);
        if session.media_kind.is_none() {
            if let Some(kind) = MarkupKind::of_path(&path) {
                let mut view = RenderedView::new(kind);
                view.set_images(DocumentImages::new(
                    ImageService::shared(),
                    image_reader(
                        session.owner.clone(),
                        session.unsaved.path().to_path_buf(),
                        Arc::clone(&self.outside_answers),
                    ),
                ));
                session.markup = Some(MarkupSession {
                    view,
                    mode: if created || conflicted {
                        DocMode::Source
                    } else {
                        DocMode::Rendered
                    },
                    read_only_fed: false,
                });
            }
        }
        let loads_text = session.loads_text();
        self.file = Some(session);
        if loads_text {
            self.request_preview(path, token, loader);
        } else {
            self.preview.begin_media(&path);
        }
    }

    fn request_preview(&mut self, path: PathBuf, token: PreviewSelection, loader: PreviewLoader) {
        self.preview.next_request = self.preview.next_request.saturating_add(1);
        let request = self.preview.next_request;
        self.preview.begin_request(&path, request);
        let queued = self.file.as_ref().is_some_and(|file| {
            file.worker.request(FileJob::Load {
                request,
                token,
                loader,
                path,
                state: DocumentState::Clean,
            })
        });
        if !queued {
            self.preview.loading = false;
            self.preview.pending_request = None;
            self.preview.error = Some("The preview queue is busy; retry in a moment.".to_owned());
        }
    }

    /// Ask the worker whether the file still is what the unsaved edits are
    /// based on. The edits are never touched.
    fn request_disk_check(&mut self) {
        let Some(path) = self.preview.path.clone() else {
            return;
        };
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let Some(token) = file.refresher.current_selection() else {
            return;
        };
        let state = file.document_state();
        if matches!(state, DocumentState::Dirty { .. }) {
            // A check the worker had no room for is owed, not forgotten.
            file.disk_check_wanted = !file.worker.request(FileJob::Load {
                request: 0,
                token,
                loader: file.refresher.loader().clone(),
                path,
                state,
            });
        } else {
            file.disk_check_wanted = false;
        }
    }

    /// Reload the open file from disk. A document with unsaved edits is never
    /// replaced here.
    fn refresh_preview(&mut self) {
        let Some(path) = self.preview.path.clone() else {
            return;
        };
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if let Some(markup) = file.markup.as_mut() {
            markup.view.refresh_images();
        }
        if file.is_dirty() {
            return;
        }
        if file.editing.is_none() {
            // An image, a font, or an SVG with no document: the media view
            // reads the file again.
            if let Some(media) = file.media.as_mut() {
                media.refresh();
            }
        }
        if !file.loads_text() {
            return;
        }
        let Some(token) = file.refresher.current_selection() else {
            return;
        };
        let loader = file.refresher.loader().clone();
        self.request_preview(path, token, loader);
    }

    pub fn clear_preview(&mut self) {
        self.view_serial += 1;
        self.pending_anchor = None;
        self.link_lookup = None;
        self.conflicted_open = None;
        self.diff = None;
        self.pending_diff = None;
        self.diff_entry = None;
        self.diff_dirty_at = None;
        self.diff_in_flight = false;
        self.diff_reread = false;
        self.preview = PreviewState::default();
        self.preview_focus_pending = false;
        self.file = None;
        self.close_ready = false;
        self.close_tab_ready = false;
    }

    // ── Unsaved-edit protection ─────────────────────────────────────────────

    /// Ask for an action that would discard unsaved edits and carry it out
    /// when nothing stands in its way: at once for a clean document, after the
    /// user's choice otherwise.
    fn request_intent(&mut self, intent: Intent) {
        let effect = match self.file.as_mut() {
            Some(file) => file.unsaved().request(intent),
            None => Effect::Proceed(intent),
        };
        self.apply_effect(effect);
    }

    fn apply_effect(&mut self, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::Proceed(intent) => self.run_intent(intent),
            Effect::Discard(intent) => {
                self.discard_edits();
                self.run_intent(intent);
            }
            Effect::Save { overwrite } => self.start_save(overwrite),
            Effect::Reload => {
                self.discard_edits();
                self.refresh_preview();
            }
        }
    }

    fn run_intent(&mut self, intent: Intent) {
        match intent {
            Intent::Close => self.close_ready = true,
            Intent::OpenFile(path) => self.start_file_view(path),
            Intent::OpenDiff(target) => self.start_diff(target),
            Intent::OpenImage(image) => self.start_image(&image),
            Intent::Refresh => self.refresh_preview(),
            Intent::CloseTab => self.close_tab_ready = true,
        }
    }

    /// Drop the edits: the document is the file as last read or saved.
    fn discard_edits(&mut self) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if let Some(editing) = file.editing.as_mut() {
            editing.editor.document_mut().discard_edits();
            editing.editor.note_document_changed();
            editing.editor.reset_history();
        }
        file.unsaved.discarded();
    }

    #[cfg(test)]
    pub(crate) fn edit_text_for_test(&mut self, text: &str) -> bool {
        let Some(file) = self.file.as_mut() else {
            return false;
        };
        let Some(editing) = file.editing.as_mut() else {
            return false;
        };
        editing.editor.document_mut().text_mut().push_str(text);
        editing.editor.note_document_changed();
        file.unsaved.edited(!text.is_empty());
        true
    }

    /// The user answered the unsaved-changes dialog.
    pub fn answer_prompt(&mut self, choice: Choice) {
        if choice == Choice::Cancel {
            // What was about to open does not: neither does how it would.
            self.conflicted_open = None;
            self.pending_anchor = None;
        }
        let effect = match self.file.as_mut() {
            Some(file) => file.unsaved().choose(choice),
            None => Effect::None,
        };
        self.apply_effect(effect);
    }

    /// The user answered the notice band.
    pub fn answer_notice(&mut self, action: NoticeAction) {
        let effect = match self.file.as_mut() {
            Some(file) => file.unsaved().notice_action(action),
            None => Effect::None,
        };
        self.apply_effect(effect);
    }

    /// The action the unsaved-changes dialog is asking about, while it is open.
    pub fn prompt_intent(&self) -> Option<&Intent> {
        self.file.as_ref().and_then(|file| file.unsaved.prompt())
    }

    /// What the dialog needs to be shown, while it is open.
    pub fn prompt_view(&self) -> Option<PromptView> {
        let file = self.file.as_ref()?;
        let intent = file.unsaved.prompt()?;
        let name = file
            .unsaved
            .path()
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Some(PromptView {
            file_name: sanitize_display(&name, 120),
            intent: intent.clone(),
        })
    }

    /// The band the file view shows, if any.
    pub fn notice(&self) -> Option<&Notice> {
        self.file.as_ref().and_then(|file| file.unsaved.notice())
    }

    /// Whether the open document has edits that are not saved.
    pub fn has_unsaved_edits(&self) -> bool {
        self.file.as_ref().is_some_and(FileSession::is_dirty)
    }

    /// Path of the document with unsaved edits, for the application's quit
    /// prompt.
    pub fn unsaved_document_path(&self) -> Option<&Path> {
        self.file
            .as_ref()
            .filter(|file| file.is_dirty())
            .map(|file| file.unsaved.path())
    }

    /// Ask to close the workspace tab. Nothing standing in the way, it is
    /// ready at once; otherwise the unsaved-changes dialog opens.
    /// [`ExplorerPane::take_close_tab_ready`] reports the outcome.
    pub fn request_close_tab(&mut self) {
        self.request_intent(Intent::CloseTab);
    }

    /// Whether the user's choices let the workspace tab close now.
    pub fn take_close_tab_ready(&mut self) -> bool {
        std::mem::take(&mut self.close_tab_ready)
    }

    /// Save the document for the application's quit prompt. Returns `false`
    /// when there is nothing to save.
    pub fn save_for_quit(&mut self) -> bool {
        let effect = match self.file.as_mut() {
            Some(file) => {
                // The user chose to save everything and quit: a question this
                // document is asking about something else is answered by
                // that choice, and does not keep it from being written.
                let _ = file.unsaved().choose(Choice::Cancel);
                file.unsaved().save_requested()
            }
            None => Effect::None,
        };
        let started = matches!(effect, Effect::Save { .. });
        self.apply_effect(effect);
        started
    }

    /// Whether the last save failed or conflicted, leaving edits unsaved.
    pub fn save_needs_attention(&self) -> bool {
        matches!(
            self.notice(),
            Some(Notice::Conflict | Notice::SaveFailed(_))
        )
    }

    /// Follow a file or folder the explorer renamed or moved: the document
    /// keeps its edits and its next save writes the new path. Returns `false`
    /// when the document is not affected or the new path is not acceptable
    /// (outside the root, or through `..`), in which case nothing changes.
    pub fn retarget_document(&mut self, from: &Path, to: &Path) -> bool {
        let Some(file) = self.file.as_mut() else {
            return false;
        };
        let current = file.unsaved.path().to_path_buf();
        let Ok(rest) = current.strip_prefix(from) else {
            return false;
        };
        let new_path = if rest.as_os_str().is_empty() {
            to.to_path_buf()
        } else {
            to.join(rest)
        };
        if file.refresher.follow(&new_path).is_err() {
            // The guard refused: put the watcher back on the old path.
            let _ = file.refresher.follow(&current);
            return false;
        }
        let canonical = file
            .refresher
            .current_path()
            .map_or_else(|| new_path.clone(), Path::to_path_buf);
        file.unsaved.retarget(&current, &canonical);
        if let Some(editing) = file.editing.as_mut() {
            editing.editor.set_path(canonical.clone());
        }
        if let Some(media) = file.media.as_mut() {
            media.retarget(canonical.clone());
        }
        if let Some(markup) = file.markup.as_mut() {
            markup.view.set_image_reader(image_reader(
                file.owner.clone(),
                canonical.clone(),
                Arc::clone(&self.outside_answers),
            ));
        }
        self.preview.path = Some(canonical);
        true
    }

    /// Whether deleting `path` (the file or a folder above it) would throw
    /// away unsaved edits.
    pub fn delete_loses_unsaved_edits(&self, path: &Path) -> bool {
        session_loses_edits(self.file.as_ref(), path)
    }

    /// Whether this pane's file view has to survive the explorer changing
    /// root: it has unsaved edits, or it already is a retained document.
    pub fn keeps_file_view_across_root_change(&self) -> bool {
        self.file
            .as_ref()
            .is_some_and(|file| file.is_dirty() || file.retained)
    }

    /// Whether the open file is a retained document: it stays open on its
    /// original path, whatever root the explorer shows.
    pub fn is_retained(&self) -> bool {
        self.file.as_ref().is_some_and(|file| file.retained)
    }

    /// Take the file view out for an automatic root change, when it has to
    /// outlive it: unsaved edits, or a document already retained. A clean file
    /// view is cleared by a root change and is not returned.
    pub fn detach_retained(&mut self) -> Option<RetainedFileView> {
        if !self.keeps_file_view_across_root_change() {
            return None;
        }
        let mut file = self.file.take()?;
        file.retained = true;
        let preview = std::mem::take(&mut self.preview);
        Some(RetainedFileView {
            preview,
            file,
            editor_focused: self.editor_focused,
        })
    }

    /// The commit section for the pane of another root: its size and whether it
    /// is expanded, and nothing of this root.
    pub(crate) fn detach_history(&mut self) -> CommitHistory {
        self.history.reset();
        std::mem::take(&mut self.history)
    }

    /// Continue the commit section of the pane this one replaces.
    pub(crate) fn adopt_history(&mut self, history: CommitHistory) {
        self.history = history;
    }

    /// The worktrees section for the pane of another root: keeps collapsed
    /// state and dragged height share while clearing the old list.
    pub(crate) fn detach_worktree_section(&mut self) -> WorktreeSection {
        self.worktree_section.clear_list();
        std::mem::take(&mut self.worktree_section)
    }

    /// Continue the worktrees section of the pane this one replaces.
    pub(crate) fn adopt_worktree_section(&mut self, section: WorktreeSection) {
        self.worktree_section = section;
    }

    /// Install a retained file view in this pane, whose root is the new one.
    pub fn adopt_retained(&mut self, view: RetainedFileView) {
        self.preview = view.preview;
        self.file = Some(view.file);
        // An automatic root change is not the user asking for the file view:
        // it keeps the focus the editor had and takes none otherwise.
        self.editor_focus_pending = view.editor_focused;
    }

    // ── Saving ──────────────────────────────────────────────────────────────

    /// The Save control or the save shortcut.
    fn request_save(&mut self) {
        let effect = match self.file.as_mut() {
            Some(file) => file.unsaved().save_requested(),
            None => Effect::None,
        };
        self.apply_effect(effect);
    }

    /// Whether a save is being written.
    pub fn save_in_flight(&self) -> bool {
        self.file.as_ref().is_some_and(|file| file.save.is_some())
    }

    /// Whether a read of the open file is in flight.
    pub fn preview_loading(&self) -> bool {
        self.preview.loading
            || self
                .media()
                .is_some_and(|media| media.is_loading() || media.is_refreshing())
    }

    /// The media view of the open image, font or SVG.
    pub fn media(&self) -> Option<&MediaView> {
        let file = self.file.as_ref().and_then(|file| file.media.as_ref());
        file.or(self.preview.image.as_ref())
    }

    /// The media view of the open image, font or SVG, mutably.
    pub fn media_mut(&mut self) -> Option<&mut MediaView> {
        let file = self.file.as_mut().and_then(|file| file.media.as_mut());
        file.or(self.preview.image.as_mut())
    }

    /// The face the open SVG shows, when an SVG is open.
    pub fn svg_mode(&self) -> Option<SvgMode> {
        self.media()
            .and_then(MediaView::svg)
            .map(crate::media_view::SvgContent::mode)
    }

    /// Switches the open SVG between its rendering and its source. Nothing
    /// changes for a file that is not an SVG, or for one with no source to edit.
    pub fn set_svg_mode(&mut self, mode: SvgMode) {
        if let Some(svg) = self.media_mut().and_then(MediaView::svg_mut) {
            svg.set_mode(mode);
        }
    }

    /// The face the open Markdown or HTML document shows. `None` for any other
    /// file, and for a Markdown or HTML file that shows a safe message instead
    /// of its text (binary, too large, unreadable, empty).
    pub fn doc_mode(&self) -> Option<DocMode> {
        let file = self.file.as_ref()?;
        let markup = file.markup.as_ref()?;
        let document = self.preview.document.as_ref()?;
        matches!(
            file_view_mode(document, file.editing.is_some()),
            FileViewMode::Editable | FileViewMode::ReadOnly
        )
        .then_some(markup.mode)
    }

    /// Switches the open Markdown or HTML document between its rendering and
    /// its source. Nothing changes for any other file.
    pub fn set_doc_mode(&mut self, mode: DocMode) {
        if let Some(markup) = self.file.as_mut().and_then(|file| file.markup.as_mut()) {
            markup.mode = mode;
        }
    }

    /// The rendered view of the open Markdown or HTML file.
    pub fn rendered_view(&self) -> Option<&RenderedView> {
        self.file
            .as_ref()
            .and_then(|file| file.markup.as_ref())
            .map(|markup| &markup.view)
    }

    /// A dialog over the file view owns the keyboard: nothing in the file view
    /// acts on keys or links while it shows.
    pub fn set_modal_card(&mut self, open: bool) {
        self.modal_card = open;
    }

    /// The web link the user activated in the rendered view, if one waits for
    /// the pane's confirmation card.
    pub fn take_web_link_request(&mut self) -> Option<String> {
        self.web_link.take()
    }

    /// Why a link of the rendered view was not opened, if it waits to be shown.
    pub fn take_link_notice(&mut self) -> Option<String> {
        self.link_notice.take()
    }

    /// Acts on a link activated in the rendered view: a web link waits for the
    /// confirmation card, a relative one opens its file or reveals its folder
    /// under the guard of the root that owns the document, and anything else
    /// leaves a notice.
    fn follow_link(&mut self, link: LinkActivation) {
        match link {
            LinkActivation::Web(url) => self.web_link = Some(url),
            LinkActivation::Notice(message) => self.link_notice = Some(message),
            LinkActivation::File(target) => {
                let Some(file) = self.file.as_ref() else {
                    return;
                };
                let guard = file.owner.clone();
                let document = file.unsaved.path().to_path_buf();
                let fragment = target.fragment.clone().filter(|name| !name.is_empty());
                let (sender, result) = mpsc::sync_channel(1);
                let wake = self.wake.clone();
                let started = Pool::submit(&self.link_pool, 0, move || {
                    let resolution = resolve_file(&guard, &document, &target);
                    let outside = (resolution == Resolution::OutsideRoot)
                        .then(|| outside_file(&guard, &document, &target))
                        .flatten();
                    // The link may have been replaced by another one.
                    drop(sender.send((resolution, outside)));
                    wake.wake();
                });
                if started {
                    self.link_lookup = Some(LinkLookup {
                        serial: self.view_serial,
                        fragment,
                        result,
                    });
                } else {
                    self.link_notice = Some("The linked file could not be read.".to_owned());
                }
            }
        }
    }

    /// Whether a relative link is still being resolved.
    pub fn link_pending(&self) -> bool {
        self.link_lookup.is_some()
    }

    /// Acts on a resolved relative link, if its document is still shown.
    fn poll_link_lookup(&mut self) {
        let Some(lookup) = self.link_lookup.take() else {
            return;
        };
        if lookup.serial != self.view_serial {
            return;
        }
        let (resolution, outside) = match lookup.result.try_recv() {
            Ok(answer) => answer,
            Err(mpsc::TryRecvError::Empty) => {
                self.link_lookup = Some(lookup);
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => (Resolution::Unreadable, None),
        };
        match resolution {
            // A document kept open after the root changed: only what the
            // explorer shows is opened or revealed.
            Resolution::File(path) | Resolution::Folder(path)
                if self.is_retained()
                    && !self
                        .root
                        .as_ref()
                        .is_some_and(|root| path.starts_with(root)) =>
            {
                self.link_notice = Some(LINK_OUTSIDE_FOLDER.to_owned());
            }
            // Opened as by name: what the user declined stays closed.
            Resolution::File(path) if !self.can_write_path(&path) => {
                self.outside_link = Some((path, lookup.fragment));
            }
            Resolution::File(path) => {
                let anchor = lookup.fragment.map(|name| (path.clone(), name));
                self.open_preview(path);
                self.pending_anchor = anchor;
            }
            Resolution::Folder(path) => self.reveal_folder(&path),
            Resolution::OutsideRoot if outside.is_some() => {
                self.outside_link = outside.map(|path| (path, lookup.fragment));
            }
            Resolution::OutsideRoot => {
                self.link_notice =
                    Some("This link points outside the workspace and was not opened.".to_owned());
            }
            Resolution::Missing => {
                self.link_notice = Some("The linked file does not exist.".to_owned());
            }
            Resolution::Unreadable => {
                self.link_notice = Some("The linked file could not be read.".to_owned());
            }
        }
    }

    /// The existing file outside the workspace that a link names, with its
    /// fragment. The user is asked before it is read, unless an answer is known.
    pub(crate) fn take_outside_link(&mut self) -> Option<(PathBuf, Option<String>)> {
        self.outside_link.take()
    }

    /// Whether a link revealed a folder the explorer should show.
    pub fn take_reveal_request(&mut self) -> bool {
        std::mem::take(&mut self.reveal_requested)
    }

    /// Names what the file view shows: it changes when another file or a diff
    /// takes its place, or it is cleared.
    pub fn file_view_serial(&self) -> u64 {
        self.view_serial
    }

    /// Expands the folders above `folder` and selects it in the tree, which
    /// shows in place of the git view.
    fn reveal_folder(&mut self, folder: &Path) {
        let Some(root) = self.root.clone() else {
            return;
        };
        self.reveal_requested = true;
        self.source_control_open = false;
        self.source_control_pending = false;
        self.branches.close();
        let mut chain = Vec::new();
        let mut current = folder.parent();
        while let Some(dir) = current {
            if dir == root || !dir.starts_with(&root) {
                break;
            }
            chain.push(dir.to_path_buf());
            current = dir.parent();
        }
        for dir in chain.into_iter().rev() {
            let expanded = self
                .tree
                .as_ref()
                .is_some_and(|tree| tree.is_expanded(&dir));
            if !expanded {
                self.toggle_dir(dir);
            }
        }
        self.apply_selection_path(folder);
    }

    /// The edit text of the open document: LF line breaks, no byte-order mark.
    pub fn editor_text(&self) -> Option<&str> {
        self.file
            .as_ref()
            .and_then(|file| file.editing.as_ref())
            .map(|editing| editing.editor.text())
    }

    /// Whether the colors on screen belong to the current text.
    pub fn editor_highlight_is_current(&self) -> bool {
        self.file
            .as_ref()
            .and_then(|file| file.editing.as_ref())
            .is_none_or(|editing| editing.editor.highlight_is_current())
    }

    /// Replace where an editor paste reads the clipboard from. The default is
    /// the system clipboard.
    pub fn set_paste_source(
        &mut self,
        source: impl Fn() -> Option<String> + Send + Sync + 'static,
    ) {
        self.paste_source = Arc::new(source);
    }

    /// Hand the worker the bytes to write. The state machine already knows a
    /// save is under way.
    fn start_save(&mut self, overwrite: bool) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let queued = (|| {
            let path = file.refresher.current_path()?.to_path_buf();
            let editing = file.editing.as_mut()?;
            let document = Box::new(editing.editor.document().clone());
            file.next_save += 1;
            let id = file.next_save;
            let queued = file.worker.request(FileJob::Save {
                id,
                saver: FileSaver::new(file.owner.clone(), file.generation),
                path,
                document,
                expected: editing.version.clone(),
                overwrite,
            });
            if queued {
                file.save = Some(id);
            }
            Some(queued)
        })();
        if queued != Some(true) {
            let reason = "The save could not be started; try again in a moment.".to_owned();
            let effect = file.unsaved().save_finished(SaveOutcome::Failed(reason));
            self.apply_effect(effect);
        }
    }

    fn apply_saved(
        &mut self,
        id: u64,
        prepared: PreparedSave,
        result: Result<SavedFile, SaveError>,
        log: &mut DiagnosticLog,
    ) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if file.save != Some(id) {
            return;
        }
        file.save = None;
        let outcome = match result {
            Ok(saved) => {
                if let Some(editing) = file.editing.as_mut() {
                    editing.editor.document_mut().apply_saved(prepared);
                    editing.editor.refresh_modified();
                    editing.version = saved.version;
                }
                log.record(LogLevel::Info, "document saved");
                SaveOutcome::Saved {
                    still_dirty: file.is_dirty(),
                }
            }
            Err(SaveError::Conflict(
                DiskState::Changed | DiskState::Missing | DiskState::Unchanged,
            )) => {
                log.record(LogLevel::Info, "save refused: the file changed on disk");
                SaveOutcome::Conflict
            }
            Err(error) => {
                log.record(LogLevel::Warn, format!("save failed: {error}"));
                SaveOutcome::Failed(error.to_string())
            }
        };
        let effect = file.unsaved().save_finished(outcome);
        self.apply_effect(effect);
    }

    /// Drain background results and watcher events. The UI thread never reads a
    /// directory or a preview file itself.
    pub fn tick(&mut self, log: &mut DiagnosticLog) {
        self.file_ops.begin_frame();
        self.poll_watcher_install();
        self.retry_pending_tree_loads();
        self.poll_tree_results(log);
        self.poll_watch_events(log);
        if self
            .diff_dirty_at
            .is_some_and(|at| at.elapsed() >= DIFF_REREAD_DELAY)
        {
            self.refresh_diff();
        }
        let env = self.ops_env();
        self.file_ops.poll(env.as_ref());
        self.apply_file_op_effects(log);
        self.file_ops.resume_watches();
        self.drain_reload_queue();
        self.poll_preview_events(log);
        self.poll_preview_results(log);
        if self
            .file
            .as_ref()
            .is_some_and(|file| file.disk_check_wanted)
        {
            self.request_disk_check();
        }
        if let Some(editing) = self.file.as_mut().and_then(|file| file.editing.as_mut()) {
            editing.editor.poll();
        }
        if let Some(image) = self.preview.image.as_mut() {
            image.poll();
        }
        if let Some(file) = self.file.as_mut() {
            if let Some(media) = file.media.as_mut() {
                media.poll();
                if file.open_in_source {
                    if let Some(svg) = media.svg_mut() {
                        svg.set_mode(SvgMode::Source);
                        file.open_in_source = false;
                    }
                }
            }
        }
    }

    fn poll_watcher_install(&mut self) {
        while let Some(result) = self.watcher_installer.try_recv() {
            self.apply_watcher_result(result);
        }
    }

    fn apply_watcher_result(&mut self, result: WatcherResult) {
        if result.generation != self.generation {
            // A worker installed for an older root must not leak into the
            // current tree. Dropping it stops its watcher threads.
            return;
        }
        self.watcher_loading = false;
        match result.watcher {
            Ok(watcher) => {
                self.watcher = Some(Offloaded::new(watcher));
                self.watcher_error = None;
                // Catch a create/delete that raced the watcher installation.
                if let Some(root) = self.root.clone() {
                    self.queue_reload(root);
                }
            }
            Err(error) => {
                self.watcher = None;
                self.watcher_error = Some(error);
            }
        }
    }

    fn poll_tree_results(&mut self, log: &mut DiagnosticLog) {
        let mut count = 0;
        while count < MAX_TREE_RESULTS_PER_FRAME {
            let Some(result) = self.tree_worker.try_recv() else {
                break;
            };
            count += 1;
            let TreeResult { request, listing } = result;
            let listing = match listing {
                Ok(listing) => listing,
                Err(error) => DirListing::error_listing(
                    request.dir().to_path_buf(),
                    request.generation(),
                    error,
                ),
            };
            let dir = request.dir().to_path_buf();
            let expanded = self.pending_expand.iter().any(|path| path == &dir);
            // It may predate what was selected since, as an entry just moved
            // here; the listing to come says whether that is there.
            let outdated = self.reload_after.contains(&dir) || self.reload_queue.contains(&dir);
            let applied = {
                let Some(tree) = self.tree.as_mut() else {
                    continue;
                };
                let selected = tree.selection().map(Path::to_path_buf);
                match tree.finish_load(&request, listing) {
                    Ok(()) => {
                        if let Some(selected) = selected.filter(|_| outdated) {
                            tree.select(selected).ok();
                        }
                        if expanded {
                            tree.expand(&dir).ok();
                        }
                        true
                    }
                    Err(error) => {
                        log.record(
                            LogLevel::Warn,
                            format!(
                                "discarded stale tree load for {}: {error}",
                                request.dir().display()
                            ),
                        );
                        false
                    }
                }
            };
            if !applied {
                continue;
            }
            if expanded {
                self.pending_expand.retain(|path| path != &dir);
            }
            self.rows_dirty = true;
            self.note_root_loaded(&dir);
            if self.reload_after.remove(&dir) {
                self.queue_reload(dir);
            }
        }
    }

    fn note_root_loaded(&mut self, dir: &Path) {
        let is_root = self.root.as_deref() == Some(dir);
        if !is_root {
            return;
        }
        self.root_ready = true;
        if let Some((started, generation)) = self.switched_at {
            if generation == self.generation {
                self.switch_latency = Some(started.elapsed());
                self.switched_at = None;
            }
        }
    }

    fn poll_watch_events(&mut self, log: &mut DiagnosticLog) {
        let mut events = Vec::new();
        if let Some(watcher) = self.watcher.as_mut() {
            for _ in 0..MAX_WATCH_EVENTS_PER_FRAME {
                let Some(event) = watcher.poll() else {
                    break;
                };
                if event.is_current(self.generation) {
                    events.push(event);
                }
            }
        }
        if events.is_empty() {
            return;
        }
        self.fs_activity = true;
        let in_root = |path: &Path| {
            self.root
                .as_deref()
                .is_some_and(|root| path == root || path.starts_with(root))
        };
        if let Some(diff) = self
            .diff
            .as_ref()
            .filter(|diff| !diff.target().request.side.is_fixed())
        {
            // The file behind an open diff was written: read the diff again
            // once the writing has settled. External `.git` events refresh the
            // diff quietly via `git status` serial changes instead.
            let path = &diff.target().path;
            if events.iter().any(|event| {
                event.kind == WatchEventKind::Rescan
                    || event.path == *path
                    || event.old_path.as_ref() == Some(path)
            }) {
                self.diff_dirty_at.get_or_insert_with(Instant::now);
            }
        }
        let tree_events: Vec<WatchEvent> = events
            .into_iter()
            .filter(|event| {
                event.kind == WatchEventKind::Rescan
                    || (in_root(&event.path) && event.old_path.as_deref().is_none_or(in_root))
            })
            .collect();
        if !tree_events.is_empty() {
            self.apply_tree_events(tree_events, log);
        }
    }

    /// Applies typed filesystem events to the tree and reloads what they touch.
    fn apply_tree_events(&mut self, events: Vec<WatchEvent>, log: &mut DiagnosticLog) {
        let reload_dirs = {
            let Some(tree) = self.tree.as_mut() else {
                return;
            };
            match tree.apply_watch_events(&events) {
                Ok(update) => {
                    if !update.is_empty() {
                        self.rows_dirty = true;
                    }
                    update.reload_dirs
                }
                Err(error) => {
                    log.record(
                        LogLevel::Warn,
                        format!("filesystem update rejected: {error}"),
                    );
                    Vec::new()
                }
            }
        };
        let mut queued: BTreeSet<PathBuf> = self.reload_queue.iter().cloned().collect();
        for dir in reload_dirs {
            if queued.insert(dir.clone()) {
                self.reload_queue.push_back(dir);
            }
        }
    }

    fn poll_preview_events(&mut self, log: &mut DiagnosticLog) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let mut changed = false;
        // The refresher looks for a lost watch again once a second, when it
        // is polled: nothing else makes a frame for that deadline.
        if file.refresher.current_path().is_some() && file.refresher.watched_directory().is_none() {
            self.wake.wake_after(Duration::from_secs(1));
        }
        while let Some(event) = file.refresher.poll_event() {
            if file.refresher.current_selection() != Some(event.selection) {
                log.record(LogLevel::Info, "discarded stale preview change event");
                continue;
            }
            changed = true;
        }
        if !changed {
            return;
        }
        if file.is_dirty() {
            // The edits stay; find out whether the disk still matches them.
            self.request_disk_check();
            return;
        }
        if file.editing.is_none() {
            if let Some(media) = file.media.as_mut() {
                media.refresh();
            }
        }
        if !file.loads_text() {
            return;
        }
        let Some(token) = file.refresher.current_selection() else {
            return;
        };
        let loader = file.refresher.loader().clone();
        if let Some(path) = self.preview.path.clone() {
            self.request_preview(path, token, loader);
        }
    }

    fn poll_preview_results(&mut self, log: &mut DiagnosticLog) {
        let mut count = 0;
        while count < MAX_PREVIEW_RESULTS_PER_FRAME {
            let Some(event) = self.file.as_ref().and_then(|file| file.worker.try_recv()) else {
                break;
            };
            count += 1;
            match event {
                FileEvent::Loaded {
                    request,
                    token,
                    loaded,
                } => self.apply_loaded(request, token, *loaded, log),
                FileEvent::Saved {
                    id,
                    prepared,
                    result,
                } => self.apply_saved(id, prepared, result, log),
                FileEvent::DiskUnchanged { token } => self.apply_disk_unchanged(token),
                FileEvent::DiskChanged {
                    token,
                    based_on,
                    version,
                } => self.apply_disk_changed(token, &based_on, version),
                FileEvent::DiskGone { token, based_on } => {
                    self.apply_disk_gone(token, &based_on);
                }
            }
        }
    }

    /// The session if `token` is its current selection and `based_on` still is
    /// the version its edits started from: a disk check about anything older
    /// says nothing about the document now.
    fn session_for_disk_result(
        &mut self,
        token: PreviewSelection,
        based_on: Option<&FileVersion>,
    ) -> Option<&mut FileSession> {
        let file = self.file.as_mut()?;
        if file.refresher.current_selection() != Some(token) {
            return None;
        }
        if let Some(based_on) = based_on {
            let current = file.editing.as_ref()?;
            if !current.version.same_content(based_on) {
                return None;
            }
        }
        Some(file)
    }

    fn apply_disk_unchanged(&mut self, token: PreviewSelection) {
        if let Some(file) = self.session_for_disk_result(token, None) {
            file.unsaved().disk_matches();
        }
    }

    fn apply_disk_changed(
        &mut self,
        token: PreviewSelection,
        based_on: &FileVersion,
        version: Option<FileVersion>,
    ) {
        let effect = match self.session_for_disk_result(token, Some(based_on)) {
            Some(file) => file.unsaved().disk_changed(version),
            None => Effect::None,
        };
        self.apply_effect(effect);
    }

    fn apply_disk_gone(&mut self, token: PreviewSelection, based_on: &FileVersion) {
        let effect = match self.session_for_disk_result(token, Some(based_on)) {
            Some(file) => file.unsaved().file_deleted(),
            None => Effect::None,
        };
        self.apply_effect(effect);
    }

    fn apply_loaded(
        &mut self,
        request: u64,
        token: PreviewSelection,
        loaded: LoadedFile,
        log: &mut DiagnosticLog,
    ) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if file.refresher.current_selection() != Some(token) {
            log.record(LogLevel::Info, "discarded stale preview result");
            return;
        }
        if request < self.preview.last_applied {
            return;
        }
        self.preview.last_applied = request;
        self.preview.loading = self
            .preview
            .pending_request
            .is_some_and(|pending| pending > request);
        self.preview.error = None;
        if file.is_dirty() {
            // Edits are never replaced by a read, and the read says nothing
            // about whether the disk still matches them: typing began after it
            // was asked for.
            self.request_disk_check();
            return;
        }
        let LoadedFile { display, text } = loaded;
        match text {
            Some(text) => {
                file.read_only_text = !text.writable;
                match (text.document, file.editing.as_mut()) {
                    (Some(_), Some(editing)) if editing.version.same_content(&text.version) => {
                        // The file is what the editor already shows, as after
                        // this view's own save.
                        editing.version = text.version;
                    }
                    (Some(document), _) => {
                        let path = file
                            .refresher
                            .current_path()
                            .map(Path::to_path_buf)
                            .unwrap_or_default();
                        file.editing = Some(Editing {
                            editor: EditorView::new(document, path, display.lines.clone()),
                            version: text.version,
                        });
                    }
                    (None, _) => file.editing = None,
                }
            }
            None => {
                file.read_only_text = false;
                file.editing = None;
            }
        }
        // A clean document has nothing a disk change could endanger.
        file.unsaved().discarded();
        if let Some(markup) = file.markup.as_mut() {
            markup.read_only_fed = false;
        }
        self.preview.document = Some(display);
    }

    fn ensure_rows(&mut self) {
        if !self.rows_dirty {
            return;
        }
        self.rows = self.tree.as_ref().map(TreeModel::rows).unwrap_or_default();
        self.row_icons = self
            .rows
            .iter()
            .map(|row| explorer_icons::resolve(&row.name, row.kind, row.expanded))
            .collect();
        self.rows_dirty = false;
        self.row_rebuilds = self.row_rebuilds.saturating_add(1);
    }

    /// Move the visible selection by `delta` without opening a preview.
    ///
    /// Visible selection flags are updated in place; the full row list is only
    /// rebuilt when the tree structure changes.
    pub fn move_selection(&mut self, delta: isize) {
        self.ensure_rows();
        if self.rows.is_empty() {
            return;
        }
        let current = self
            .tree
            .as_ref()
            .and_then(TreeModel::selection)
            .and_then(|path| row_index(&self.rows, path));
        let len = self.rows.len() as isize;
        let next = match current {
            Some(index) => (index as isize + delta).clamp(0, len - 1),
            None if delta < 0 => len - 1,
            None => 0,
        } as usize;
        let path = self.rows[next].path.clone();
        self.apply_selection_path(&path);
    }

    pub fn tree_ui(&mut self, ui: &mut Ui, log: &mut DiagnosticLog, layout: &theme::Layout) {
        self.ensure_rows();
        // Reloads still to start go on next frame; while the worker is
        // behind, its next result wakes the window.
        if self.has_pending_reloads() && self.pending_tree_loads.is_empty() {
            ui.ctx().request_repaint();
        }
        self.explorer_card(ui, log, layout);
    }

    /// Select the native-backdrop Explorer tint for the next paint.
    pub fn set_native_backdrop_applied(&mut self, applied: bool) {
        self.native_backdrop_applied = applied;
    }

    /// Replace the read-only git chrome. Leaving a repository returns to the file tree.
    pub fn apply_git_chrome(&mut self, chrome: ExplorerGitChrome) {
        if !chrome.header.show_icon {
            self.source_control_open = false;
            self.branches.close();
            self.discards.cancel();
        } else if std::mem::take(&mut self.source_control_pending) {
            self.source_control_open = true;
            self.source_control_opened = true;
        }
        self.git_header = chrome.header;
        self.git_status = chrome.status;
        self.git_status_failed = chrome.failed;
        self.git_status_loading = chrome.loading;
        self.refresh_discard_rows();
        self.history.note_status(chrome.serial);
        self.follow_status_with_diff(chrome.serial);
    }

    /// The rows Undo sees, from the status the git view lists.
    fn refresh_discard_rows(&mut self) {
        self.discard_rows = match (&self.git_status, self.discard_ready) {
            (Some(status), true) => RowView::rows_of(status, &self.submodules),
            _ => Vec::new(),
        };
        self.discards.set_rows(&self.discard_rows);
    }

    /// The absolute paths of the working tree's submodules, which offer no
    /// Undo in "Changes". Set before the status they belong to.
    pub fn set_submodules(&mut self, submodules: std::collections::BTreeSet<PathBuf>) {
        if self.submodules != submodules {
            self.submodules = submodules;
            self.refresh_discard_rows();
        }
    }

    /// Undo in the git view, driven by the workbench.
    pub fn discards_mut(&mut self) -> &mut Discards {
        &mut self.discards
    }

    /// Undo in the git view.
    pub const fn discards(&self) -> &Discards {
        &self.discards
    }

    /// The ids of the discard controls.
    pub fn discard_ids(&self) -> DiscardIds {
        DiscardIds::new(self.ui_scope)
    }

    /// Offer Undo, or stop offering it: `place` is the top level of the working
    /// tree and the explorer root relative to it (empty when they are the
    /// same), or `None` when that cannot be told.
    pub fn set_discard_root(&mut self, place: Option<(&Path, PathBuf)>) {
        let ready = place.is_some();
        if let Some((toplevel, root)) = place {
            self.discards.set_toplevel(toplevel);
            self.discards.set_root(root);
        }
        if ready != self.discard_ready {
            self.discard_ready = ready;
            self.refresh_discard_rows();
        }
    }

    /// Whether Undo is offered.
    pub const fn discards_ready(&self) -> bool {
        self.discard_ready
    }

    /// The rows Undo sees.
    pub fn discard_rows(&self) -> &[RowView] {
        &self.discard_rows
    }

    /// What really writes for the tab now, whatever root it was started under:
    /// while a branch write runs (or is asked for) or a discard does, nothing
    /// else starts. The discard of this root counts too, also between two of
    /// its steps.
    pub fn set_write_busy(&mut self, branch_running: bool, discard_running: bool) {
        let own = self.discards.is_busy();
        self.write_busy = branch_running || (discard_running && !own);
        self.discards.set_busy_elsewhere(self.write_busy);
        self.branches.set_shared_busy(own || discard_running);
    }

    /// The trash this root's operations use and the question whether it can
    /// take a file, for the removal of untracked files.
    pub fn untracked_remover(&self) -> Option<crate::discard_support::Remover> {
        use crate::explorer_file_ops::{delete_path_permanently, trash_path, RemovedOne};
        use crate::git_discard_view::{Mode, UntrackedOutcome};
        let env = self.ops_env()?;
        let rules = self.file_ops.name_rules();
        let trash = self.file_ops.trash_fn();
        Some(Arc::new(move |path: &Path, mode: Mode| {
            let removed = match mode {
                Mode::Trash => trash_path(&env, rules, &trash, path),
                Mode::Permanent => delete_path_permanently(&env, path),
            };
            match removed {
                RemovedOne::Trashed => UntrackedOutcome::Trashed,
                RemovedOne::Deleted => UntrackedOutcome::Deleted,
                RemovedOne::TrashUnavailable => UntrackedOutcome::TrashUnavailable,
                RemovedOne::NotPlain => {
                    UntrackedOutcome::Skipped(crate::worktree::SkipReason::NotPlainFile)
                }
                RemovedOne::Failed(reason) => UntrackedOutcome::Failed(reason),
            }
        }))
    }

    /// Whether the trash can take a file, as this root's operations ask it.
    pub fn trash_probe(&self) -> crate::discard_support::TrashProbe {
        let usability = self.file_ops.trash_usability_fn();
        Arc::new(move |path: &Path| {
            !matches!(
                usability(path),
                made_platform::trash::TrashUsability::Unavailable
            )
        })
    }

    /// Paint the Undo all dialog over `body` and apply what the user chose.
    /// Returns whether it was painted.
    pub fn discard_dialog_ui(
        &mut self,
        ui: &mut Ui,
        body: egui::Rect,
        layout: &theme::Layout,
    ) -> bool {
        if !self.discards.dialog_open() {
            return false;
        }
        let ids = self.discard_ids();
        let painted = self.discards.dialog_ui(ui, body, layout, &ids);
        match painted.choice {
            Some(git_discard_view::DialogChoice::UndoAll) => {
                self.discards.confirm_undo_all();
            }
            Some(git_discard_view::DialogChoice::Cancel) => self.discards.cancel_undo_all(),
            None => {}
        }
        true
    }

    /// An open diff follows the status: a change that is gone from it means `No
    /// changes`, a change whose own entry differs from the last look (it moved
    /// section, became a rename, was deleted) is read again with the
    /// out-of-date banner, and every finished status read re-reads it silently.
    fn follow_status_with_diff(&mut self, serial: u64) {
        let seen = std::mem::replace(&mut self.status_serial, serial);
        let (Some(diff), Some(status)) = (self.diff.as_mut(), self.git_status.as_ref()) else {
            return;
        };
        let target = diff.target();
        let Some(title) = diff_group_title(target.request.side) else {
            // A file of a commit is no row of the status: only its comparison
            // with the working tree can change, and only by content.
            if serial != seen
                && !target.request.side.is_fixed()
                && !matches!(diff.body(), DiffBody::Loading)
            {
                self.ask_for_diff();
            }
            return;
        };
        let entry = status
            .groups
            .iter()
            .filter(|group| group.title == title)
            .flat_map(|group| group.rows.iter())
            .find(|row| row.path == target.path)
            .map(|row| (row.kind, row.original_relative.clone()));
        let Some(entry) = entry else {
            if !matches!(diff.body(), DiffBody::Ready(read) if read.content == crate::worktree::DiffContent::NoChanges)
            {
                diff.show_no_changes();
            }
            self.pending_diff = None;
            self.diff_dirty_at = None;
            return;
        };
        let known = self.diff_entry.replace(entry.clone());
        // The first look only learns what the entry is.
        if known.is_some_and(|known| known != entry) {
            self.refresh_diff();
        } else if serial != seen {
            // Any finished status read may stand for a change that is only in
            // the index: read again, with no out-of-date banner. A diff that
            // comes out the same keeps what is shown.
            if self
                .diff
                .as_ref()
                .is_some_and(|diff| !matches!(diff.body(), DiffBody::Loading))
            {
                self.ask_for_diff();
            }
        }
    }

    /// Read the open diff again, keeping what it shows until the answer comes.
    fn refresh_diff(&mut self) {
        self.diff_dirty_at = None;
        if let Some(diff) = self.diff.as_mut() {
            diff.begin_refresh();
        }
        self.ask_for_diff();
    }

    /// Ask for the open diff to be read: now, or once the read in flight has
    /// answered, so reads never supersede each other before any answers.
    fn ask_for_diff(&mut self) {
        let Some(diff) = self.diff.as_ref() else {
            return;
        };
        if self.diff_in_flight {
            self.diff_reread = true;
        } else {
            self.pending_diff = Some(diff.target().request.clone());
        }
    }

    /// Whether the source-control view is showing. Per workspace, in memory.
    pub fn source_control_open(&self) -> bool {
        self.source_control_open && self.git_header.show_icon
    }

    /// What the sync coordinator says of this tab, with whether another tab's
    /// sync operation, branch write or discard of the repository runs. Set by the workbench each frame.
    pub fn set_sync_state(&mut self, state: SyncTabState, busy_elsewhere: bool) {
        self.sync.set_state(state, busy_elsewhere);
    }

    /// What the user asked of the sync coordinator since the last call.
    pub fn take_sync_requests(&mut self) -> Vec<SyncRequest> {
        self.sync.take_requests()
    }

    /// The ids of the sync controls.
    pub fn sync_ids(&self) -> SyncIds {
        SyncIds::new(self.ui_scope)
    }

    /// Whether the git view shows, or returns when the repository is read.
    pub(crate) fn wants_source_control(&self) -> bool {
        self.source_control_open || self.source_control_pending
    }

    /// Show the git view as soon as the root is known to be a git worktree.
    pub(crate) fn restore_source_control(&mut self) {
        self.source_control_pending = true;
    }

    /// Take the "user just opened source control" edge so the workbench can refresh.
    pub fn take_source_control_opened(&mut self) -> bool {
        std::mem::take(&mut self.source_control_opened)
    }

    /// Take filesystem activity observed since the last poll.
    pub fn take_fs_activity(&mut self) -> bool {
        std::mem::take(&mut self.fs_activity)
    }

    /// Selected preview path, including loading and guarded error states.
    pub fn preview_path(&self) -> Option<&Path> {
        match self.diff.as_ref() {
            Some(diff) => Some(diff.target().path.as_path()),
            None => self.preview.path.as_deref(),
        }
    }

    /// The path of the file in the file view, or the name of an image there that
    /// is no file.
    pub(crate) fn opened_path(&self) -> Option<&Path> {
        self.preview_path().filter(|_| self.diff.is_none())
    }

    /// Paint the read-only file surface independently of the explorer.
    pub fn preview_ui(
        &mut self,
        ui: &mut Ui,
        log: &mut DiagnosticLog,
        layout: &theme::Layout,
    ) -> PreviewUiAction {
        self.preview_card(ui, log, layout)
    }

    fn explorer_card(&mut self, ui: &mut Ui, log: &mut DiagnosticLog, layout: &theme::Layout) {
        let card_width = ui.available_width();
        let git_open = self.source_control_open();
        let env = self.ops_env();
        let session = self.file.as_ref();
        let loses_unsaved = |path: &Path| session_loses_edits(session, path);
        let root_path = self.root.clone();
        let show_icon = self.git_header.show_icon;
        let root_name = if git_open {
            None
        } else {
            self.root.as_ref().map(|root| {
                let full = root.display().to_string();
                let name = root
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| full.clone());
                (name, full)
            })
        };
        let tooltip = source_control_tooltip(self.git_status.as_ref());
        let rings = source_control_rings(self.git_status.as_ref());
        let carets = crate::git_sync_view::carets(self.git_status.as_ref());
        let writes_running =
            self.write_busy || self.discards.is_busy() || self.branches.is_running();
        let sync_view = git_open
            .then(|| {
                self.sync.card_view(
                    self.root.as_deref(),
                    self.git_status.as_ref(),
                    self.git_header.branch.as_deref(),
                    writes_running,
                )
            })
            .flatten();
        let scroll_to_selection = std::mem::take(&mut self.scroll_to_selection);
        let files = self.git_status.as_ref().map(file_status_marks);
        let mut result = {
            let tree = if let Some(error) = self.root_error.as_ref() {
                ExplorerTreeBody::Error(error.clone())
            } else if self.rows.is_empty() && !self.file_ops.is_creating() {
                if self
                    .tree
                    .as_ref()
                    .is_some_and(|tree| tree.loading_dirs().next().is_some())
                {
                    ExplorerTreeBody::Loading
                } else {
                    ExplorerTreeBody::Empty
                }
            } else {
                ExplorerTreeBody::Rows(&LocalRows {
                    rows: &self.rows,
                    icons: &self.row_icons,
                    folders: self.git_status.as_ref().map(|status| &status.folders),
                    files: files.as_ref(),
                })
            };
            let git = git_open.then(|| {
                local_git_body(
                    self.git_status.as_ref(),
                    self.git_selected.as_deref(),
                    self.git_status_failed,
                    self.discard_rows.len(),
                )
            });
            let discard_notice = if git_open && self.discard_ready {
                let rows = &self.discard_rows;
                self.discards
                    .surface(&|row| rows.iter().any(|candidate| candidate.row_ref() == *row))
                    .notice
            } else {
                None
            };
            if git_open && self.discard_ready {
                let unsaved = self
                    .file
                    .as_ref()
                    .filter(|file| file.is_dirty())
                    .map(|file| file.unsaved.path().to_path_buf())
                    .into_iter()
                    .collect();
                self.discards.set_unsaved(unsaved);
            }
            let view = ExplorerCardView {
                git_open,
                show_icon,
                root_name,
                git_header: git_open.then_some(&self.git_header),
                source_control_tooltip: tooltip,
                source_control_rings: rings,
                sync_carets: carets,
                sync: sync_view.clone(),
                // Without a listing to keep, the tree itself says why.
                root_unavailable: self
                    .root_unavailable
                    .clone()
                    .filter(|_| self.root_error.is_none()),
                tree,
                git,
                scroll_to_selection,
                retry_available: true,
                branch_ids: git_open.then(|| BranchIds::new(self.ui_scope)),
                branch_notice: self.branches.notice().map(str::to_owned),
                discard_notice,
                peek: self.peek_info.as_ref(),
                worktree_notice: self.worktree_notice.as_deref(),
                session_root: self.session_root.as_deref().or(self.root.as_deref()),
                viewed_root: self.root.as_deref(),
            };
            let mut discard = (git_open && self.discard_ready).then(|| DiscardFrame {
                state: &mut self.discards,
                rows: &self.discard_rows,
                ids: DiscardIds::new(self.ui_scope),
                gate_busy: self.write_busy,
            });
            // Files only: the git view offers no file operations.
            let mut frame = root_path
                .as_deref()
                .filter(|_| !git_open && self.root_error.is_none())
                .map(|root| OpsFrame {
                    ops: &mut self.file_ops,
                    env: env.as_ref(),
                    rows: &self.rows,
                    root,
                    loses_unsaved: &loses_unsaved,
                    selection: self.tree.as_ref().and_then(TreeModel::selection),
                    scope: self.ui_scope,
                });
            let result = explorer_card_ui(
                ui,
                &view,
                self.ui_scope,
                self.native_backdrop_applied,
                layout,
                frame.as_mut(),
                GitFrame {
                    discard: discard.as_mut(),
                    history: Some(&mut self.history),
                },
                Some(&mut self.worktree_section),
            );
            if let Some(frame) = frame.as_mut() {
                frame.overlays_ui(ui.ctx());
            }
            result
        };
        if git_open {
            self.file_ops.close_transient();
        }
        if result.branch_notice_dismissed {
            self.branches.dismiss_notice();
        }
        if result.discard_notice_dismissed {
            self.discards.dismiss_result();
        }
        if result.worktree_notice_dismissed {
            self.worktree_notice = None;
        }
        if let Some(pick) = result.worktree_pick.take() {
            self.pending_worktree_pick = Some(pick);
        }
        if result.return_to_session {
            self.pending_return_to_session = true;
        }
        if result.set_terminal_folder {
            let viewed = self.peek_info.as_ref().map(|peek| peek.viewed_path.clone());
            self.file_ops.choose_terminal_folder(viewed);
        }
        let asked = std::mem::take(&mut result.sync);
        if !asked.is_empty() {
            // The workbench takes the requests on its next pass.
            ui.ctx().request_repaint();
        }
        for request in asked {
            self.sync.push(request);
        }
        if let Some(open) = result.sync_menu.take() {
            self.sync.open_menu(open);
        }
        match sync_view.as_ref() {
            Some(card) => self
                .sync
                .menu_ui(ui.ctx(), &SyncIds::new(self.ui_scope), card),
            None => self.sync.close_menu(),
        }
        match result.head.filter(|_| git_open) {
            Some(head) => {
                if head.activated {
                    let pointer = ui.input(|input| input.pointer.any_click());
                    self.branches.toggle_from(pointer);
                }
                if self.branches.is_open() {
                    let ids = BranchIds::new(self.ui_scope);
                    let width = (card_width - 16.0).clamp(180.0, 320.0);
                    self.branches.popup_ui(ui.ctx(), &ids, head.rect, width);
                }
            }
            None => self.branches.close(),
        }
        self.apply_explorer_card_result(result);
        self.apply_file_op_effects(log);
    }

    fn apply_explorer_card_result(&mut self, result: ExplorerCardResult) {
        if let Some(switch) = result.switch {
            match switch {
                ExplorerViewKind::Files => {
                    self.source_control_open = false;
                    self.branches.close();
                    self.discards.cancel();
                }
                ExplorerViewKind::Git => {
                    self.source_control_open = true;
                    self.source_control_opened = true;
                }
            }
        }
        if result.retry {
            self.retry();
        }
        if let Some(action) = result.row {
            match action {
                ExplorerRowAction::Click(index) => {
                    if let Some(row) = self.rows.get(index).cloned() {
                        self.select_row_click(&row);
                        // Pointer selection must not recenter the tree; only
                        // keyboard/programmatic movement reveals the row.
                        self.scroll_to_selection = false;
                    }
                }
                ExplorerRowAction::Select(index) => {
                    if let Some(path) = self.rows.get(index).map(|row| row.path.clone()) {
                        self.apply_selection_path(&path);
                    }
                }
                ExplorerRowAction::Mark(index) => {
                    if let Some(path) = self.rows.get(index).map(|row| row.path.clone()) {
                        self.apply_selection_path(&path);
                        self.scroll_to_selection = false;
                    }
                }
                ExplorerRowAction::Toggle(index) => {
                    if let Some(row) = self.rows.get(index).cloned() {
                        self.apply_selection_path(&row.path);
                        self.toggle_dir(row.path.clone());
                        self.rows_dirty = true;
                    }
                }
                ExplorerRowAction::Activate(index) => {
                    if let Some(row) = self.rows.get(index).cloned() {
                        self.activate_row(&row);
                    }
                }
            }
        }
        if let Some(open) = &result.commit_file {
            self.open_commit_file(open);
        }
        if let Some((group_index, row_index)) = result.git_row {
            if let Some(row) = self
                .git_status
                .as_ref()
                .and_then(|status| status.groups.get(group_index))
                .and_then(|group| group.rows.get(row_index))
                .cloned()
            {
                self.git_selected = Some(row.path.clone());
                let title = self
                    .git_status
                    .as_ref()
                    .and_then(|status| status.groups.get(group_index))
                    .map_or("", |group| group.title);
                self.open_git_change(title, &row);
            }
        }
    }

    fn preview_card(
        &mut self,
        ui: &mut Ui,
        log: &mut DiagnosticLog,
        layout: &theme::Layout,
    ) -> PreviewUiAction {
        if std::mem::take(&mut self.close_ready) {
            // The user closed the file view and nothing stood in the way.
            self.clear_preview();
            return PreviewUiAction::Close;
        }
        if self.diff.is_some() {
            return self.diff_card(ui, log, layout);
        }
        if self.preview.path.is_none() {
            // No default preview placeholder: the terminal owns the left pane
            // until the user opens a real file.
            return PreviewUiAction::None;
        }
        let path = self.preview.path.as_ref().expect("preview path checked");
        let full = path.display().to_string();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| full.clone());
        let focus_pending = self.preview_focus_pending;
        let ids = FileViewIds {
            base: PreviewCardIds {
                focus: self.preview_focus_id(),
                close: self.preview_action_id(PreviewAction::Close),
                refresh: self.preview_action_id(PreviewAction::Refresh),
            },
            save: self.preview_action_id(PreviewAction::Save),
            unsaved: self.unsaved_indicator_id(),
            editor: self.editor_id(),
        };
        if std::mem::take(&mut self.editor_focus_pending)
            && self
                .file
                .as_ref()
                .is_some_and(|file| file.editing.is_some())
        {
            ui.ctx()
                .memory_mut(|memory| memory.request_focus(ids.editor));
        }
        let paste_source = Arc::clone(&self.paste_source);
        let paste = move || paste_source();
        if let Some(file) = self.file.as_mut() {
            file.sync_svg();
            file.sync_markup(self.preview.document.as_ref());
        }
        self.poll_link_lookup();
        if let Some((path, name)) = self.pending_anchor.clone() {
            let ready = self.file.as_mut().is_some_and(|file| {
                file.unsaved.path() == path.as_path()
                    && file
                        .markup
                        .as_mut()
                        .is_some_and(|markup| markup.scroll_when_ready(&name))
            });
            if ready {
                self.pending_anchor = None;
            }
        }
        let mut read_only_line = None;
        if let Some((path, line)) = self.pending_line.clone() {
            let ready = self.file.as_mut().is_some_and(|file| {
                let editing = file
                    .editing
                    .as_mut()
                    .filter(|_| file.unsaved.path() == path.as_path());
                editing
                    .map(|editing| editing.editor.go_to_line(line))
                    .is_some()
            });
            if ready {
                self.pending_line = None;
                self.set_doc_mode(DocMode::Source);
            } else if self.preview.document.is_some()
                && self.file.as_ref().is_some_and(|file| {
                    file.unsaved.path() == path.as_path() && file.editing.is_none()
                })
            {
                self.pending_line = None;
                self.set_doc_mode(DocMode::Source);
                read_only_line = Some(line);
            }
        }
        let mut link_out = None;
        let (editor, file_size, read_only_label, interactive, notice, media, markup) =
            match self.file.as_mut() {
                Some(file) => {
                    let interactive = !file.unsaved.blocks_input() && !self.modal_card;
                    let read_only = file.read_only_text;
                    let notice = file.unsaved.notice();
                    let media = file.media.as_mut();
                    let markup = file.markup.as_mut().map(|markup| MarkupParts {
                        view: &mut markup.view,
                        mode: &mut markup.mode,
                        link: &mut link_out,
                        raw: None,
                    });
                    match file.editing.as_mut() {
                        Some(editing) => (
                            Some(&mut editing.editor),
                            Some(editing.version.size()),
                            false,
                            interactive,
                            notice,
                            media,
                            markup,
                        ),
                        None => (None, None, read_only, interactive, notice, media, markup),
                    }
                }
                None => {
                    let image = self.preview.image.as_mut();
                    (None, None, false, true, None, image, None)
                }
            };
        let result = file_view_card_ui(
            ui,
            FileViewCard {
                base: PreviewCardState {
                    path_name: Some(&name),
                    path_full: Some(&full),
                    document: self.preview.document.as_ref(),
                    loading: self.preview.loading,
                    error: self.preview.error.as_deref(),
                    focus_pending,
                },
                ids,
                editor,
                file_size,
                read_only_label,
                interactive,
                read_only_line,
                paste: &paste,
                notice,
                media,
                markup,
            },
            layout,
        );
        if let Some(link) = link_out {
            self.follow_link(link);
        }
        self.preview_focus_pending = false;
        self.editor_focused = ui.ctx().memory(|memory| memory.has_focus(ids.editor));
        if result.copy_path {
            // The document's own path, which is where it saves, even when the
            // explorer has moved on to another root.
            let copied = self
                .file
                .as_ref()
                .map_or(full, |file| file.unsaved.path().display().to_string());
            ui.ctx().copy_text(sanitize_display(&copied, 4096));
            log.record(LogLevel::Info, "preview path copied");
        }
        if let Some(action) = result.notice_action {
            self.answer_notice(action);
        }
        if result.save {
            self.request_save();
        }
        if result.refresh {
            self.request_intent(Intent::Refresh);
        }
        if result.surface == PreviewUiAction::Close {
            self.request_intent(Intent::Close);
        }
        if std::mem::take(&mut self.close_ready) {
            self.clear_preview();
            return PreviewUiAction::Close;
        }
        PreviewUiAction::None
    }
}

impl ExplorerPane {
    /// The diff arm of the left surface: the diff card in place of a file.
    fn diff_card(
        &mut self,
        ui: &mut Ui,
        log: &mut DiagnosticLog,
        layout: &theme::Layout,
    ) -> PreviewUiAction {
        let ids = DiffIds {
            focus: self.preview_focus_id(),
            close: self.diff_action_id(DiffAction::Close),
            copy: self.diff_action_id(DiffAction::CopyPath),
            unified: self.diff_action_id(DiffAction::Unified),
            side_by_side: self.diff_action_id(DiffAction::SideBySide),
            open_file: self.diff_action_id(DiffAction::OpenFile),
        };
        let scope = self.ui_scope.with("diff");
        let focus_pending = self.preview_focus_pending;
        let in_view = ui.ctx().memory(|memory| memory.has_focus(ids.focus));
        let mut result = crate::diff_view::DiffCardResult::default();
        let mut refresh = false;
        for action in take_shortcut_actions(ui.ctx(), in_view) {
            match action {
                PreviewAction::Refresh => refresh = true,
                PreviewAction::CopyPath => result.copy_path = true,
                PreviewAction::Close => result.close = true,
                PreviewAction::Save => {}
            }
        }
        let Some(view) = self.diff.as_mut() else {
            return PreviewUiAction::None;
        };
        let painted = diff_card_ui(
            ui,
            DiffCard {
                view,
                ids,
                focus_pending,
                scope,
            },
            layout,
        );
        self.preview_focus_pending = false;
        let path = self
            .diff
            .as_ref()
            .map(|diff| diff.target().path.clone())
            .unwrap_or_default();
        if result.copy_path || painted.copy_path {
            ui.ctx()
                .copy_text(sanitize_display(&path.display().to_string(), 4096));
            log.record(LogLevel::Info, "diff path copied");
        }
        if refresh {
            // Committed content has nothing newer to show; only a failed read
            // of it is worth another.
            if let Some(diff) = self.diff.as_mut().filter(|diff| {
                !diff.target().request.side.is_fixed()
                    || matches!(diff.body(), DiffBody::Unavailable(_))
            }) {
                diff.begin_refresh();
                self.pending_diff = Some(diff.target().request.clone());
            }
        }
        if let Some(target) = painted.mode.and_then(|mode| {
            let diff = self.diff.as_ref()?;
            diff.target().in_mode(mode)
        }) {
            self.start_diff(target);
            ui.ctx().request_repaint();
            return PreviewUiAction::None;
        }
        if painted.open_file {
            self.open_preview(path);
        } else if result.close || painted.close {
            self.request_intent(Intent::Close);
        }
        if std::mem::take(&mut self.close_ready) {
            self.clear_preview();
            return PreviewUiAction::Close;
        }
        PreviewUiAction::None
    }
}

struct LocalRows<'a> {
    rows: &'a [TreeRow],
    icons: &'a [Option<explorer_icons::IconId>],
    folders: Option<&'a BTreeMap<PathBuf, FolderMark>>,
    files: Option<&'a BTreeMap<PathBuf, FolderMark>>,
}

impl ExplorerRowSource for LocalRows<'_> {
    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn row(&self, index: usize) -> ExplorerRowView<'_> {
        let row = &self.rows[index];
        let mark = match row.kind {
            EntryKind::Directory => self
                .folders
                .and_then(|folders| folders.get(&row.path))
                .map(RowMark::Local),
            EntryKind::File => self
                .files
                .and_then(|files| files.get(&row.path))
                .map(RowMark::Local),
            _ => None,
        };
        ExplorerRowView {
            name: Cow::Borrowed(&row.name),
            depth: row.depth,
            kind: row.kind,
            expanded: row.expanded,
            selected: row.selected,
            error: row.error.as_deref(),
            tooltip: RowTooltip::Path(&row.path),
            mark,
            icon: self.icons.get(index).copied().flatten(),
        }
    }

    fn selected_index(&self) -> Option<usize> {
        self.rows.iter().position(|row| row.selected)
    }
}

/// The git view section a diff's side is listed under.
fn diff_group_title(side: DiffSide) -> Option<&'static str> {
    match side {
        DiffSide::Staged => Some(GROUP_STAGED),
        DiffSide::WorkingTree => Some(GROUP_CHANGES),
        DiffSide::Untracked => Some(GROUP_UNTRACKED),
        DiffSide::CommitChange { .. }
        | DiffSide::CommitContent { .. }
        | DiffSide::CommitToWorkingTree { .. } => None,
    }
}

/// The diff of a file of a commit, at what the commit changed. `path` is the
/// whole path of the working-tree file.
pub(crate) fn commit_diff_target(open: &CommitFileOpen, path: PathBuf) -> DiffTarget {
    let changes_only = open.file.kind == ChangeKind::Deleted || open.file.submodule;
    let commit = CommitFile {
        commit: open.commit,
        parent: open.parent,
        original: open.file.native_original(),
        changes_only,
    };
    DiffTarget {
        request: commit.request(open.file.native_path(), CommitFileMode::Changes),
        path,
        deleted: changes_only,
        commit: Some(Box::new(commit)),
    }
}

fn local_git_body(
    status: Option<&GitStatusSnapshot>,
    selected: Option<&Path>,
    failed: bool,
    discard_rows: usize,
) -> GitBodyView {
    let mut groups = Vec::new();
    let mut next = 0;
    if let Some(status) = status {
        for group in &status.groups {
            if group.rows.is_empty() {
                continue;
            }
            let rows = group
                .rows
                .iter()
                .map(|row| {
                    let undo = (next < discard_rows).then_some(next);
                    next += 1;
                    let entry_kind = if row.is_directory {
                        EntryKind::Directory
                    } else {
                        EntryKind::File
                    };
                    let icon_name = row
                        .relative
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("");
                    GitRowView {
                        name: row.relative.display().to_string(),
                        kind: row.kind,
                        selected: selected == Some(row.path.as_path()),
                        icon: explorer_icons::resolve(icon_name, entry_kind, false),
                        tooltip: row.path.display().to_string(),
                        original: row
                            .original_relative
                            .as_ref()
                            .map(|path| path.display().to_string()),
                        undo,
                    }
                })
                .collect();
            groups.push(GitGroupView {
                title: group.title,
                rows,
            });
        }
    }
    GitBodyView {
        has_status: status.is_some(),
        failed,
        stale: false,
        groups,
    }
}

#[allow(clippy::too_many_arguments)]
fn explorer_card_ui(
    ui: &mut Ui,
    view: &ExplorerCardView<'_>,
    scope: egui::Id,
    native_backdrop: bool,
    layout: &theme::Layout,
    mut ops: Option<&mut OpsFrame<'_>>,
    git_frame: GitFrame<'_, '_>,
    worktrees: Option<&mut WorktreeSection>,
) -> ExplorerCardResult {
    let GitFrame { discard, history } = git_frame;
    let mut result = ExplorerCardResult::default();
    // Allocate the whole card so the resizable split panel does not
    // shrink-wrap to the tree content on the second frame.
    let (card_rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    theme::paint_glass_card(ui.painter(), card_rect, layout, native_backdrop);
    let header_rect = egui::Rect::from_min_size(
        card_rect.min,
        egui::vec2(card_rect.width(), layout.card_header_height),
    );
    theme::paint_glass_card_header(ui, header_rect, layout, native_backdrop);
    let content = header_rect.shrink2(egui::vec2(layout.header_padding_x, 0.0));
    let show_icon = view.show_icon;
    let spacing = ui.spacing().item_spacing.x;
    let icon_extent = theme::icon_action_extent(24.0);
    // The name stops before the gap and both 24×24 icons. A character
    // estimate cannot do that: wide glyphs would paint into the icons.
    let icon_reserve = header_icon_reserve(icon_extent, spacing, show_icon);
    let left_rect = egui::Rect::from_min_max(
        content.min,
        egui::pos2(
            (content.right() - icon_reserve).max(content.left()),
            content.bottom(),
        ),
    );
    let mut left = ui.new_child(
        UiBuilder::new()
            .max_rect(left_rect)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    let git_open = view.git_open;
    // Owned before the label is painted: the aside width is measured from
    // the section label's right edge, and the git view must not fall back
    // to the root name when the head line is empty.
    let aside = if git_open {
        view.git_header.and_then(|header| {
            let raw_head = source_control_head_label(
                header.branch.as_deref(),
                header.detached,
                header.commit_abbrev.as_deref(),
            );
            if raw_head.is_empty() {
                None
            } else {
                let hover = source_control_head_hover(
                    &raw_head,
                    header.detached,
                    header.commit_abbrev.as_deref(),
                    header.commit_subject.as_deref(),
                );
                let linked_hover = header.is_linked_worktree.then(|| {
                    linked_worktree_folder(true, header.directory_name.as_deref())
                        .map(|folder| linked_worktree_hover(&folder))
                        .unwrap_or_else(|| "Linked worktree".to_owned())
                });
                Some((raw_head, hover, linked_hover))
            }
        })
    } else {
        view.root_name
            .as_ref()
            .map(|(name, full)| (name.clone(), full.clone(), None))
    };
    theme::section_label(&mut left, if git_open { "REPOS" } else { "EXPLORER" });
    if let Some((text, hover, linked_hover)) = aside {
        let name_width = root_name_width(
            left.min_rect().right(),
            content.right(),
            spacing,
            icon_extent,
            show_icon,
        );
        if name_width >= 1.0 {
            let name_left = left.min_rect().right() + spacing;
            let name_rect = egui::Rect::from_min_size(
                egui::pos2(name_left, left_rect.top()),
                egui::vec2(name_width, left_rect.height()),
            );
            if git_open {
                result.head = paint_repos_aside_ui(
                    ui,
                    name_rect,
                    &text,
                    &hover,
                    linked_hover.as_deref(),
                    scope,
                    view.branch_ids.as_ref(),
                );
            } else {
                paint_clipped_label(
                    ui,
                    name_rect,
                    name_left,
                    &text,
                    name_width,
                    scope.with("explorer-root-name"),
                    Some(&hover),
                );
            }
        }
    }
    if show_icon {
        if let Some(switch) = explorer_header_icons_ui(
            ui,
            content,
            git_open,
            scope,
            native_backdrop,
            &view.source_control_tooltip,
            theme::SourceControlMarks {
                rings: view.source_control_rings,
                carets: view.sync_carets,
            },
        ) {
            result.switch = Some(switch);
        }
    }
    theme::paint_card_border(ui, card_rect, layout);

    // The 24px peek strip sits directly under the header in both EXPLORER and
    // REPOS (above the sync strip in REPOS, above the file tree in EXPLORER).
    let wt_ids = WorktreeSectionIds::new(scope);
    let peek_height = if view.peek.is_some() {
        worktree_section::PEEK_STRIP_HEIGHT
    } else {
        0.0
    };
    if let Some(peek) = view.peek {
        let row = egui::Rect::from_min_size(
            egui::pos2(card_rect.left() + 1.0, header_rect.bottom()),
            egui::vec2((card_rect.width() - 2.0).max(1.0), peek_height),
        );
        match worktree_section::peek_strip_ui(ui, row, peek, git_open, &wt_ids) {
            Some(PeekAction::Return) => result.return_to_session = true,
            Some(PeekAction::SetTerminalFolder) => result.set_terminal_folder = true,
            None => {}
        }
    }

    // The sync strip is one 24-point row under the header (and peek strip, if any).
    let sync_ids = SyncIds::new(scope);
    let strip_height = if view.sync.is_some() {
        git_sync_view::STRIP_HEIGHT
    } else {
        0.0
    };
    if let Some(sync) = &view.sync {
        let row = egui::Rect::from_min_size(
            egui::pos2(
                card_rect.left() + git_sync_view::STRIP_PADDING,
                header_rect.bottom() + peek_height,
            ),
            egui::vec2(
                card_rect.width() - 2.0 * git_sync_view::STRIP_PADDING,
                strip_height,
            ),
        );
        let gap = theme::explorer_header_glass(native_backdrop);
        let strip = git_sync_view::strip_ui(ui, row, sync, &sync_ids, gap);
        result.sync.extend(strip.requests);
        result.sync_menu = strip.menu;
    }
    let body_rect = egui::Rect::from_min_max(
        egui::pos2(
            card_rect.left(),
            header_rect.bottom() + peek_height + strip_height,
        ),
        card_rect.max,
    );
    let content_rect = body_rect.shrink2(egui::vec2(8.0, 4.0));
    let mut body = ui.new_child(UiBuilder::new().max_rect(content_rect));
    if let Some(notice) = view.sync.as_ref().and_then(SyncCardView::notice) {
        let gap = theme::explorer_header_glass(native_backdrop);
        let shown = git_sync_view::notice_ui(&mut body, notice, &sync_ids, gap);
        result.sync.extend(shown.requests);
    }
    if let Some(unavailable) = &view.root_unavailable {
        tone_strip(
            &mut body,
            layout,
            26.0,
            theme::WARNING_TINT,
            theme::WARNING,
            if unavailable == ROOT_GONE {
                "This folder no longer exists — showing its last listing."
            } else {
                "Active root unavailable — showing the last folder."
            },
            sanitize_display(unavailable, 600),
        );
        body.add_space(4.0);
    }
    if let Some(text) = view.worktree_notice {
        result.worktree_notice_dismissed =
            worktree_section::worktree_notice_ui(&mut body, &wt_ids, text);
    }
    if let (Some(ids), Some(text)) = (view.branch_ids.as_ref(), view.branch_notice.as_deref()) {
        result.branch_notice_dismissed = branch_switcher::notice_ui(&mut body, ids, text);
    }
    if let (Some(frame), Some(text)) = (discard.as_deref(), view.discard_notice.as_deref()) {
        result.discard_notice_dismissed = git_discard_view::notice_ui(&mut body, &frame.ids, text);
    }
    if git_open {
        let rect = body.available_rect_before_wrap();
        let mut changes = rect;
        if let Some(history) = history {
            let ids = CommitHistoryIds::new(scope);
            (changes, result.commit_file) = history.section_ui(&mut body, rect, &ids);
        }
        if let Some(git) = &view.git {
            let mut upper = body.new_child(UiBuilder::new().max_rect(changes));
            upper.set_clip_rect(changes.intersect(body.clip_rect()));
            git_body_ui(&mut upper, git, scope, &mut result, discard);
        }
    } else {
        if let Some(frame) = ops.as_deref_mut() {
            frame.ops.notice_ui(&mut body, scope);
        }
        if let Some(worktrees) = worktrees.filter(|section| section.should_show()) {
            let rect = body.available_rect_before_wrap();
            let tree_rect = worktrees.tree_rect(rect);
            let mut upper = body.new_child(UiBuilder::new().max_rect(tree_rect));
            upper.set_clip_rect(tree_rect.intersect(body.clip_rect()));
            explorer_tree_body_ui(&mut upper, view, scope, layout, ops, &mut result);
            let (_, pick) = worktrees.section_ui(
                &mut body,
                rect,
                &wt_ids,
                view.session_root,
                view.viewed_root,
            );
            result.worktree_pick = pick;
        } else {
            explorer_tree_body_ui(&mut body, view, scope, layout, ops, &mut result);
        }
    }
    result
}

fn explorer_tree_body_ui(
    ui: &mut Ui,
    view: &ExplorerCardView<'_>,
    scope: egui::Id,
    layout: &theme::Layout,
    ops: Option<&mut OpsFrame<'_>>,
    result: &mut ExplorerCardResult,
) {
    let retry_available = view.retry_available;
    match &view.tree {
        ExplorerTreeBody::Error(message) => {
            egui::Frame::new()
                .fill(theme::ERROR_TINT)
                .stroke(Stroke::new(1.0, theme::ERROR))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("Explorer unavailable")
                            .font(FontId::proportional(13.0))
                            .color(theme::ERROR),
                    );
                    ui.label(theme::body(sanitize_display(message, 700)));
                    if retry_available
                        && theme::secondary_button(ui, "Retry", layout.button_height).clicked()
                    {
                        result.retry = true;
                    }
                });
        }
        ExplorerTreeBody::Loading => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(12.0).color(theme::ACCENT));
                ui.label(theme::body("Loading folder…"));
            });
        }
        ExplorerTreeBody::Empty => {
            ui.add_space(6.0);
            ui.label(theme::body("This folder is empty."));
        }
        ExplorerTreeBody::Rows(source) => {
            explorer_tree_rows_ui(ui, *source, scope, view.scroll_to_selection, ops, result);
        }
    }
}

fn explorer_tree_rows_ui(
    ui: &mut Ui,
    source: &dyn ExplorerRowSource,
    scope: egui::Id,
    scroll_to_selection: bool,
    mut ops: Option<&mut OpsFrame<'_>>,
    result: &mut ExplorerCardResult,
) {
    // A new file or folder gets an inline row of its own among the rows.
    let slot = ops.as_deref().and_then(OpsFrame::inline_create_slot);
    let total = source.row_count();
    let virtual_total = total + usize::from(slot.is_some());
    if virtual_total == 0 {
        ui.add_space(6.0);
        ui.label(theme::body("This folder is empty."));
        return;
    }
    let tree_id = scope.with("tree-focus");
    let mut action = None;
    let mut effective_first = None;
    let selected_index = source.selected_index();
    let tree_rect = ui.available_rect_before_wrap();
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            tree_id,
            egui::EventFilter {
                tab: false,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: false,
            },
        );
    });
    let container = ui.interact(tree_rect, tree_id, Sense::click());
    if container.clicked() {
        container.request_focus();
    }
    if let Some(frame) = ops.as_deref_mut() {
        frame.sync_marks();
        if container.clicked() {
            frame.ops.clear_marks();
        }
        if container.secondary_clicked() {
            let at = container
                .interact_pointer_pos()
                .unwrap_or(tree_rect.center());
            frame.open_context_menu(None, at);
        }
        if frame.ops.take_restore_tree_focus() {
            container.request_focus();
        }
    }
    // Keyboard/programmatic entry into the tree must have a visible cue.
    // Select the first visible row without activating it (no preview).
    // A selection whose row is not listed yet (a new entry) is still a selection.
    let selection_pending = ops
        .as_deref()
        .is_some_and(|frame| frame.selection.is_some());
    if container.has_focus() && selected_index.is_none() && !selection_pending && total > 0 {
        effective_first = Some(0);
        action = Some(ExplorerRowAction::Select(0));
    }

    let mut scroll_to = if scroll_to_selection {
        selected_index
    } else {
        None
    };
    // A dialog or a menu owns the keyboard.
    let keys_free = ops.as_deref().is_none_or(|frame| !frame.ops.blocks_tree());
    if container.has_focus() && total > 0 && keys_free {
        let events = ui.ctx().input(|input| input.events.clone());
        let mut cursor = selected_index;
        for event in events {
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            if key == egui::Key::S && (modifiers.command || modifiers.ctrl) {
                continue;
            }
            let moved_from = cursor;
            match key {
                egui::Key::ArrowDown => {
                    let next = cursor.map_or(0, |index| (index + 1).min(total - 1));
                    cursor = Some(next);
                    action = Some(ExplorerRowAction::Select(next));
                    scroll_to = Some(next);
                }
                egui::Key::ArrowUp => {
                    let next = cursor.map_or(total - 1, |index| index.saturating_sub(1));
                    cursor = Some(next);
                    action = Some(ExplorerRowAction::Select(next));
                    scroll_to = Some(next);
                }
                egui::Key::Home => {
                    cursor = Some(0);
                    action = Some(ExplorerRowAction::Select(0));
                    scroll_to = Some(0);
                }
                egui::Key::End => {
                    let last = total - 1;
                    cursor = Some(last);
                    action = Some(ExplorerRowAction::Select(last));
                    scroll_to = Some(last);
                }
                egui::Key::PageUp => {
                    let next = cursor.map_or(total - 1, |index| index.saturating_sub(10));
                    cursor = Some(next);
                    action = Some(ExplorerRowAction::Select(next));
                    scroll_to = Some(next);
                }
                egui::Key::PageDown => {
                    let next = cursor.map_or(0, |index| (index + 10).min(total - 1));
                    cursor = Some(next);
                    action = Some(ExplorerRowAction::Select(next));
                    scroll_to = Some(next);
                }
                egui::Key::ArrowRight => {
                    if let Some(index) = cursor {
                        let row = source.row(index);
                        if row.kind == EntryKind::Directory {
                            action = Some(ExplorerRowAction::Toggle(index));
                        }
                    }
                }
                egui::Key::ArrowLeft => {
                    if let Some(index) = cursor {
                        let row = source.row(index);
                        if row.kind == EntryKind::Directory && row.expanded {
                            action = Some(ExplorerRowAction::Toggle(index));
                        } else if row.depth > 0 {
                            let parent = (0..index)
                                .rev()
                                .find(|&candidate| source.row(candidate).depth + 1 == row.depth);
                            if let Some(parent) = parent {
                                cursor = Some(parent);
                                action = Some(ExplorerRowAction::Select(parent));
                                scroll_to = Some(parent);
                            }
                        }
                    }
                }
                egui::Key::Enter | egui::Key::Space => {
                    if let Some(index) = cursor {
                        action = Some(ExplorerRowAction::Activate(index));
                    }
                }
                // File operations act on the focused row.
                egui::Key::F2 if modifiers.is_none() => {
                    if let (Some(frame), Some(index)) = (ops.as_deref_mut(), cursor) {
                        frame.start_rename(index);
                    }
                }
                egui::Key::Delete if modifiers.is_none() => {
                    if let (Some(frame), Some(index)) = (ops.as_deref_mut(), cursor) {
                        frame.start_delete(index);
                    }
                }
                egui::Key::Backspace if modifiers.mac_cmd => {
                    if let (Some(frame), Some(index)) = (ops.as_deref_mut(), cursor) {
                        frame.start_delete(index);
                    }
                }
                egui::Key::F10 if modifiers.shift => {
                    if let (Some(frame), Some(index)) = (ops.as_deref_mut(), cursor) {
                        frame.start_keyboard_menu(index);
                    }
                }
                egui::Key::Menu => {
                    if let (Some(frame), Some(index)) = (ops.as_deref_mut(), cursor) {
                        frame.start_keyboard_menu(index);
                    }
                }
                _ => {}
            }
            // Shift extends the selection to the row moved to; any other
            // movement or activation leaves one row selected.
            let moves = matches!(
                key,
                egui::Key::ArrowDown
                    | egui::Key::ArrowUp
                    | egui::Key::Home
                    | egui::Key::End
                    | egui::Key::PageUp
                    | egui::Key::PageDown
            );
            let activates = matches!(
                key,
                egui::Key::ArrowLeft | egui::Key::ArrowRight | egui::Key::Enter | egui::Key::Space
            );
            if let Some(frame) = ops.as_deref_mut() {
                match cursor {
                    Some(index) if moves && modifiers.shift && moved_from.is_some() => {
                        frame.mark_range(index);
                    }
                    _ if moves || activates => frame.ops.clear_marks(),
                    _ => {}
                }
            }
        }
    }

    // While a drag is under way the folder it would land in is marked with
    // the row fill, or the whole tree when it would land in the root.
    let drop_folder =
        ops.as_deref().and_then(
            |frame| match frame.ops.drag().and_then(|drag| drag.verdict()) {
                Some(crate::explorer_file_ops::DropVerdict::Target(folder)) => Some(folder.clone()),
                _ => None,
            },
        );
    if let (Some(folder), Some(frame)) = (&drop_folder, ops.as_deref()) {
        if folder == frame.root {
            ui.painter()
                .rect_filled(tree_rect, CornerRadius::same(6), theme::BG_HOVER);
        }
    }

    let mut clicked = None;
    let mut visible: Vec<(usize, egui::Rect)> = Vec::new();
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut area = ScrollArea::vertical().auto_shrink([false, false]);
    if let Some(offset) = ops
        .as_deref_mut()
        .and_then(|frame| frame.ops.scroll_target(frame.ops.scroll_offset()))
    {
        area = area.vertical_scroll_offset(offset);
    }
    let scrolled = area.show_rows(ui, 24.0, virtual_total, |ui, range| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for virtual_index in range {
            let index = match slot {
                Some((at, _)) if virtual_index == at => None,
                Some((at, _)) if virtual_index > at => Some(virtual_index - 1),
                _ => Some(virtual_index),
            };
            let Some(index) = index else {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), Sense::hover());
                if let (Some(frame), Some((_, depth))) = (ops.as_deref_mut(), slot) {
                    frame.inline_row_ui(ui, rect, depth);
                    if frame.ops.inline_needs_reveal() {
                        ui.scroll_to_rect(rect, None);
                    }
                }
                continue;
            };
            let row = source.row(index);
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), Sense::hover());
            if ops.as_deref().is_some_and(|frame| frame.is_renaming(index)) {
                if let Some(frame) = ops.as_deref_mut() {
                    frame.inline_row_ui(ui, rect, row.depth);
                }
                visible.push((index, rect));
                continue;
            }
            // Rows are not Tab stops: the tree container is the one stop.
            let sense = if ops.is_some() {
                Sense::CLICK | Sense::DRAG
            } else {
                Sense::CLICK
            };
            let response = ui.interact(rect, scope.with(("tree-row", index)), sense);
            let selected = row.selected
                || effective_first == Some(index)
                || ops.as_deref().is_some_and(|frame| frame.is_marked(index));
            let is_drop_folder = drop_folder.as_ref().is_some_and(|folder| {
                ops.as_deref()
                    .and_then(|frame| frame.rows.get(index))
                    .is_some_and(|tree_row| &tree_row.path == folder)
            });
            let fill = if selected || is_drop_folder {
                theme::BG_SELECTED
            } else if response.hovered() {
                theme::BG_HOVER
            } else {
                Color32::TRANSPARENT
            };
            let row_rect = rect.shrink2(egui::vec2(4.0, 0.0));
            if fill != Color32::TRANSPARENT {
                ui.painter()
                    .rect_filled(row_rect, CornerRadius::same(6), fill);
            }

            let icon_slot_left = 8.0 + row.depth as f32 * 14.0;
            let expanded = row.kind == EntryKind::Directory && row.expanded;
            let color = if row.kind == EntryKind::Error {
                theme::ERROR
            } else if selected || expanded {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_SECONDARY
            };
            let icon_color = if row.kind == EntryKind::Error {
                theme::ERROR
            } else if selected || expanded {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_TERTIARY
            };
            let name = sanitize_display(&row.name, 200);
            let text_left = rect.left() + 28.0 + row.depth as f32 * 14.0;
            // A 6px dot sits 8px in from the row's right edge. Text stops
            // before it so the label never covers the mark.
            let dot_center = row
                .mark
                .as_ref()
                .map(|_| egui::pos2(rect.right() - 8.0 - 3.0, rect.center().y));
            let text_right = dot_center
                .map(|center| center.x - 3.0 - 6.0)
                .unwrap_or(rect.right() - 6.0);
            let width = (text_right - text_left).max(1.0);
            theme::paint_ellipsized_centered(
                ui.painter(),
                text_left,
                rect.center().y,
                name,
                FontId::proportional(12.5),
                color,
                width,
            );
            // The label helper centers its galley on the row center, so
            // the markers use that same optical center.
            let marker_center = egui::pos2(rect.left() + icon_slot_left + 8.0, rect.center().y);
            match row.kind {
                EntryKind::Directory | EntryKind::File => {
                    if let Some(icon) = row.icon {
                        paint_entry_icon(ui, marker_center, icon);
                    }
                }
                EntryKind::Symlink => {
                    ui.painter().text(
                        marker_center,
                        Align2::CENTER_CENTER,
                        "@",
                        FontId::monospace(10.0),
                        icon_color,
                    );
                }
                EntryKind::Other => {
                    ui.painter().text(
                        marker_center,
                        Align2::CENTER_CENTER,
                        "?",
                        FontId::monospace(10.0),
                        icon_color,
                    );
                }
                EntryKind::Error => {
                    ui.painter().text(
                        marker_center,
                        Align2::CENTER_CENTER,
                        "!",
                        FontId::monospace(10.0),
                        icon_color,
                    );
                }
            }

            let pointer_on_dot = if let (Some(mark), Some(center)) = (&row.mark, dot_center) {
                paint_status_dot(
                    ui,
                    scope.with(("tree-dot", index)),
                    rect,
                    center,
                    mark.color(),
                    &mark.tooltip(),
                )
            } else {
                false
            };
            let path_tooltip = if let Some(error) = row.error {
                sanitize_display(error, 600)
            } else {
                sanitize_display(&row.tooltip.text(), 600)
            };
            if let Some(frame) = ops.as_deref_mut() {
                visible.push((index, rect));
                if response.secondary_clicked() {
                    let at = response.interact_pointer_pos().unwrap_or(rect.center());
                    frame.open_context_menu(Some(index), at);
                    clicked = Some(ExplorerRowAction::Select(index));
                }
                if response.dragged_by(egui::PointerButton::Primary) {
                    // Only the primary button drags, and only once the pointer
                    // has moved: a press held still stays a click.
                    let at = response.interact_pointer_pos().unwrap_or(rect.center());
                    frame.start_drag(ui, index, at);
                }
                if response.drag_stopped_by(egui::PointerButton::Primary)
                    && frame.ops.drag().is_none()
                {
                    // egui calls a press held for long a drag, not a click.
                    clicked = row_click(ui, Some(&mut *frame), index);
                }
                frame.anchor_keyboard_menu(index, rect);
            }
            // The kind strip owns the tooltip while the pointer is in it.
            let response = if pointer_on_dot {
                response
            } else {
                response.on_hover_text(path_tooltip)
            };
            if scroll_to == Some(index) {
                response.scroll_to_me(Some(Align::Center));
            }
            if response.clicked() {
                clicked = row_click(ui, ops.as_deref_mut(), index);
            }
        }
    });
    if let Some(frame) = ops {
        frame.ops.scroll_target(scrolled.state.clamped_offset().y);
        frame.drag_frame(ui, tree_rect, &visible);
    }
    if let Some(clicked) = clicked {
        ui.memory_mut(|memory| memory.request_focus(tree_id));
        result.row = Some(clicked);
    } else if let Some(action) = action {
        result.row = Some(action);
    }
}

/// What a primary click on the row at `index` does. With Cmd (Ctrl elsewhere) it
/// adds the row to the selected rows or takes it out, with Shift it selects
/// every row up to it, and without either it selects and activates the row.
fn row_click(ui: &Ui, frame: Option<&mut OpsFrame<'_>>, index: usize) -> Option<ExplorerRowAction> {
    let Some(frame) = frame else {
        return Some(ExplorerRowAction::Click(index));
    };
    let modifiers = ui.input(|input| input.modifiers);
    if modifiers.shift {
        frame.mark_range(index);
        Some(ExplorerRowAction::Mark(index))
    } else if modifiers.command {
        frame.toggle_mark(index).map(ExplorerRowAction::Mark)
    } else {
        frame.ops.clear_marks();
        Some(ExplorerRowAction::Click(index))
    }
}

/// Paint the head line of the git view, preceded by a separate hover-only
/// linked-worktree icon when the checkout is a linked worktree. With
/// `control` the head is the control that opens the branch list, and its
/// rectangle and activation are returned.
fn paint_repos_aside_ui(
    ui: &mut Ui,
    clip: egui::Rect,
    head: &str,
    head_hover: &str,
    linked_hover: Option<&str>,
    scope: egui::Id,
    control: Option<&BranchIds>,
) -> Option<HeadControl> {
    let head = sanitize_display(head, 160);
    if head.is_empty() {
        return None;
    }
    // With a control the tooltip belongs to it: `Switch branch` first, then
    // the existing hover text.
    let label_hover = |hover: &'_ str| control.is_none().then_some(hover.to_owned());
    // The control's hover fill goes behind the text painted before it.
    let backing = ui.painter().add(egui::Shape::Noop);
    let mut x = clip.left();
    let mut min_hit_left = None;
    if let Some(linked_hover) = linked_hover {
        let icon = theme::LINKED_WORKTREE_ICON;
        let gap = 6.0;
        if x + icon <= clip.right() {
            let icon_rect = egui::Rect::from_center_size(
                egui::pos2(x + icon * 0.5, clip.center().y),
                egui::vec2(icon, icon),
            );
            theme::paint_icon(
                &ui.painter().with_clip_rect(clip),
                icon_rect,
                theme::IconGlyph::LinkedWorktree,
                theme::TEXT_TERTIARY,
            );
            let hover_rect = egui::Rect::from_center_size(
                icon_rect.center(),
                egui::vec2(icon, clip.height().min(24.0)),
            );
            ui.interact(hover_rect, scope.with("linked-worktree"), Sense::hover())
                .on_hover_text(sanitize_display(linked_hover, 600));
            min_hit_left = Some(icon_rect.right() + 1.0);
            x += icon + gap;
        }
    }
    let head_w = (clip.right() - x).max(0.0);
    if head_w < 1.0 {
        return None;
    }
    let text_rect = paint_clipped_label(
        ui,
        clip,
        x,
        &head,
        head_w,
        scope.with("source-control-head"),
        label_hover(head_hover).as_deref(),
    );
    let ids = control?;
    if text_rect.width() < 1.0 {
        return None;
    }
    Some(head_control_ui(
        ui,
        text_rect,
        clip,
        min_hit_left,
        ids,
        head_hover,
        backing,
    ))
}

/// The head line as a keyboard-reachable control named `Switch branch`.
fn head_control_ui(
    ui: &mut Ui,
    text_rect: egui::Rect,
    clip: egui::Rect,
    min_hit_left: Option<f32>,
    ids: &BranchIds,
    hover: &str,
    backing: egui::layers::ShapeIdx,
) -> HeadControl {
    let mut hit = branch_switcher::head_hit_rect(text_rect, clip);
    if let Some(min_left) = min_hit_left {
        if hit.min.x < min_left {
            let shift = min_left - hit.min.x;
            hit = hit.translate(egui::vec2(shift, 0.0));
            hit.max.x = hit.max.x.min(clip.right());
        }
    }
    let response = ui.interact(hit, ids.head(), Sense::click());
    if response.hovered() {
        ui.painter().set(
            backing,
            egui::Shape::rect_filled(hit, CornerRadius::same(6), theme::BG_HOVER),
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        theme::paint_focus_ring(ui, hit, CornerRadius::same(6), theme::BG_HEADER);
    }
    let keyboard = response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let activated = response.clicked() || keyboard;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, SWITCH_BRANCH));
    let tooltip = if hover.is_empty() {
        SWITCH_BRANCH.to_owned()
    } else {
        format!("{SWITCH_BRANCH}\n{}", sanitize_display(hover, 600))
    };
    response.on_hover_text(tooltip);
    HeadControl {
        rect: hit,
        activated,
    }
}

fn explorer_header_icons_ui(
    ui: &mut Ui,
    content: egui::Rect,
    git_open: bool,
    scope: egui::Id,
    native_backdrop: bool,
    source_control_tooltip: &SourceControlTooltip,
    marks: theme::SourceControlMarks,
) -> Option<ExplorerViewKind> {
    let extent = 24.0;
    let gap = theme::explorer_header_glass(native_backdrop);
    let folders_rect = egui::Rect::from_min_size(
        egui::pos2(
            content.right() - extent * 2.0 - HEADER_ICON_GAP,
            content.top(),
        ),
        egui::vec2(extent, content.height()),
    );
    let git_rect = egui::Rect::from_min_size(
        egui::pos2(content.right() - extent, content.top()),
        egui::vec2(extent, content.height()),
    );
    let mut folders_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(folders_rect)
            .layout(egui::Layout::right_to_left(Align::Center)),
    );
    let folders = theme::icon_action(
        &mut folders_ui,
        scope.with("explorer-view"),
        theme::IconGlyph::Folders,
        "Explorer",
        !git_open,
        extent,
        gap,
    );
    let mut git_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(git_rect)
            .layout(egui::Layout::right_to_left(Align::Center)),
    );
    let git = theme::source_control_action(
        &mut git_ui,
        scope.with("source-control"),
        SOURCE_CONTROL,
        git_open,
        extent,
        gap,
        marks,
    );
    source_control_tooltip.attach(git.response);
    // The active icon does not switch. The other icon switches only the body.
    if folders.activated && git_open {
        return Some(ExplorerViewKind::Files);
    }
    if git.activated && !git_open {
        return Some(ExplorerViewKind::Git);
    }
    None
}

fn git_body_ui(
    ui: &mut Ui,
    body: &GitBodyView,
    scope: egui::Id,
    result: &mut ExplorerCardResult,
    mut discard: Option<&mut DiscardFrame<'_>>,
) {
    if !body.has_status {
        let message = if body.failed {
            "Git status unavailable"
        } else {
            "Reading changes…"
        };
        ui.label(quiet_line(message));
        return;
    }
    if body.stale {
        ui.label(quiet_line(
            "Git status unavailable — showing the last status",
        ));
    }
    if body.groups.is_empty() {
        if !body.stale {
            ui.label(quiet_line("No changes"));
        }
        return;
    }
    let mut clicked = None;
    ui.spacing_mut().item_spacing.y = 2.0;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let mut first_group = true;
            for (group_index, group) in body.groups.iter().enumerate() {
                if group.rows.is_empty() {
                    continue;
                }
                ui.add_space(4.0);
                let title = RichText::new(format!("{} ({})", group.title, group.rows.len()))
                    .font(FontId::proportional(10.5))
                    .color(theme::TEXT_TERTIARY);
                if std::mem::take(&mut first_group) {
                    group_header_with_undo_all(ui, title, discard.as_deref_mut());
                } else {
                    ui.label(title);
                }
                for (row_index, row) in group.rows.iter().enumerate() {
                    if git_row_ui(
                        ui,
                        scope.with((group.title, row_index)),
                        row,
                        discard.as_deref_mut(),
                    ) {
                        clicked = Some((group_index, row_index));
                    }
                }
            }
        });
    if let Some(clicked) = clicked {
        result.git_row = Some(clicked);
    }
}

/// The first group's title, as a 24-point line that carries `Undo all
/// changes` at its right end while a row offers Undo, flush with the sync
/// strip's fetch control above it.
fn group_header_with_undo_all(
    ui: &mut Ui,
    title: RichText,
    discard: Option<&mut DiscardFrame<'_>>,
) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), Sense::hover());
    let mut label = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    label.label(title);
    let Some(frame) = discard else {
        return;
    };
    // The line ends where the sync strip's fetch control does.
    let extent = theme::icon_action_extent(24.0);
    let right = rect.right();
    let button = egui::Rect::from_min_max(
        egui::pos2(right - extent, rect.top()),
        egui::pos2(right, rect.bottom()),
    );
    let mut undo_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(button)
            .layout(egui::Layout::right_to_left(Align::Center)),
    );
    frame.state.undo_all_ui(
        &mut undo_ui,
        &frame.ids,
        extent,
        theme::BG_CARD,
        frame.gate_busy,
    );
}

/// From a git row's right edge to the right edge of its Undo controls: the
/// status dot's 8-point inset, its 6-point width and the 6-point gap.
const GIT_ROW_CONTROLS_INSET: f32 = 8.0 + 3.0 + 3.0 + 6.0;

fn git_row_ui(
    ui: &mut Ui,
    id: egui::Id,
    row: &GitRowView,
    discard: Option<&mut DiscardFrame<'_>>,
) -> bool {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), Sense::hover());
    let undo = discard.zip(row.undo);
    // Read before the row's widget registers: Tab takes focus off the row
    // there, and Undo must exist for Tab to reach it.
    let keyboard = undo.as_ref().is_some_and(|(frame, at)| {
        Discards::keyboard_in_row(ui.ctx(), &frame.ids, &frame.rows[*at].row_ref(), id)
    });
    // Focusable: Undo is reached by Tab from its row, and Enter opens the row.
    let response = ui.interact(rect, id, Sense::click());
    let pointer_in_row = ui
        .ctx()
        .input(|input| input.pointer.hover_pos())
        .is_some_and(|position| rect.contains(position));
    // Keyboard focus on a row is its inset fill, never a ring.
    let fill = if row.selected || response.has_focus() {
        theme::BG_SELECTED
    } else if response.hovered() || pointer_in_row {
        theme::BG_HOVER
    } else {
        Color32::TRANSPARENT
    };
    let row_rect = rect.shrink2(egui::vec2(4.0, 0.0));
    if fill != Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(row_rect, CornerRadius::same(6), fill);
    }
    if let Some(icon) = row.icon {
        paint_entry_icon(ui, egui::pos2(rect.left() + 16.0, rect.center().y), icon);
    }
    let dot_center = egui::pos2(rect.right() - 8.0 - 3.0, rect.center().y);
    let relative = sanitize_display(&row.name, 240);
    let text_left = rect.left() + 28.0;
    let mut text_right = rect.right() - GIT_ROW_CONTROLS_INSET;
    let name_color = if row.selected {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    let pointer_on_dot = paint_status_dot(
        ui,
        id.with("status-dot"),
        rect,
        dot_center,
        change_kind_color(row.kind),
        row.kind.label(),
    );
    // After the dot's hit strip, so the buttons are the topmost widgets there.
    let mut replaced = false;
    let mut on_controls = false;
    if let Some((frame, at)) = undo {
        let slot = Slot {
            rect,
            text_left,
            controls_right: text_right,
            row_id: id,
            keyboard,
            gate_busy: frame.gate_busy,
        };
        let paint = frame.state.row_ui(ui, &frame.ids, &frame.rows[at], &slot);
        text_right = paint.text_right;
        replaced = paint.replaced;
        // The buttons carry their own tooltips; the row's would cover them.
        on_controls = paint.left < slot.controls_right
            && ui
                .ctx()
                .input(|input| input.pointer.hover_pos())
                .is_some_and(|position| rect.contains(position) && position.x >= paint.left);
    }
    if !replaced {
        let width = (text_right - text_left).max(1.0);
        theme::paint_ellipsized_centered(
            ui.painter(),
            text_left,
            rect.center().y,
            relative,
            FontId::proportional(12.5),
            name_color,
            width,
        );
    }
    let mut tooltip = sanitize_display(&row.tooltip, 600);
    if let Some(original) = &row.original {
        tooltip = format!(
            "{tooltip}\nrenamed from {}",
            sanitize_display(original, 400)
        );
    }
    let clicked = response.clicked()
        || (response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)));
    if !pointer_on_dot && !on_controls {
        response.on_hover_text(tooltip);
    }
    clicked
}

/// The read-only card of a remote preview: no editor, always labeled
/// read-only.
pub(crate) fn preview_card_ui(
    ui: &mut Ui,
    state: PreviewCardState<'_>,
    ids: PreviewCardIds,
    layout: &theme::Layout,
) -> PreviewCardResult {
    let paste = || None;
    file_view_card_ui(
        ui,
        FileViewCard {
            ids: FileViewIds {
                base: ids,
                save: ids.focus.with("save"),
                unsaved: ids.focus.with("unsaved"),
                editor: ids.focus.with("editor"),
            },
            base: state,
            editor: None,
            file_size: None,
            read_only_label: true,
            interactive: true,
            read_only_line: None,
            paste: &paste,
            notice: None,
            media: None,
            markup: None,
        },
        layout,
    )
}

/// Everything the file view card paints and reads for one frame.
pub(crate) struct FileViewCard<'a> {
    pub(crate) base: PreviewCardState<'a>,
    pub(crate) ids: FileViewIds,
    /// The editor of an editable document: it brings the Save control, the
    /// unsaved-changes indicator and the text itself.
    pub(crate) editor: Option<&'a mut EditorView>,
    /// Size of the file on disk, shown while the document is edited.
    pub(crate) file_size: Option<u64>,
    /// A document the user cannot write shows the read-only label.
    pub(crate) read_only_label: bool,
    /// `false` while a dialog owns the keyboard.
    pub(crate) interactive: bool,
    /// A read-only text file opens scrolled to this line.
    pub(crate) read_only_line: Option<usize>,
    pub(crate) paste: &'a dyn Fn() -> Option<String>,
    /// A state of the document that needs the user's attention.
    pub(crate) notice: Option<&'a Notice>,
    /// The media view of an image, font or SVG. For an SVG, the editor above
    /// is its `Source` mode.
    pub(crate) media: Option<&'a mut MediaView>,
    /// The rendered face of a Markdown or HTML file, with its toggle.
    pub(crate) markup: Option<MarkupParts<'a>>,
}

/// What the file view card needs to show a Markdown or HTML file.
pub(crate) struct MarkupParts<'a> {
    pub(crate) view: &'a mut RenderedView,
    pub(crate) mode: &'a mut DocMode,
    /// Where the card leaves the link the user activated.
    pub(crate) link: &'a mut Option<LinkActivation>,
    /// And its target as written, when that is resolved elsewhere.
    pub(crate) raw: Option<&'a mut Option<Arc<str>>>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct FileViewIds {
    pub(crate) base: PreviewCardIds,
    pub(crate) save: egui::Id,
    pub(crate) unsaved: egui::Id,
    pub(crate) editor: egui::Id,
}

/// The shortcut actions pressed this frame, with their key events consumed.
///
/// Save needs only that the file view is visible, which it is whenever this
/// runs. Refresh and Copy path additionally need keyboard focus in the card
/// or the editor.
fn take_shortcut_actions(ctx: &egui::Context, in_view: bool) -> Vec<PreviewAction> {
    let mut actions = Vec::new();
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            let egui::Event::Key {
                key,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            match preview_shortcut_action(*key, *modifiers, true) {
                Some(PreviewAction::Save) => {
                    actions.push(PreviewAction::Save);
                    false
                }
                Some(action) if in_view => {
                    actions.push(action);
                    false
                }
                _ => true,
            }
        });
    });
    actions
}

pub(crate) fn file_view_card_ui(
    ui: &mut Ui,
    card: FileViewCard<'_>,
    layout: &theme::Layout,
) -> PreviewCardResult {
    let FileViewCard {
        base: state,
        ids: all_ids,
        editor,
        file_size,
        read_only_label,
        interactive,
        read_only_line,
        paste,
        notice,
        mut media,
        mut markup,
    } = card;
    let ids = all_ids.base;
    let editable = editor.is_some();
    let unsaved = editor.as_ref().is_some_and(|editor| editor.is_modified());
    // Markdown and HTML show a rendered face while the file shows its text. It
    // stays while the same file is read again, where it is: a click on it may
    // have begun.
    let markup_mode = markup.as_ref().and_then(|parts| {
        let document = state.document?;
        matches!(
            file_view_mode(document, editable),
            FileViewMode::Editable | FileViewMode::ReadOnly
        )
        .then_some(*parts.mode)
    });
    let label_state =
        file_view_label_state(editable, media.as_deref(), state.document, markup_mode);
    let mut result = PreviewCardResult::default();
    let card_rect = ui.available_rect_before_wrap();
    theme::paint_card(ui.painter(), card_rect, layout, theme::BG_CARD);

    let focus_response = ui.interact(card_rect, ids.focus, Sense::click());
    let pressed_here = !egui::Popup::is_any_open(ui.ctx())
        && !crate::ui::overflow_list_shown(ui.ctx())
        && ui.ctx().input(|input| {
            input.pointer.primary_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| card_rect.contains(pos))
        });
    if interactive && (state.focus_pending || pressed_here) {
        focus_response.request_focus();
    }
    if interactive {
        let rendered_focus = markup.as_ref().map(|parts| parts.view.focus_id());
        let in_view = ui.memory(|memory| {
            memory.has_focus(ids.focus)
                || memory.has_focus(all_ids.editor)
                || rendered_focus.is_some_and(|id| memory.has_focus(id))
        });
        for action in take_shortcut_actions(ui.ctx(), in_view) {
            match action {
                PreviewAction::Save => result.save |= editable && unsaved,
                PreviewAction::Refresh => result.refresh = true,
                PreviewAction::CopyPath => result.copy_path = true,
                PreviewAction::Close => {
                    result.surface = PreviewUiAction::Close;
                    return result;
                }
            }
        }
    }

    let header_rect = egui::Rect::from_min_size(
        card_rect.min,
        egui::vec2(card_rect.width(), layout.card_header_height),
    );
    paint_card_header(ui, header_rect, layout, theme::BG_HEADER);
    let has_path = state.path_name.is_some();
    let filename_chars = if card_rect.width() < 480.0 { 10 } else { 20 };
    let content = header_rect.shrink2(egui::vec2(layout.header_padding_x, 0.0));
    let mut right = ui.new_child(
        UiBuilder::new()
            .max_rect(content)
            .layout(egui::Layout::right_to_left(Align::Center)),
    );
    right.spacing_mut().item_spacing.x = HEADER_ICON_GAP;
    let action_height = 24.0;
    let close_action = theme::icon_action_enabled(
        &mut right,
        ids.close,
        theme::IconGlyph::Close,
        PreviewAction::Close.label(),
        false,
        action_height,
        theme::BG_HEADER,
        has_path,
    );
    if close_action.activated {
        result.surface = PreviewUiAction::Close;
    }
    if editable {
        let save_enabled = unsaved && interactive;
        let save_action = theme::icon_action_enabled(
            &mut right,
            all_ids.save,
            theme::IconGlyph::Save,
            PreviewAction::Save.label(),
            false,
            action_height,
            theme::BG_HEADER,
            save_enabled,
        );
        if save_action.activated && unsaved {
            result.save = true;
        }
    }
    let has_content = state.document.is_some() || media.is_some();
    let refresh_action = theme::refresh_icon_action(
        &mut right,
        ids.refresh,
        PreviewAction::Refresh.label(),
        action_height,
        theme::BG_HEADER,
        has_path,
        state.loading && has_content,
    );
    if refresh_action.activated {
        result.refresh = true;
    }
    let right_rect = right.min_rect();
    let left_rect = egui::Rect::from_min_max(
        content.min,
        egui::pos2(
            (right_rect.left() - 8.0).max(content.left()),
            content.bottom(),
        ),
    );
    let mut left = ui.new_child(
        UiBuilder::new()
            .max_rect(left_rect)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    theme::section_label(&mut left, mode_label(label_state));
    if let Some(name) = state.path_name {
        // Keep room for the unsaved-changes dot after the name.
        let dot_room = if unsaved { 16.0 } else { 0.0 };
        let remaining = (left_rect.right() - left.min_rect().right() - 6.0 - dot_room).max(0.0);
        let chars = ((remaining / 6.2).floor() as usize).min(filename_chars);
        if chars >= 4 {
            left.label(
                RichText::new(theme::truncate_middle(&sanitize_display(name, 160), chars))
                    .font(FontId::proportional(12.5))
                    .color(theme::TEXT_PRIMARY),
            )
            .on_hover_text(sanitize_display(state.path_full.unwrap_or(name), 900));
        }
    }
    if unsaved {
        paint_unsaved_dot(&mut left, all_ids.unsaved);
    }
    let pill_space = (left_rect.right() - left.min_rect().right() - 6.0).max(0.0);
    if read_only_label && pill_space > 74.0 {
        theme::pill(
            &mut left,
            "read-only",
            theme::SUCCESS,
            theme::SUCCESS_TINT,
            18.0,
        );
    }
    if result.surface != PreviewUiAction::None {
        return result;
    }
    theme::paint_card_border(ui, card_rect, layout);

    let band_height = if notice.is_some() {
        NOTICE_BAND_HEIGHT
    } else {
        0.0
    };
    if let Some(notice) = notice {
        let band_rect = egui::Rect::from_min_size(
            egui::pos2(card_rect.left(), header_rect.bottom()),
            egui::vec2(card_rect.width(), band_height),
        );
        result.notice_action = notice_band_ui(ui, band_rect, notice, ids.focus, layout);
    }
    // Markdown, HTML and SVG share one thin row: the info text at the left and
    // the `Rendered`/`Source` toggle at the right end. Raster images and fonts
    // paint their own meta line.
    let toggle_face = match media.as_deref() {
        Some(media) => media
            .svg()
            .map(|svg| (svg.mode() == SvgMode::Source, svg.source_available())),
        None => markup_mode.map(|mode| (mode == DocMode::Source, true)),
    };
    let meta_height = if toggle_face.is_some() {
        FILE_INFO_ROW_HEIGHT
    } else if layout.hide_preview_meta || media.is_some() {
        0.0
    } else {
        18.0
    };
    let meta_rect = egui::Rect::from_min_size(
        egui::pos2(card_rect.left(), header_rect.bottom() + band_height),
        egui::vec2(card_rect.width(), meta_height),
    );
    let body_top = meta_rect.bottom();
    let body_rect = egui::Rect::from_min_max(egui::pos2(card_rect.left(), body_top), card_rect.max);
    // The content starts right below the thin row.
    let body_inset_top = if toggle_face.is_some() { 0.0 } else { 6.0 };
    let mut body = ui.new_child(UiBuilder::new().max_rect(egui::Rect::from_min_max(
        egui::pos2(body_rect.left() + 10.0, body_rect.top() + body_inset_top),
        egui::pos2(body_rect.right() - 10.0, body_rect.bottom() - 6.0),
    )));
    if let Some((source_shown, source_available)) = toggle_face {
        if let Some(media) = media.as_deref_mut() {
            // So that the info text has the size of what is shown.
            media.prepare(ui.ctx());
        }
        let toggle = file_toggle_ui(
            ui,
            meta_rect,
            layout.header_padding_x,
            ids.focus,
            source_shown,
            source_available,
        );
        if let Some(source) = toggle.clicked {
            match (
                media.as_deref_mut().and_then(MediaView::svg_mut),
                markup.as_mut(),
            ) {
                (Some(svg), _) => svg.set_mode(if source {
                    SvgMode::Source
                } else {
                    SvgMode::Rendered
                }),
                (None, Some(parts)) => {
                    *parts.mode = if source {
                        DocMode::Source
                    } else {
                        DocMode::Rendered
                    };
                }
                (None, None) => {}
            }
        }
        let toggle_left = toggle.left;
        let info = file_info_text(
            state.document,
            editor.as_deref(),
            media.as_deref_mut(),
            layout.compact,
            file_size,
        );
        reading_mark_ui(
            ui,
            meta_rect,
            layout.header_padding_x,
            ids.focus.with("reading"),
            state.loading && markup_mode == Some(DocMode::Rendered),
        );
        if let Some(info) = info {
            let info_rect = egui::Rect::from_min_max(
                egui::pos2(meta_rect.left() + layout.header_padding_x, meta_rect.top()),
                egui::pos2(
                    (toggle_left - 8.0).max(meta_rect.left() + layout.header_padding_x),
                    meta_rect.bottom(),
                ),
            );
            paint_info_text(ui, info_rect, ids.focus.with("info"), &info);
        }
    } else if !layout.hide_preview_meta {
        if let Some(document) = state.document {
            let meta = match editor.as_deref() {
                Some(editor) => {
                    preview_meta_with(document, layout.compact, editor.line_count(), file_size)
                }
                None => preview_meta(document, layout.compact),
            };
            let mut meta_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(meta_rect.shrink2(egui::vec2(layout.header_padding_x, 0.0)))
                    .layout(egui::Layout::left_to_right(Align::Center)),
            );
            let full_meta = meta.clone();
            meta_ui
                .add(egui::Label::new(theme::mono(meta, 10.5, theme::TEXT_TERTIARY)).truncate())
                .on_hover_text(full_meta);
        }
    }

    if state.loading && !has_content {
        body.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(12.0).color(theme::ACCENT));
            ui.label(theme::body("Loading preview…"));
        });
    }
    if let Some(error) = state.error {
        tone_strip(
            &mut body,
            layout,
            26.0,
            theme::ERROR_TINT,
            theme::ERROR,
            &sanitize_display(error, 400),
            sanitize_display(error, 700),
        );
        body.add_space(4.0);
    }
    if let Some(media) = media {
        let output = media.ui(&mut body);
        if output.source_requested {
            // The source of an SVG is the document: the editor when it can be
            // edited, otherwise the read-only text or its safe message.
            match (editor, state.document) {
                (Some(editor), _) => {
                    let rect = body.available_rect_before_wrap();
                    editor.show(
                        &mut body,
                        &EditorParams {
                            id: all_ids.editor,
                            card_focus: ids.focus,
                            rect,
                            interactive,
                            paste,
                        },
                    );
                }
                (None, Some(document)) => match file_view_mode(document, false) {
                    FileViewMode::ReadOnly => preview_code_ui(
                        &mut body,
                        document,
                        CodeView {
                            anchor_response: &focus_response,
                            menu_id: ids.focus.with("code-menu"),
                            has_path,
                            interactive,
                            line: read_only_line,
                        },
                        &mut result,
                    ),
                    FileViewMode::Empty => {
                        preview_empty_card(&mut body, document, layout);
                        file_view_surface_context_menu(
                            &mut body,
                            &focus_response,
                            body_rect,
                            ids.focus.with("surface-menu"),
                            None,
                            has_path,
                            interactive,
                            &mut result,
                        );
                    }
                    _ => {
                        preview_state_card(&mut body, document, layout);
                        file_view_surface_context_menu(
                            &mut body,
                            &focus_response,
                            body_rect,
                            ids.focus.with("surface-menu"),
                            None,
                            has_path,
                            interactive,
                            &mut result,
                        );
                    }
                },
                (None, None) => {}
            }
        } else {
            file_view_surface_context_menu(
                &mut body,
                &focus_response,
                body_rect,
                ids.focus.with("media-menu"),
                None,
                has_path,
                interactive,
                &mut result,
            );
        }
        return result;
    }
    let Some(document) = state.document else {
        return result;
    };
    if let (Some(parts), Some(_)) = (markup.as_mut(), markup_mode) {
        if *parts.mode == DocMode::Rendered {
            let produced = parts.view.ui(&mut body, &RenderedParams { interactive });
            if produced.link.is_some() {
                *parts.link = produced.link;
                if let Some(raw) = parts.raw.as_deref_mut() {
                    *raw = produced.raw;
                }
            }
            if produced.escape {
                body.memory_mut(|memory| memory.request_focus(ids.focus));
            }
            return result;
        }
    }
    match file_view_mode(document, editor.is_some()) {
        FileViewMode::Message => {
            preview_state_card(&mut body, document, layout);
            file_view_surface_context_menu(
                &mut body,
                &focus_response,
                body_rect,
                ids.focus.with("surface-menu"),
                None,
                has_path,
                interactive,
                &mut result,
            );
        }
        FileViewMode::Editable => {
            if let Some(editor) = editor {
                let rect = body.available_rect_before_wrap();
                editor.show(
                    &mut body,
                    &EditorParams {
                        id: all_ids.editor,
                        card_focus: ids.focus,
                        rect,
                        interactive,
                        paste,
                    },
                );
            }
        }
        FileViewMode::Empty => {
            preview_empty_card(&mut body, document, layout);
            file_view_surface_context_menu(
                &mut body,
                &focus_response,
                body_rect,
                ids.focus.with("surface-menu"),
                None,
                has_path,
                interactive,
                &mut result,
            );
        }
        FileViewMode::ReadOnly => preview_code_ui(
            &mut body,
            document,
            CodeView {
                anchor_response: &focus_response,
                menu_id: ids.focus.with("code-menu"),
                has_path,
                interactive,
                line: read_only_line,
            },
            &mut result,
        ),
    }
    result
}

/// The info text of the thin row, on one line in `rect`, elided with `…` where
/// it does not fit. It is placed by the center of its box, the way the
/// toggle's labels are, so that they share one vertical center.
fn paint_info_text(ui: &mut Ui, rect: egui::Rect, id: egui::Id, text: &str) {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat::simple(FontId::monospace(10.5), theme::TEXT_TERTIARY),
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width());
    let galley = ui.painter().layout_job(job);
    let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    let shown = egui::Rect::from_min_size(pos, galley.size());
    ui.painter().galley(pos, galley, theme::TEXT_TERTIARY);
    ui.interact(shown.intersect(rect), id, Sense::hover())
        .on_hover_text(text);
}

/// Seconds a shown document is read again before a mark says so.
const READING_MARK_AFTER: f64 = 1.0;
/// Side of that mark, which is in the padding at the left of the thin row.
const READING_MARK: f32 = 7.0;

/// The mark that a shown document is being read again for long. It is in the
/// padding `pad` of the thin row `row`, so that nothing moves for it.
fn reading_mark_ui(ui: &mut Ui, row: egui::Rect, pad: f32, id: egui::Id, reading: bool) {
    if !reading {
        ui.data_mut(|data| data.remove::<f64>(id));
        return;
    }
    let now = ui.input(|input| input.time);
    let since = ui.data_mut(|data| *data.get_temp_mut_or(id, now));
    let left = READING_MARK_AFTER - (now - since);
    if left > 0.0 {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(left));
        return;
    }
    let center = egui::pos2(row.left() + pad / 2.0, row.center().y);
    let rect = egui::Rect::from_center_size(center, egui::Vec2::splat(READING_MARK));
    egui::Spinner::new().color(theme::ACCENT).paint_at(ui, rect);
    let mark = ui
        .interact(rect, id, Sense::hover())
        .on_hover_text("Still reading the file\u{2026}");
    mark.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::ProgressIndicator,
            true,
            "Still reading the file",
        )
    });
}

/// What the toggle of the thin row reports for a frame.
struct ToggleOutcome {
    /// The face the user asked for: `true` for `Source`.
    clicked: Option<bool>,
    /// The left edge of the toggle, where the info text must end.
    left: f32,
}

/// The `Rendered` | `Source` segmented control at the right end of the thin
/// row `row`. Both segments keep their place whichever is selected; `Source`
/// is left out when the file has no source to show.
fn file_toggle_ui(
    ui: &mut Ui,
    row: egui::Rect,
    pad: f32,
    salt: egui::Id,
    source_shown: bool,
    source_available: bool,
) -> ToggleOutcome {
    let labels: &[&str] = if source_available {
        &["Rendered", "Source"]
    } else {
        &["Rendered"]
    };
    let ids: Vec<egui::Id> = labels.iter().map(|label| salt.with(label)).collect();
    let selected = usize::from(source_shown && source_available);
    let outcome = theme::row_segmented(ui, row, row.right() - pad, &ids, labels, selected);
    ToggleOutcome {
        clicked: outcome.clicked.map(|index| index == 1),
        left: outcome.left,
    }
}

/// The one info text of the thin row. Text files and Markdown or HTML show
/// the text facts. An SVG shows its picture facts while rendered and the text
/// facts beside its source.
fn file_info_text(
    document: Option<&PreviewDocument>,
    editor: Option<&EditorView>,
    media: Option<&mut MediaView>,
    compact: bool,
    file_size: Option<u64>,
) -> Option<String> {
    let text_facts = || {
        document.map(|document| match editor {
            Some(editor) => preview_meta_with(document, compact, editor.line_count(), file_size),
            None => preview_meta(document, compact),
        })
    };
    match media {
        Some(media) => match media.svg().map(crate::media_view::SvgContent::mode) {
            Some(SvgMode::Source) => text_facts().or_else(|| media.info_line()),
            _ => media.info_line(),
        },
        None => text_facts(),
    }
}

/// The state of the file view body, for its header label.
fn file_view_label_state(
    editing: bool,
    media: Option<&MediaView>,
    document: Option<&PreviewDocument>,
    markup_mode: Option<DocMode>,
) -> FileViewState {
    match markup_mode {
        Some(DocMode::Rendered) => return FileViewState::Rendered,
        Some(DocMode::Source) => return FileViewState::Source { editing },
        None => {}
    }
    if let Some(media) = media {
        return match media.svg().map(crate::media_view::SvgContent::mode) {
            Some(SvgMode::Rendered) => FileViewState::Rendered,
            Some(SvgMode::Source) => FileViewState::Source { editing },
            None => FileViewState::Media,
        };
    }
    match document {
        None => FileViewState::Loading,
        Some(document) => match file_view_mode(document, editing) {
            FileViewMode::Editable => FileViewState::Text { editing: true },
            FileViewMode::Message => FileViewState::Message,
            FileViewMode::ReadOnly | FileViewMode::Empty => FileViewState::Text { editing: false },
        },
    }
}

/// What the body of the file view shows. Every arm of the file view body
/// dispatch is one of these; the media and diff views add theirs here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileViewMode {
    /// A text document with an editor.
    Editable,
    /// A text document that is shown, not edited.
    ReadOnly,
    /// A text file with no content.
    Empty,
    /// A safe message: binary, too large, unreadable or unavailable.
    Message,
}

fn file_view_mode(document: &PreviewDocument, has_editor: bool) -> FileViewMode {
    if !document.is_text() {
        FileViewMode::Message
    } else if has_editor {
        FileViewMode::Editable
    } else if document.lines.is_empty() {
        FileViewMode::Empty
    } else {
        FileViewMode::ReadOnly
    }
}

/// Height of the notice band under the header.
const NOTICE_BAND_HEIGHT: f32 = 30.0;

/// The words of a notice and the answers it offers.
fn notice_parts(notice: &Notice) -> (String, &'static [NoticeAction], bool) {
    match notice {
        Notice::DiskChanged => (
            "This file changed on disk.".to_owned(),
            &[NoticeAction::Reload, NoticeAction::KeepMyEdits],
            false,
        ),
        Notice::Conflict => (
            "The file changed on disk since you opened it. Overwrite it with your version?"
                .to_owned(),
            &[NoticeAction::Overwrite, NoticeAction::CancelOverwrite],
            false,
        ),
        Notice::Deleted => (
            "This file no longer exists. Save recreates it.".to_owned(),
            &[],
            false,
        ),
        Notice::SaveFailed(reason) => (
            format!("Not saved: {}", sanitize_display(reason, 300)),
            &[NoticeAction::Dismiss],
            true,
        ),
        Notice::NeedsUpdatedHelper => (
            "Saving needs the updated server helper.".to_owned(),
            &[],
            false,
        ),
        Notice::KeptRootUnavailable => (
            crate::unsaved::REASON_KEPT_ROOT_UNAVAILABLE.to_owned(),
            &[],
            true,
        ),
    }
}

fn notice_action_label(action: NoticeAction) -> &'static str {
    match action {
        NoticeAction::Reload => "Reload",
        NoticeAction::KeepMyEdits => "Keep my edits",
        NoticeAction::Overwrite => "Overwrite",
        NoticeAction::CancelOverwrite => "Cancel",
        NoticeAction::Dismiss => "Dismiss",
    }
}

/// Stable widget id of a notice band action, scoped by the card's focus id.
pub(crate) fn notice_action_id(card_focus: egui::Id, action: NoticeAction) -> egui::Id {
    card_focus.with(("notice-action", notice_action_label(action)))
}

/// The band inside the file view card that says the file changed on disk,
/// that a save would overwrite, that the file is gone, or why a save failed,
/// with the actions that answer it.
fn notice_band_ui(
    ui: &mut Ui,
    rect: egui::Rect,
    notice: &Notice,
    card_focus: egui::Id,
    layout: &theme::Layout,
) -> Option<NoticeAction> {
    let (text, actions, is_error) = notice_parts(notice);
    let (fill, tone) = if is_error {
        (theme::ERROR_TINT, theme::ERROR)
    } else {
        (theme::WARNING_TINT, theme::WARNING)
    };
    ui.painter().rect_filled(rect, 0.0, fill);
    ui.painter().rect_filled(
        egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
        0.0,
        tone,
    );
    let content = rect.shrink2(egui::vec2(layout.header_padding_x, 0.0));
    let mut chosen = None;
    let mut right = ui.new_child(
        UiBuilder::new()
            .max_rect(content)
            .layout(egui::Layout::right_to_left(Align::Center)),
    );
    for action in actions.iter().rev() {
        let answer = theme::ghost_action(
            &mut right,
            notice_action_id(card_focus, *action),
            notice_action_label(*action),
            false,
            layout.button_height,
            fill,
        );
        if answer.activated {
            chosen = Some(*action);
        }
    }
    let left_rect = egui::Rect::from_min_max(
        content.min,
        egui::pos2(
            (right.min_rect().left() - 8.0).max(content.left()),
            content.bottom(),
        ),
    );
    let mut left = ui.new_child(
        UiBuilder::new()
            .max_rect(left_rect)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    left.add(
        egui::Label::new(
            RichText::new(&text)
                .font(FontId::proportional(11.0))
                .color(tone),
        )
        .truncate(),
    )
    .on_hover_text(text);
    chosen
}

/// The dot that says the document has unsaved changes. A shape, not only a
/// color, with the same words as its tooltip and its accessible name.
fn paint_unsaved_dot(ui: &mut Ui, id: egui::Id) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), Sense::hover());
    let response = ui.interact(rect, id, Sense::hover());
    ui.painter()
        .circle_filled(rect.center(), 3.5, theme::WARNING);
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, UNSAVED_CHANGES_LABEL));
    response.on_hover_text(UNSAVED_CHANGES_LABEL);
}

/// Name of the unsaved-changes indicator.
pub const UNSAVED_CHANGES_LABEL: &str = "Unsaved changes";

/// Empty space between the folders target and the source-control target.
pub(crate) const HEADER_ICON_GAP: f32 = 4.0;

/// Width reserved at the header's right edge for the view icons, the gap
/// between them, and the gap before them. Otherwise nothing.
fn header_icon_reserve(icon_extent: f32, spacing: f32, show_icon: bool) -> f32 {
    if show_icon {
        icon_extent * 2.0 + HEADER_ICON_GAP + spacing
    } else {
        0.0
    }
}

/// Pixel width left for the root name after the section label, the item gap,
/// and — when shown — both header icons plus the gap before them.
fn root_name_width(
    label_right: f32,
    content_right: f32,
    spacing: f32,
    icon_extent: f32,
    show_icon: bool,
) -> f32 {
    let reserve = header_icon_reserve(icon_extent, spacing, show_icon);
    let name_left = label_right + spacing;
    let name_right = content_right - reserve;
    (name_right - name_left).max(0.0)
}

/// Paint one ellipsized header string inside `clip`. Returns the text hit rect.
///
/// `hover` attaches the tooltip. Pass `None` when a wider hit target owns it.
fn paint_clipped_label(
    ui: &mut Ui,
    clip: egui::Rect,
    left: f32,
    text: &str,
    max_width: f32,
    id: egui::Id,
    hover: Option<&str>,
) -> egui::Rect {
    if max_width < 1.0 || text.is_empty() {
        return egui::Rect::from_min_size(egui::pos2(left, clip.center().y), egui::Vec2::ZERO);
    }
    let painter = ui.painter().with_clip_rect(clip);
    let galley = theme::paint_ellipsized_centered(
        &painter,
        left,
        clip.center().y,
        text,
        FontId::monospace(10.5),
        theme::TEXT_TERTIARY,
        max_width,
    );
    let text_rect = egui::Rect::from_min_size(
        egui::pos2(left, clip.center().y - galley.size().y / 2.0),
        galley.size(),
    );
    if let Some(hover) = hover {
        ui.interact(text_rect, id, Sense::hover())
            .on_hover_text(sanitize_display(hover, 600));
    }
    text_rect
}

/// First 8 characters of `rev-parse --short=8 HEAD`, or the whole string if shorter.
fn visible_commit_id(abbrev: Option<&str>) -> String {
    abbrev
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.chars().take(8).collect())
        .unwrap_or_default()
}

fn source_control_head_label(
    branch: Option<&str>,
    detached: bool,
    commit_abbrev: Option<&str>,
) -> String {
    if detached {
        visible_commit_id(commit_abbrev)
    } else {
        branch
            .map(str::trim)
            .filter(|branch| !branch.is_empty())
            .unwrap_or("")
            .to_owned()
    }
}

/// Folder name for the linked-worktree icon tooltip.
fn linked_worktree_folder(linked: bool, directory_name: Option<&str>) -> Option<String> {
    if !linked {
        return None;
    }
    directory_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

fn linked_worktree_hover(name: &str) -> String {
    format!("{name} is a linked worktree")
}

/// Hover text for the head line.
///
/// An attached line hovers as itself. A detached line shows the commit subject,
/// or the visible id when the subject is empty. A longer abbreviation and the
/// full visible line stay in the hover when they add text the subject does not.
fn source_control_head_hover(
    line: &str,
    detached: bool,
    commit_abbrev: Option<&str>,
    commit_subject: Option<&str>,
) -> String {
    if !detached {
        return line.to_owned();
    }
    let abbrev = commit_abbrev
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let id = visible_commit_id(abbrev);
    let subject = commit_subject
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let mut parts: Vec<String> = Vec::new();
    if let Some(subject) = subject {
        parts.push(subject.to_owned());
    } else if !id.is_empty() {
        parts.push(id);
    }
    if let Some(abbrev) = abbrev {
        if abbrev.chars().count() > 8 && !parts.iter().any(|part| part.contains(abbrev)) {
            parts.push(abbrev.to_owned());
        }
    }
    if !line.is_empty() && !parts.iter().any(|part| part.contains(line)) {
        parts.push(line.to_owned());
    }
    parts.join("\n")
}

pub(crate) fn quiet_line(text: &str) -> RichText {
    RichText::new(text)
        .font(FontId::proportional(12.5))
        .color(theme::TEXT_TERTIARY)
}

const SOURCE_CONTROL: &str = "Source Control";

/// What the tooltip of the source-control icon tells below its name.
struct SourceControlTooltip {
    /// Titles and row counts of the sections with changes, in section order.
    sections: Vec<(&'static str, usize)>,
    /// `{ahead} to push` and `{behind} to pull`.
    sync: Vec<String>,
}

impl SourceControlTooltip {
    /// `count` gives the rows of the sections with a title.
    fn new(count: impl Fn(&str) -> usize, sync: Vec<String>) -> Self {
        let titles = [
            crate::worktree::GROUP_MERGE,
            crate::worktree::GROUP_STAGED,
            crate::worktree::GROUP_CHANGES,
            crate::worktree::GROUP_UNTRACKED,
        ];
        let sections = titles.map(|title| (title, count(title)));
        Self {
            sections: sections.into_iter().filter(|(_, n)| *n > 0).collect(),
            sync,
        }
    }

    fn attach(&self, response: egui::Response) {
        if self.sections.is_empty() && self.sync.is_empty() {
            response.on_hover_text(SOURCE_CONTROL);
        } else {
            response.on_hover_ui(|ui| self.show(ui));
        }
    }

    fn show(&self, ui: &mut Ui) {
        tooltip::begin(ui);
        tooltip::title(ui, SOURCE_CONTROL, |ui, icon| {
            let glyph = theme::IconGlyph::SourceControl;
            theme::paint_icon(ui.painter(), icon, glyph, theme::TEXT_SECONDARY);
        });
        for (title, count) in &self.sections {
            let color = match *title {
                crate::worktree::GROUP_MERGE => theme::ERROR,
                crate::worktree::GROUP_STAGED => theme::INFO,
                crate::worktree::GROUP_CHANGES => theme::WARNING,
                _ => theme::SUCCESS,
            };
            tooltip::text(ui, &format!("{title} ({count})"), color, |ui, icon| {
                ui.painter().circle_filled(icon.center(), 3.0, color);
            });
        }
        if !self.sync.is_empty() {
            let sync = self.sync.join(" · ");
            tooltip::text(ui, &sync, theme::TEXT_SECONDARY, |ui, icon| {
                let glyph = theme::IconGlyph::Refresh;
                theme::paint_icon(ui.painter(), icon, glyph, theme::TEXT_SECONDARY);
            });
        }
    }
}

fn source_control_tooltip(status: Option<&GitStatusSnapshot>) -> SourceControlTooltip {
    let count = |title: &str| {
        let groups = status.into_iter().flat_map(|status| &status.groups);
        let groups = groups.filter(|group| group.title == title);
        groups.map(|group| group.rows.len()).sum()
    };
    let sync = status.and_then(|status| status.sync.as_ref());
    SourceControlTooltip::new(count, git_sync_view::tooltip_parts_of(sync))
}

fn source_control_rings(status: Option<&GitStatusSnapshot>) -> theme::SourceControlRings {
    let Some(status) = status else {
        return theme::SourceControlRings::default();
    };
    let mut rings = theme::SourceControlRings::default();
    for group in &status.groups {
        for row in &group.rows {
            match row.kind {
                ChangeKind::New => rings.highest = Some(theme::SUCCESS),
                ChangeKind::Modified => rings.middle = Some(theme::WARNING),
                ChangeKind::Deleted | ChangeKind::Conflict => rings.lowest = Some(theme::ERROR),
                ChangeKind::Renamed => {}
            }
        }
    }
    rings
}

pub(crate) fn change_kind_color(kind: ChangeKind) -> Color32 {
    match kind {
        ChangeKind::New => theme::SUCCESS,
        ChangeKind::Modified => theme::WARNING,
        ChangeKind::Deleted | ChangeKind::Conflict => theme::ERROR,
        ChangeKind::Renamed => theme::INFO,
    }
}

/// Kinds for file paths that already appear in the status list.
///
/// Directory entries stay on the folder map. A deleted path that is not a
/// tree row is recorded here only as a mark; the tree never inserts a row.
fn file_status_marks(status: &GitStatusSnapshot) -> BTreeMap<PathBuf, FolderMark> {
    let mut kinds: BTreeMap<PathBuf, BTreeSet<ChangeKind>> = BTreeMap::new();
    for group in &status.groups {
        for row in &group.rows {
            if row.is_directory {
                continue;
            }
            kinds.entry(row.path.clone()).or_default().insert(row.kind);
        }
    }
    kinds
        .into_iter()
        .map(|(path, kinds)| {
            (
                path,
                FolderMark {
                    kinds: kinds.into_iter().collect(),
                },
            )
        })
        .collect()
}

fn folder_mark_color(mark: &FolderMark) -> Color32 {
    if mark.is_mixed() {
        theme::ACCENT
    } else {
        mark.single()
            .map(change_kind_color)
            .unwrap_or(theme::ACCENT)
    }
}

fn change_kinds_color(kinds: &[ChangeKind]) -> Color32 {
    if kinds.len() > 1 {
        theme::ACCENT
    } else {
        kinds
            .first()
            .copied()
            .map(change_kind_color)
            .unwrap_or(theme::ACCENT)
    }
}

/// 6px kind dot. The hover strip is the full row height and at least 28px wide,
/// ending at the row's right edge. The tooltip is anchored at the dot, not the strip.
///
/// Returns whether the pointer is in that strip, so the row can skip its path tooltip.
pub(crate) fn paint_status_dot(
    ui: &mut Ui,
    id: egui::Id,
    row: egui::Rect,
    center: egui::Pos2,
    color: Color32,
    tooltip: &str,
) -> bool {
    ui.painter().circle_filled(center, 3.0, color);
    let width = STATUS_DOT_HIT_WIDTH.min(row.width());
    let hit = egui::Rect::from_min_max(
        egui::pos2(row.right() - width, row.top()),
        row.right_bottom(),
    );
    let response = ui.interact(hit, id, Sense::hover());
    let pointer_in_strip = response.contains_pointer();
    if pointer_in_strip {
        // `on_hover_text` would anchor to this strip. Pin the tooltip to the dot.
        egui::Popup::from_response(&response)
            .kind(egui::PopupKind::Tooltip)
            .at_position(center)
            .gap(4.0)
            .sense(Sense::hover())
            .interactable(false)
            .show(|ui| {
                ui.set_max_width(ui.spacing().tooltip_width);
                ui.label(tooltip);
            });
    }
    pointer_in_strip
}

pub(crate) fn paint_card_header(ui: &Ui, rect: egui::Rect, layout: &theme::Layout, fill: Color32) {
    let radius = CornerRadius {
        nw: layout.card_radius,
        ne: layout.card_radius,
        sw: 0,
        se: 0,
    };
    ui.painter().rect_filled(rect, radius, fill);
    ui.painter().line_segment(
        [
            egui::pos2(rect.left(), rect.bottom() - 0.5),
            egui::pos2(rect.right(), rect.bottom() - 0.5),
        ],
        Stroke::new(1.0, theme::BORDER_HEADER),
    );
}

/// Paint a file or folder theme icon in the 16px slot centered on `center`.
///
/// The image keeps the default white tint, so the upstream artwork is drawn
/// exactly as shipped in every row state.
pub(crate) fn paint_entry_icon(ui: &Ui, center: egui::Pos2, icon: explorer_icons::IconId) {
    paint_entry_icon_sized(ui, center, ENTRY_ICON_SIZE, icon);
}

/// The same `side` points large.
pub(crate) fn paint_entry_icon_sized(
    ui: &Ui,
    center: egui::Pos2,
    side: f32,
    icon: explorer_icons::IconId,
) {
    let rect = egui::Rect::from_center_size(center, egui::Vec2::splat(side));
    egui::Image::from_bytes(icon.uri(), icon.bytes()).paint_at(ui, rect);
}

pub(crate) fn tone_strip(
    ui: &mut Ui,
    layout: &theme::Layout,
    height: f32,
    fill: Color32,
    tone: Color32,
    text: &str,
    tooltip: String,
) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height.max(24.0)),
        Sense::hover(),
    );
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        fill,
        Stroke::NONE,
        StrokeKind::Inside,
    );
    ui.painter().rect_filled(
        egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
        CornerRadius::same(2),
        tone,
    );
    let _ = layout;
    ui.painter().text(
        egui::pos2(rect.left() + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        "!",
        FontId::proportional(10.5),
        tone,
    );
    theme::paint_ellipsized(
        ui.painter(),
        egui::pos2(rect.left() + 20.0, rect.center().y - 7.0),
        text,
        FontId::proportional(10.5),
        tone,
        (rect.width() - 28.0).max(20.0),
    );
    response.on_hover_text(tooltip);
}

fn preview_meta(document: &PreviewDocument, compact: bool) -> String {
    preview_meta_with(document, compact, document.line_count(), document.size)
}

/// The meta line for a document whose line count and size are not the loaded
/// ones, as while it is being edited.
fn preview_meta_with(
    document: &PreviewDocument,
    compact: bool,
    line_count: usize,
    size: Option<u64>,
) -> String {
    let size = size
        .map(theme::format_bytes)
        .unwrap_or_else(|| "size unknown".to_owned());
    let lines = if line_count == 1 {
        "1 line".to_owned()
    } else {
        format!("{line_count} lines")
    };
    if compact {
        return format!("{size} · {lines}");
    }
    let syntax = document
        .syntax
        .as_deref()
        .map(|syntax| {
            let mut characters = syntax.chars();
            match characters.next() {
                Some(first) => first.to_uppercase().collect::<String>() + characters.as_str(),
                None => "Plain text".to_owned(),
            }
        })
        .unwrap_or_else(|| "Plain text".to_owned());
    format!("{size} · {syntax} · {lines}")
}

fn preview_state_card(ui: &mut Ui, document: &PreviewDocument, layout: &theme::Layout) {
    let (fill, tone) = match document.kind {
        PreviewKind::Binary | PreviewKind::TooLarge => (theme::WARNING_TINT, theme::WARNING),
        _ => (theme::ERROR_TINT, theme::ERROR),
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, tone))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.label(
                RichText::new(preview_kind_heading(document.kind))
                    .font(FontId::proportional(13.0))
                    .color(tone),
            );
            if let Some(message) = &document.message {
                ui.label(theme::body(sanitize_display(message, 600)));
            }
            if let Some(size) = document.size {
                ui.label(theme::micro(theme::format_bytes(size)));
            }
            let _ = layout;
        });
}

fn preview_empty_card(ui: &mut Ui, document: &PreviewDocument, _layout: &theme::Layout) {
    egui::Frame::new()
        .fill(theme::BG_DEEP)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.label(
                RichText::new("Empty file")
                    .font(FontId::proportional(13.0))
                    .color(theme::TEXT_PRIMARY),
            );
            ui.label(theme::micro(theme::format_bytes(
                document.size.unwrap_or(0),
            )));
        });
}

#[allow(clippy::too_many_arguments)]
fn file_view_surface_context_menu(
    ui: &mut Ui,
    anchor_response: &egui::Response,
    rect: egui::Rect,
    id: egui::Id,
    document: Option<&PreviewDocument>,
    has_path: bool,
    interactive: bool,
    result: &mut PreviewCardResult,
) {
    let keyboard = interactive
        && anchor_response.has_focus()
        && ui.ctx().input(|input| {
            input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::Menu,
                        pressed: true,
                        ..
                    } | egui::Event::Key {
                        key: egui::Key::F10,
                        pressed: true,
                        modifiers: egui::Modifiers { shift: true, .. },
                        ..
                    }
                )
            })
        });
    let pointer = interactive
        && ui.rect_contains_pointer(rect)
        && ui.ctx().input(|input| input.pointer.secondary_clicked());
    let popup_id = id.with("popup");
    let from_keyboard_id = popup_id.with("keyboard");
    if keyboard || pointer {
        ui.ctx()
            .data_mut(|data| data.insert_temp(from_keyboard_id, keyboard && !pointer));
    }
    let anchored_to_widget = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(from_keyboard_id))
        .unwrap_or(false);
    let popup = egui::Popup::menu(anchor_response)
        .id(popup_id)
        .open_memory((keyboard || pointer).then_some(egui::SetOpenCommand::Bool(true)));
    let popup = if anchored_to_widget {
        popup.anchor(rect)
    } else {
        popup.at_pointer_fixed()
    };
    popup.show(|ui| {
        let labels: &[&str] = if document.is_some() {
            &["Copy All", "Copy Path", "Refresh"]
        } else {
            &["Copy Path", "Refresh"]
        };
        let menu_width = theme::context_menu_width(ui, labels);
        ui.set_width(menu_width);
        if let Some(doc) = document {
            let copy_all = theme::context_menu_action(
                ui,
                popup_id.with("copy-all"),
                "Copy All",
                !doc.lines.is_empty(),
                menu_width,
            );
            if copy_all.activated {
                ui.ctx().copy_text(document_text(doc));
                ui.close();
            }
        }
        let copy_path = theme::context_menu_action(
            ui,
            popup_id.with("copy-path"),
            "Copy Path",
            has_path,
            menu_width,
        );
        if copy_path.activated {
            result.copy_path = true;
            ui.close();
        }
        let refresh = theme::context_menu_action(
            ui,
            popup_id.with("refresh"),
            "Refresh",
            has_path,
            menu_width,
        );
        if refresh.activated {
            result.refresh = true;
            ui.close();
        }
    });
}

struct CodeView<'a> {
    anchor_response: &'a egui::Response,
    menu_id: egui::Id,
    has_path: bool,
    interactive: bool,
    line: Option<usize>,
}

fn preview_code_ui(
    ui: &mut Ui,
    document: &PreviewDocument,
    view: CodeView<'_>,
    result: &mut PreviewCardResult,
) {
    let CodeView {
        anchor_response,
        menu_id,
        has_path,
        interactive,
        line,
    } = view;
    let body_rect = ui.available_rect_before_wrap();
    if body_rect.width() <= GUTTER_WIDTH || body_rect.height() <= 0.0 {
        return;
    }
    let gutter_rect = egui::Rect::from_min_max(
        body_rect.min,
        egui::pos2(body_rect.left() + GUTTER_WIDTH, body_rect.bottom()),
    );
    let code_rect = egui::Rect::from_min_max(
        egui::pos2(gutter_rect.right(), body_rect.top()),
        body_rect.max,
    );
    let mut code_ui = ui.new_child(UiBuilder::new().max_rect(code_rect));
    code_ui.style_mut().wrap_mode = Some(TextWrapMode::Extend);
    // Rows are placed by hand at exactly `ROW_HEIGHT` and the gutter is painted
    // from the very offset the rows were placed with. `ScrollArea::show_rows`
    // was the cause of a bug here: it sizes its rows from the item spacing in
    // effect when it is called (the theme's 6 points) while the rows were
    // painted with none, so it asked for a quarter too few of them and the text
    // ended above the bottom of the viewport while the gutter, which counts in
    // `ROW_HEIGHT`, kept numbering lines. And the offset the scroll area returns
    // after the frame is one scroll step ahead of the rows painted in it, so
    // the gutter drifted from the text while scrolling.
    let scroll = ScrollArea::both().id_salt("made-preview-code");
    let scroll = match line {
        Some(line) => {
            scroll.vertical_scroll_offset((line.saturating_sub(1) as f32 * ROW_HEIGHT).max(0.0))
        }
        None => scroll,
    };
    let output = scroll
        .auto_shrink([false, false])
        .show_viewport(&mut code_ui, |ui, viewport| {
            let total = document.lines.len();
            ui.set_min_height(total as f32 * ROW_HEIGHT);
            let origin = ui.max_rect().min;
            let first = ((viewport.min.y / ROW_HEIGHT).floor().max(0.0) as usize).min(total);
            let last = (((viewport.max.y / ROW_HEIGHT).ceil().max(0.0) as usize) + 1).min(total);
            for (index, line) in document.lines.iter().enumerate().take(last).skip(first) {
                let mut job = LayoutJob::default();
                job.wrap.max_width = f32::INFINITY;
                if line.spans.is_empty() {
                    job.append(
                        " ",
                        0.0,
                        TextFormat {
                            font_id: FontId::monospace(13.0),
                            color: theme::TEXT_SECONDARY,
                            line_height: Some(ROW_HEIGHT),
                            ..Default::default()
                        },
                    );
                } else {
                    for span in &line.spans {
                        let color = Color32::from_rgb(span.color[0], span.color[1], span.color[2]);
                        job.append(
                            &span.text,
                            0.0,
                            TextFormat {
                                font_id: FontId::monospace(13.0),
                                color,
                                italics: span.italic,
                                underline: if span.underline {
                                    Stroke::new(1.0, color)
                                } else {
                                    Stroke::NONE
                                },
                                line_height: Some(ROW_HEIGHT),
                                ..Default::default()
                            },
                        );
                    }
                }
                let row = egui::Rect::from_min_size(
                    egui::pos2(origin.x, origin.y + index as f32 * ROW_HEIGHT),
                    egui::vec2(code_rect.width(), ROW_HEIGHT),
                );
                // `put` would center the line in its row, hiding the start of
                // a long one; a line starts at the gutter edge.
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(row)
                        .layout(egui::Layout::left_to_right(Align::Center)),
                    |ui| ui.add(Label::new(job).selectable(false)),
                );
            }
            viewport.min.y
        });

    // The gutter is painted after the code viewport and is clipped to its own
    // fixed column, so horizontal code scrolling never moves line numbers.
    let painter = ui.painter().with_clip_rect(gutter_rect);
    painter.rect_filled(gutter_rect, 0.0, theme::BG_DEEP);
    painter.line_segment(
        [
            egui::pos2(gutter_rect.right() - 0.5, gutter_rect.top()),
            egui::pos2(gutter_rect.right() - 0.5, gutter_rect.bottom()),
        ],
        Stroke::new(1.0, theme::BORDER_HEADER),
    );
    let offset = output.inner;
    let first = ((offset / ROW_HEIGHT).floor() as isize - 1).max(0) as usize;
    let visible = (gutter_rect.height() / ROW_HEIGHT).ceil() as usize + 3;
    let last = (first + visible).min(document.lines.len());
    for index in first..last {
        let top = output.inner_rect.top() + index as f32 * ROW_HEIGHT - offset;
        if top + ROW_HEIGHT < gutter_rect.top() || top > gutter_rect.bottom() {
            continue;
        }
        painter.text(
            egui::pos2(gutter_rect.right() - 8.0, top + 2.0),
            Align2::RIGHT_TOP,
            format!("{:>5}", index + 1),
            FontId::monospace(10.5),
            theme::TEXT_TERTIARY,
        );
    }
    file_view_surface_context_menu(
        ui,
        anchor_response,
        code_rect,
        menu_id,
        Some(document),
        has_path,
        interactive,
        result,
    );
}

fn preview_kind_heading(kind: PreviewKind) -> &'static str {
    match kind {
        PreviewKind::Binary => "Binary file",
        PreviewKind::TooLarge => "File too large",
        PreviewKind::InvalidUtf8 => "Unsupported text encoding",
        PreviewKind::Missing => "File unavailable",
        PreviewKind::Unreadable => "File unreadable",
        PreviewKind::Forbidden => "File outside the workspace",
        PreviewKind::Text => "Preview",
    }
}

fn root_error_message(path: &Path, error: &PathError) -> String {
    if let PathError::InvalidRoot { source, .. } = error {
        if matches!(
            source.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ) {
            return folder_gone_message(&path.display().to_string());
        }
    }
    sanitize_display(
        &format!(
            "The explorer cannot open {}: {error}",
            sanitize_display(&path.display().to_string(), 512)
        ),
        700,
    )
}

fn folder_gone_message(path: &str) -> String {
    format!(
        "This folder no longer exists: {}",
        sanitize_display(path, 512)
    )
}

/// Plain-text rendering helper used by tests: return the display text of a
/// document. It never interprets Markdown, HTML, or ANSI.
pub fn document_text(document: &PreviewDocument) -> String {
    document
        .lines
        .iter()
        .map(PreviewLine::text)
        .collect::<Vec<_>>()
        .join("\n")
}

/// What the remote explorer asked the owning tab to do. Paths stay remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteExplorerAction {
    SetMode(crate::remote_workspace::ExplorerMode),
    Expand(made_remote::protocol::RemotePath),
    Collapse(made_remote::protocol::RemotePath),
    Select(made_remote::protocol::RemotePath),
    SelectGit(made_remote::protocol::RemotePath),
    OpenPreview(made_remote::protocol::RemotePath),
    /// A row of `Merge Changes`: its file is opened where its conflict markers
    /// are.
    OpenConflicted(made_remote::protocol::RemotePath),
    /// A row of a git view section other than the merge one: its change is
    /// shown as a diff.
    OpenChange {
        path: made_remote::protocol::RemotePath,
        /// The section the row is listed under.
        title: &'static str,
        /// The previous path of a staged rename.
        original: Option<made_remote::protocol::RemotePath>,
        deleted: bool,
    },
    /// A file of a commit is shown at what the commit changed.
    OpenCommitFile(CommitFileOpen),
    /// User activated a worktree row in the `WORKTREES` section.
    PickWorktree(WorktreePick),
    /// User activated the `Session` return button in the peek strip.
    ReturnToSession,
    /// User dismissed the worktree-removal notice.
    DismissWorktreeNotice,
    RetryRoot,
}

struct RemoteRow {
    path: made_remote::protocol::RemotePath,
    name: String,
    depth: usize,
    kind: EntryKind,
    expanded: bool,
    selected: bool,
    tooltip: String,
    mark: Option<Vec<ChangeKind>>,
    icon: Option<explorer_icons::IconId>,
}

#[derive(Default)]
struct RemoteRows {
    rows: Vec<RemoteRow>,
}

#[derive(Default)]
pub struct RemoteExplorerCache {
    key: Option<(made_remote::protocol::RemotePath, u64)>,
    rows: RemoteRows,
    file_marks: std::collections::HashMap<made_remote::protocol::RemotePath, Vec<ChangeKind>>,
    /// The rows as the file operations see them, by display path.
    ops_rows: Vec<TreeRow>,
    /// The exact remote path of every listed row and of the root, by display
    /// path: what an operation on a row is sent as.
    paths: std::collections::HashMap<PathBuf, made_remote::protocol::RemotePath>,
    /// The environment a remote file operation passes where a local one
    /// passes its guard; never used to reach a file.
    env: Option<OpsEnv>,
    /// The git sync strip of the tab: what the coordinator says, what the
    /// user asked.
    sync: SyncUi,
}

impl RemoteExplorerCache {
    /// What the sync coordinator says of this tab, with whether another tab's
    /// sync operation, branch write or discard of the repository runs. Set by the owning tab each
    /// frame.
    pub fn set_sync_state(&mut self, state: SyncTabState, busy_elsewhere: bool) {
        self.sync.set_state(state, busy_elsewhere);
    }

    /// What the user asked of the sync coordinator since the last call.
    pub fn take_sync_requests(&mut self) -> Vec<SyncRequest> {
        self.sync.take_requests()
    }

    /// The exact remote path behind the display path of a listed row or the
    /// root.
    #[must_use]
    pub fn remote_path(&self, path: &Path) -> Option<made_remote::protocol::RemotePath> {
        self.paths.get(path).cloned()
    }
}

/// What a remote explorer frame offers beyond the tree: the branch list of
/// the head line, the file operations, Undo, and the worktrees section / peek strip.
#[derive(Default)]
pub struct RemoteExplorerExtras<'a> {
    pub branches: Option<&'a mut BranchSwitcher>,
    pub file_ops: Option<RemoteOpsContext<'a>>,
    /// The commit list below the changes, read on the server.
    pub history: Option<&'a mut CommitHistory>,
    /// Undo in the git view, answered by the server.
    pub discards: Option<&'a mut crate::discard_support::RemoteDiscards>,
    /// Collapsible `WORKTREES` section anchored at the bottom of `EXPLORER`.
    pub worktrees: Option<&'a mut WorktreeSection>,
    /// Context for the `24px` peek strip when peeking outside the session root.
    pub peek: Option<&'a PeekInfo>,
    /// Dismissible `WARNING_TINT` notice when a peeked remote worktree disappeared.
    pub worktree_notice: Option<&'a str>,
    /// Remote session root display path (for the mark of its row in `WORKTREES`).
    pub session_root: Option<&'a Path>,
}

/// What the remote explorer needs to offer file operations in one frame.
pub struct RemoteOpsContext<'a> {
    pub ops: &'a mut ExplorerFileOps,
    /// Whether deleting a path would throw away unsaved edits.
    pub loses_unsaved: &'a dyn Fn(&Path) -> bool,
}

impl ExplorerRowSource for RemoteRows {
    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn row(&self, index: usize) -> ExplorerRowView<'_> {
        let row = &self.rows[index];
        ExplorerRowView {
            name: Cow::Borrowed(&row.name),
            depth: row.depth,
            kind: row.kind,
            expanded: row.expanded,
            selected: row.selected,
            error: None,
            tooltip: RowTooltip::Text(&row.tooltip),
            mark: row.mark.as_deref().map(RowMark::Remote),
            icon: row.icon,
        }
    }

    fn selected_index(&self) -> Option<usize> {
        self.rows.iter().position(|row| row.selected)
    }
}

/// Presentation and interaction context for one remote Explorer frame.
#[derive(Debug, Clone, Copy)]
pub struct RemoteExplorerOptions {
    pub scope: egui::Id,
    pub native_backdrop: bool,
    /// Only a tab with a live remote connection can re-request its root.
    pub allow_root_retry: bool,
}

/// Draw a remote explorer from an already-applied projection through the same
/// card, header, row, and Git renderer used by the local Explorer. This
/// function does not read the host filesystem and does not start a local
/// watcher.
pub fn remote_explorer_ui(
    ui: &mut Ui,
    root: &made_remote::protocol::RemotePath,
    projection: &crate::remote_workspace::WorkspaceProjection,
    layout: &theme::Layout,
    options: RemoteExplorerOptions,
    cache: &mut RemoteExplorerCache,
) -> Vec<RemoteExplorerAction> {
    remote_explorer_ui_with(
        ui,
        root,
        projection,
        layout,
        options,
        cache,
        RemoteExplorerExtras::default(),
    )
}

/// [`remote_explorer_ui`] with the branch list of the head line. The list is
/// the same card as the local one; what it asks for is run on the server by
/// the owning tab.
pub fn remote_explorer_ui_with(
    ui: &mut Ui,
    root: &made_remote::protocol::RemotePath,
    projection: &crate::remote_workspace::WorkspaceProjection,
    layout: &theme::Layout,
    options: RemoteExplorerOptions,
    cache: &mut RemoteExplorerCache,
    extras: RemoteExplorerExtras<'_>,
) -> Vec<RemoteExplorerAction> {
    use crate::remote_workspace::{ExplorerMode, Freshness};
    let RemoteExplorerExtras {
        branches,
        file_ops,
        history,
        discards,
        worktrees,
        peek,
        worktree_notice,
        session_root,
    } = extras;
    let card_width = ui.available_width();

    let scope = options.scope;
    let native_backdrop = options.native_backdrop;
    let allow_root_retry = options.allow_root_retry;

    let git_view = projection.git_view.as_ref();
    let show_icon =
        projection.git_root_known || git_view.is_some_and(|git| git.worktree_name.is_some());
    let git_open = projection.mode == ExplorerMode::Git && show_icon;
    let header_root = if matches!(
        projection.root_state,
        Freshness::Loading | Freshness::Stale | Freshness::Unavailable(_)
    ) {
        projection.requested_root.as_ref().unwrap_or(root)
    } else {
        root
    };
    let git_header = git_view.map(remote_git_header);
    let sync = &mut cache.sync;
    let remote_sync = git_view.and_then(|git| git.sync.as_ref());
    // The strip needs a status read to have succeeded, and a branch.
    let sync_view = match git_view {
        Some(git) if git_open && git.has_status => {
            let key = remote_path_text(root);
            sync.card_view_of(
                Some(Path::new(&key)),
                remote_sync,
                git.branch.as_deref(),
                branches
                    .as_ref()
                    .is_some_and(|branches| branches.is_running())
                    || discards
                        .as_ref()
                        .is_some_and(|discards| discards.model().is_busy()),
            )
        }
        _ => None,
    };
    let root_full = sanitize_display(&remote_path_text(header_root), 900);
    let root_name = sanitize_display(&remote_root_name(header_root), 160);
    let mut root_unavailable = None;
    let root_failed = matches!(projection.root_state, Freshness::Unavailable(_));
    let tree = if git_open {
        ExplorerTreeBody::Empty
    } else if projection.root_gone && root_failed && allow_root_retry {
        ExplorerTreeBody::Error(folder_gone_message(&remote_path_text(
            projection.requested_root.as_ref().unwrap_or(header_root),
        )))
    } else if root_failed {
        // A failed pre-flight SSH stage or attach never painted data. Show the
        // bounded failure instead of a spinner or a partial/stale tree.
        root_unavailable = Some("Remote files unavailable".to_string());
        ExplorerTreeBody::Error(
            if allow_root_retry {
                "The remote folder did not open because the SSH attempt failed. Retry after the companion is available."
            } else {
                "The remote folder did not open because the SSH attempt failed. Reconnect after the companion is available."
            }
            .to_owned(),
        )
    } else {
        let directory = projection.directories.get(header_root).or_else(|| {
            projection
                .requested_root
                .as_ref()
                .and_then(|requested| projection.directories.get(requested))
        });
        let cache_key = (header_root.clone(), projection.revision);
        if cache.key.as_ref() != Some(&cache_key) {
            cache.rows.rows.clear();
            cache.file_marks = remote_file_marks(git_view);
            if let Some(directory) = directory {
                collect_remote_rows(
                    &directory.path,
                    projection,
                    git_view,
                    &cache.file_marks,
                    &mut cache.rows.rows,
                    0,
                );
            }
            cache.ops_rows.clear();
            cache.paths.clear();
            cache.paths.insert(
                crate::explorer_file_ops::remote_display_path(header_root),
                header_root.clone(),
            );
            for row in &cache.rows.rows {
                let display = crate::explorer_file_ops::remote_display_path(&row.path);
                cache.paths.insert(display.clone(), row.path.clone());
                cache.ops_rows.push(TreeRow {
                    path: display,
                    name: row.name.clone(),
                    depth: row.depth,
                    kind: row.kind,
                    expanded: row.expanded,
                    selected: row.selected,
                    error: None,
                });
            }
            cache.key = Some(cache_key);
        }
        match directory {
            None if matches!(projection.root_state, Freshness::Unavailable(_)) => {
                root_unavailable = Some("Remote directory unavailable".to_owned());
                ExplorerTreeBody::Empty
            }
            None => ExplorerTreeBody::Loading,
            Some(directory) => {
                if matches!(directory.freshness, Freshness::Unavailable(_)) {
                    root_unavailable = Some("Remote directory unavailable".to_owned());
                }
                if cache.rows.rows.is_empty() {
                    if matches!(directory.freshness, Freshness::Loading | Freshness::Stale) {
                        ExplorerTreeBody::Loading
                    } else {
                        ExplorerTreeBody::Empty
                    }
                } else {
                    ExplorerTreeBody::Rows(&cache.rows)
                }
            }
        }
    };
    let mut discards = discards.map(crate::discard_support::RemoteDiscards::parts_mut);
    let discard_rows = discards.as_ref().map_or(&[][..], |(_, rows)| *rows);
    let git = git_open.then(|| {
        remote_git_body(
            root,
            git_view,
            projection.git_selected.as_ref(),
            discard_rows,
        )
    });
    let discard_notice = discards
        .as_ref()
        .filter(|_| git_open)
        .and_then(|(state, rows)| {
            state
                .surface(&|row| rows.iter().any(|candidate| candidate.row_ref() == *row))
                .notice
        });
    if !git_open {
        if let Some((state, _)) = discards.as_mut() {
            state.cancel();
        }
    }
    let viewed_display = PathBuf::from(remote_path_text(root));
    let view = ExplorerCardView {
        git_open,
        show_icon,
        root_name: Some((root_name, root_full)),
        git_header: git_header.as_ref(),
        source_control_tooltip: remote_source_control_tooltip(git_view),
        source_control_rings: remote_source_control_rings(git_view),
        sync_carets: git_sync_view::carets_of(remote_sync),
        sync: sync_view.clone(),
        root_unavailable,
        tree,
        git,
        scroll_to_selection: false,
        retry_available: allow_root_retry,
        branch_ids: branches
            .as_ref()
            .filter(|_| git_open)
            .map(|_| BranchIds::new(scope)),
        branch_notice: branches
            .as_ref()
            .and_then(|branches| branches.notice().map(str::to_owned)),
        discard_notice,
        peek,
        worktree_notice,
        session_root: session_root.or(Some(viewed_display.as_path())),
        viewed_root: Some(viewed_display.as_path()),
    };
    let ops_root = crate::explorer_file_ops::remote_display_path(header_root);
    let ops_selection = projection
        .selected
        .as_ref()
        .map(crate::explorer_file_ops::remote_display_path);
    if cache.env.is_none() {
        cache.env = OpsEnv::for_remote();
    }
    let mut file_ops = file_ops;
    if git_open {
        // Files only: the git view offers no file operations.
        if let Some(context) = file_ops.as_mut() {
            context.ops.close_transient();
        }
    }
    let mut result = {
        let mut frame = file_ops
            .as_mut()
            .filter(|_| !git_open && !root_failed)
            .map(|context| OpsFrame {
                ops: &mut *context.ops,
                env: cache.env.as_ref(),
                rows: &cache.ops_rows,
                root: &ops_root,
                loses_unsaved: context.loses_unsaved,
                selection: ops_selection.as_deref(),
                scope,
            });
        let mut discard =
            discards
                .as_mut()
                .filter(|_| git_open)
                .map(|(state, rows)| DiscardFrame {
                    state,
                    rows,
                    ids: DiscardIds::new(scope),
                    gate_busy: false,
                });
        let result = explorer_card_ui(
            ui,
            &view,
            scope,
            native_backdrop,
            layout,
            frame.as_mut(),
            GitFrame {
                discard: discard.as_mut(),
                history,
            },
            worktrees,
        );
        if let Some(frame) = frame.as_mut() {
            frame.overlays_ui(ui.ctx());
        }
        result
    };
    if result.set_terminal_folder {
        if let Some(context) = file_ops.as_mut() {
            let viewed = peek.map(|peek| peek.viewed_path.clone());
            context.ops.choose_terminal_folder(viewed);
        }
    }
    if result.discard_notice_dismissed {
        if let Some((state, _)) = discards.as_mut() {
            state.dismiss_result();
        }
    }
    {
        let asked = std::mem::take(&mut result.sync);
        if !asked.is_empty() {
            // The owning tab takes the requests on its next pass.
            ui.ctx().request_repaint();
        }
        for request in asked {
            sync.push(request);
        }
        if let Some(open) = result.sync_menu.take() {
            sync.open_menu(open);
        }
        match sync_view.as_ref() {
            Some(card) => sync.menu_ui(ui.ctx(), &SyncIds::new(scope), card),
            None => sync.close_menu(),
        }
    }
    if let Some(branches) = branches {
        if result.branch_notice_dismissed {
            branches.dismiss_notice();
        }
        match result.head.filter(|_| git_open) {
            Some(head) => {
                if head.activated {
                    let pointer = ui.input(|input| input.pointer.any_click());
                    branches.toggle_from(pointer);
                }
                if branches.is_open() {
                    let width = (card_width - 16.0).clamp(180.0, 320.0);
                    branches.popup_ui(ui.ctx(), &BranchIds::new(scope), head.rect, width);
                }
            }
            None => branches.close(),
        }
    }
    let mut actions = Vec::new();
    if projection.mode == ExplorerMode::Git && !show_icon {
        actions.push(RemoteExplorerAction::SetMode(ExplorerMode::Files));
    }
    if let Some(switch) = result.switch {
        actions.push(RemoteExplorerAction::SetMode(match switch {
            ExplorerViewKind::Files => ExplorerMode::Files,
            ExplorerViewKind::Git => ExplorerMode::Git,
        }));
    }
    if result.retry {
        actions.push(RemoteExplorerAction::RetryRoot);
    }
    if result.worktree_notice_dismissed {
        actions.push(RemoteExplorerAction::DismissWorktreeNotice);
    }
    if result.return_to_session {
        actions.push(RemoteExplorerAction::ReturnToSession);
    }
    if let Some(pick) = result.worktree_pick.take() {
        actions.push(RemoteExplorerAction::PickWorktree(pick));
    }
    if let Some(action) = result.row {
        let index = match action {
            ExplorerRowAction::Click(index)
            | ExplorerRowAction::Select(index)
            | ExplorerRowAction::Mark(index)
            | ExplorerRowAction::Toggle(index)
            | ExplorerRowAction::Activate(index) => index,
        };
        if let Some(row) = cache.rows.rows.get(index) {
            let toggles = matches!(
                action,
                ExplorerRowAction::Click(_)
                    | ExplorerRowAction::Toggle(_)
                    | ExplorerRowAction::Activate(_)
            );
            actions.push(RemoteExplorerAction::Select(row.path.clone()));
            if toggles && row.kind == EntryKind::Directory {
                actions.push(if row.expanded {
                    RemoteExplorerAction::Collapse(row.path.clone())
                } else {
                    RemoteExplorerAction::Expand(row.path.clone())
                });
            } else if matches!(
                action,
                ExplorerRowAction::Click(_) | ExplorerRowAction::Activate(_)
            ) && row.kind == EntryKind::File
            {
                actions.push(RemoteExplorerAction::OpenPreview(row.path.clone()));
            }
        }
    }
    if let Some(open) = result.commit_file.take() {
        actions.push(RemoteExplorerAction::OpenCommitFile(open));
    }
    if let Some((group_index, row_index)) = result.git_row {
        if let Some(row) = git_view
            .and_then(|git| git.groups.get(group_index))
            .and_then(|group| group.rows.get(row_index))
        {
            actions.push(RemoteExplorerAction::SelectGit(row.path.clone()));
            if !row.directory {
                let title = git_view
                    .and_then(|git| git.groups.get(group_index))
                    .map_or("", |group| group.title);
                actions.push(if title == GROUP_MERGE {
                    RemoteExplorerAction::OpenConflicted(row.path.clone())
                } else if title.is_empty() {
                    RemoteExplorerAction::OpenPreview(row.path.clone())
                } else {
                    RemoteExplorerAction::OpenChange {
                        path: row.path.clone(),
                        title,
                        original: row.original.clone(),
                        deleted: row.kind == made_remote::git::ChangeKind::Deleted,
                    }
                });
            }
        }
    }
    actions
}

fn collect_remote_rows(
    path: &made_remote::protocol::RemotePath,
    projection: &crate::remote_workspace::WorkspaceProjection,
    git_view: Option<&crate::remote_workspace::RemoteGitView>,
    file_marks: &std::collections::HashMap<made_remote::protocol::RemotePath, Vec<ChangeKind>>,
    rows: &mut Vec<RemoteRow>,
    depth: usize,
) {
    use crate::remote_workspace::Freshness;
    use made_remote::protocol::{MAX_TREE_DEPTH, MAX_TREE_ROWS};
    if rows.len() >= MAX_TREE_ROWS {
        return;
    }
    let Some(directory) = projection.directories.get(path) else {
        return;
    };
    for entry in &directory.entries {
        if rows.len() >= MAX_TREE_ROWS {
            return;
        }
        if rows.len() + 1 >= MAX_TREE_ROWS {
            push_remote_limit_row(
                rows,
                path,
                depth,
                format!("Tree is limited to {MAX_TREE_ROWS} visible rows."),
            );
            return;
        }
        let name = remote_file_name(&entry.path);
        let expanded = projection.expanded.contains(&entry.path);
        let kind = remote_entry_kind(entry.kind);
        let mark = match kind {
            EntryKind::Directory => git_view
                .and_then(|git| git.folder_marks.get(&entry.path))
                .map(|kinds| kinds.iter().copied().map(remote_change_kind).collect()),
            EntryKind::File => file_marks.get(&entry.path).cloned(),
            _ => None,
        };
        let icon = explorer_icons::resolve(&name, kind, expanded);
        rows.push(RemoteRow {
            path: entry.path.clone(),
            name,
            depth,
            kind,
            expanded,
            selected: projection.selected.as_ref() == Some(&entry.path),
            tooltip: remote_path_text(&entry.path),
            mark,
            icon,
        });
        if expanded && kind == EntryKind::Directory {
            if depth + 1 > MAX_TREE_DEPTH {
                push_remote_limit_row(
                    rows,
                    &entry.path,
                    depth,
                    format!("Tree expansion is limited to {MAX_TREE_DEPTH} levels."),
                );
            } else {
                match projection.directories.get(&entry.path) {
                    Some(child) if matches!(child.freshness, Freshness::Unavailable(_)) => {
                        if rows.len() + 1 >= MAX_TREE_ROWS {
                            push_remote_limit_row(
                                rows,
                                &entry.path,
                                depth,
                                format!("Tree is limited to {MAX_TREE_ROWS} visible rows."),
                            );
                            return;
                        }
                        rows.push(RemoteRow {
                            path: entry.path.clone(),
                            name: remote_file_name(&entry.path),
                            depth: depth + 1,
                            kind: EntryKind::Error,
                            expanded: false,
                            selected: false,
                            tooltip: "Remote directory unavailable".to_owned(),
                            mark: None,
                            icon: None,
                        });
                    }
                    Some(_) => collect_remote_rows(
                        &entry.path,
                        projection,
                        git_view,
                        file_marks,
                        rows,
                        depth + 1,
                    ),
                    None => {}
                }
            }
        }
    }
    if directory.truncated && rows.len() < MAX_TREE_ROWS {
        if rows.len() + 1 >= MAX_TREE_ROWS {
            push_remote_limit_row(
                rows,
                path,
                depth,
                format!("Tree is limited to {MAX_TREE_ROWS} visible rows."),
            );
            return;
        }
        rows.push(RemoteRow {
            path: directory.path.clone(),
            name: "(listing truncated)".to_owned(),
            depth,
            kind: EntryKind::Error,
            expanded: false,
            selected: false,
            tooltip: format!(
                "Directory has more than {} entries; only the first {} are shown.",
                made_explorer::tree::MAX_DIR_ENTRIES,
                made_explorer::tree::MAX_DIR_ENTRIES
            ),
            mark: None,
            icon: None,
        });
    }
}

fn push_remote_limit_row(
    rows: &mut Vec<RemoteRow>,
    path: &made_remote::protocol::RemotePath,
    depth: usize,
    message: String,
) {
    if rows.len() >= made_remote::protocol::MAX_TREE_ROWS {
        return;
    }
    rows.push(RemoteRow {
        path: path.clone(),
        name: "(tree truncated)".to_owned(),
        depth,
        kind: EntryKind::Error,
        expanded: false,
        selected: false,
        tooltip: message,
        mark: None,
        icon: None,
    });
}

fn remote_entry_kind(kind: made_remote::protocol::EntryKind) -> EntryKind {
    match kind {
        made_remote::protocol::EntryKind::Directory => EntryKind::Directory,
        made_remote::protocol::EntryKind::File => EntryKind::File,
        made_remote::protocol::EntryKind::Symlink => EntryKind::Symlink,
        made_remote::protocol::EntryKind::Other => EntryKind::Other,
    }
}

fn remote_change_kind(kind: made_remote::git::ChangeKind) -> ChangeKind {
    match kind {
        made_remote::git::ChangeKind::New => ChangeKind::New,
        made_remote::git::ChangeKind::Modified => ChangeKind::Modified,
        made_remote::git::ChangeKind::Deleted => ChangeKind::Deleted,
        made_remote::git::ChangeKind::Renamed => ChangeKind::Renamed,
        made_remote::git::ChangeKind::Conflict => ChangeKind::Conflict,
    }
}

fn remote_file_marks(
    git: Option<&crate::remote_workspace::RemoteGitView>,
) -> std::collections::HashMap<made_remote::protocol::RemotePath, Vec<ChangeKind>> {
    let mut marks = std::collections::HashMap::new();
    let Some(git) = git else {
        return marks;
    };
    for group in &git.groups {
        for row in &group.rows {
            if row.directory {
                continue;
            }
            let kind = remote_change_kind(row.kind);
            let kinds = marks.entry(row.path.clone()).or_insert_with(Vec::new);
            if !kinds.contains(&kind) {
                kinds.push(kind);
                kinds.sort();
            }
        }
    }
    marks
}

fn remote_git_header(git: &crate::remote_workspace::RemoteGitView) -> GitHeader {
    GitHeader {
        show_icon: true,
        branch: git.branch.clone(),
        detached: git.detached,
        commit_abbrev: git.commit.clone(),
        commit_subject: git.subject.clone(),
        is_linked_worktree: git.linked_worktree,
        directory_name: git.worktree_name.clone(),
    }
}

fn remote_git_body(
    root: &made_remote::protocol::RemotePath,
    git_view: Option<&crate::remote_workspace::RemoteGitView>,
    selected: Option<&made_remote::protocol::RemotePath>,
    discard_rows: &[RowView],
) -> GitBodyView {
    use crate::remote_workspace::Freshness;
    let Some(git) = git_view else {
        return GitBodyView {
            has_status: false,
            failed: false,
            stale: false,
            groups: Vec::new(),
        };
    };
    let mut groups = Vec::new();
    let mut next = 0;
    for group in &git.groups {
        if group.rows.is_empty() {
            continue;
        }
        let rows = group
            .rows
            .iter()
            .map(|row| {
                // The discard row of exactly this row, or none.
                let undo = discard_rows
                    .get(next)
                    .is_some_and(|discard| discard.is_server_row(group.title, &row.path))
                    .then_some(next);
                next += 1;
                let name = remote_relative_text(root, &row.path);
                let name = if name.is_empty() {
                    remote_file_name(&row.path)
                } else {
                    name
                };
                let entry_kind = if row.directory {
                    EntryKind::Directory
                } else {
                    EntryKind::File
                };
                GitRowView {
                    name,
                    kind: remote_change_kind(row.kind),
                    selected: selected == Some(&row.path),
                    icon: explorer_icons::resolve(&remote_file_name(&row.path), entry_kind, false),
                    tooltip: remote_path_text(&row.path),
                    original: row
                        .original
                        .as_ref()
                        .map(|path| remote_relative_text(root, path)),
                    undo,
                }
            })
            .collect();
        groups.push(GitGroupView {
            title: group.title,
            rows,
        });
    }
    let unavailable = matches!(git.freshness, Freshness::Unavailable(_));
    let failed = !git.has_status && unavailable;
    GitBodyView {
        has_status: git.has_status,
        failed,
        stale: git.has_status && unavailable,
        groups,
    }
}

fn remote_source_control_tooltip(
    git: Option<&crate::remote_workspace::RemoteGitView>,
) -> SourceControlTooltip {
    let count = |title: &str| {
        let groups = git.into_iter().flat_map(|git| &git.groups);
        let groups = groups.filter(|group| group.title == title);
        groups.map(|group| group.rows.len()).sum()
    };
    let sync = git.and_then(|git| git.sync.as_ref());
    SourceControlTooltip::new(count, git_sync_view::tooltip_parts_of(sync))
}

fn remote_source_control_rings(
    git: Option<&crate::remote_workspace::RemoteGitView>,
) -> theme::SourceControlRings {
    let Some(git) = git else {
        return theme::SourceControlRings::default();
    };
    let mut rings = theme::SourceControlRings::default();
    for row in git.groups.iter().flat_map(|group| &group.rows) {
        match remote_change_kind(row.kind) {
            ChangeKind::New => rings.highest = Some(theme::SUCCESS),
            ChangeKind::Modified => rings.middle = Some(theme::WARNING),
            ChangeKind::Deleted | ChangeKind::Conflict => rings.lowest = Some(theme::ERROR),
            ChangeKind::Renamed => {}
        }
    }
    rings
}

fn remote_relative_text(
    root: &made_remote::protocol::RemotePath,
    path: &made_remote::protocol::RemotePath,
) -> String {
    let root_bytes = root.as_bytes();
    let path_bytes = path.as_bytes();
    let relative = if path_bytes == root_bytes {
        &[][..]
    } else if path_bytes.starts_with(root_bytes) {
        let start = if root_bytes == b"/" {
            1
        } else {
            root_bytes.len() + 1
        };
        path_bytes.get(start..).unwrap_or(&[])
    } else {
        path_bytes
    };
    String::from_utf8_lossy(relative).into_owned()
}

fn remote_root_name(path: &made_remote::protocol::RemotePath) -> String {
    let text = remote_path_text(path);
    text.rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(&text)
        .to_owned()
}

pub(crate) fn remote_path_text(path: &made_remote::protocol::RemotePath) -> String {
    crate::explorer_file_ops::remote_marked_text(path)
}

pub(crate) fn remote_file_name(path: &made_remote::protocol::RemotePath) -> String {
    let text = remote_path_text(path);
    text.rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or("remote")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::GitStatusRow;
    use std::fs;

    fn dummy_document(path: &Path) -> PreviewDocument {
        PreviewDocument {
            path: path.to_path_buf(),
            kind: PreviewKind::Text,
            size: Some(4),
            message: None,
            syntax: None,
            plain_text: true,
            lines: vec![PreviewLine {
                spans: vec![PreviewSpan {
                    text: "old".to_owned(),
                    color: [1, 2, 3],
                    bold: false,
                    italic: false,
                    underline: false,
                }],
            }],
        }
    }

    fn header_circles(output: &egui::FullOutput) -> Vec<egui::epaint::CircleShape> {
        fn visit(shape: &egui::Shape, circles: &mut Vec<egui::epaint::CircleShape>) {
            match shape {
                egui::Shape::Circle(circle) => circles.push(*circle),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        visit(shape, circles);
                    }
                }
                _ => {}
            }
        }
        let mut circles = Vec::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut circles);
        }
        // Icons of the body below round their line ends with circles too.
        circles.retain(|circle| circle.center.y < 34.0);
        circles
    }

    fn output_text(output: &egui::FullOutput) -> String {
        fn visit(shape: &egui::Shape, text: &mut String) {
            match shape {
                egui::Shape::Text(text_shape) => {
                    text.push_str(&text_shape.galley.job.text);
                    text.push('\n');
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        visit(shape, text);
                    }
                }
                _ => {}
            }
        }
        let mut text = String::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut text);
        }
        text
    }

    #[test]
    fn root_name_width_stops_before_the_icon_and_its_gap() {
        let width = root_name_width(80.0, 200.0, 8.0, 24.0, true);
        assert_eq!(width, 200.0 - 52.0 - 8.0 - 80.0 - 8.0);
        assert!(width + 80.0 + 8.0 <= 200.0 - 52.0 - 8.0);
        assert_eq!(root_name_width(80.0, 200.0, 8.0, 24.0, false), 112.0);
        assert_eq!(root_name_width(190.0, 200.0, 8.0, 24.0, true), 0.0);
    }

    #[test]
    fn source_control_head_uses_branch_or_commit_id_and_linked_folder_only_for_hover() {
        assert_eq!(source_control_head_label(Some("main"), false, None), "main");
        assert_eq!(
            source_control_head_label(Some("feat/worktree-repos-view"), false, None),
            "feat/worktree-repos-view"
        );
        assert_eq!(
            linked_worktree_folder(true, Some("linked")).as_deref(),
            Some("linked")
        );
        assert_eq!(
            linked_worktree_folder(true, Some("feature")).as_deref(),
            Some("feature")
        );
        assert_eq!(linked_worktree_folder(false, Some("main")), None);
        assert_eq!(linked_worktree_folder(true, Some("  ")), None);
        assert_eq!(
            source_control_head_label(None, true, Some("fb16d0ee")),
            "fb16d0ee"
        );
        assert!(!source_control_head_label(None, true, Some("fb16d0ee")).contains("Detached HEAD"));
        let hover = linked_worktree_hover("linked");
        assert!(hover.contains("linked"));
        assert!(hover.contains("linked worktree"));
        assert!(!hover.contains(" · "));
    }

    #[test]
    fn detached_head_hover_shows_subject_or_id_and_keeps_the_visible_line() {
        let line = source_control_head_label(None, true, Some("fb16d0ee"));
        let hover =
            source_control_head_hover(&line, true, Some("fb16d0ee"), Some("Fix the header"));
        assert_eq!(line, "fb16d0ee");
        assert!(hover.contains("Fix the header"));
        assert!(hover.contains("fb16d0ee"));
        assert!(!hover.contains("Detached HEAD"));
        assert!(!hover.contains("is a linked worktree"));

        let empty = source_control_head_hover(&line, true, Some("fb16d0ee"), Some("  "));
        assert!(empty.contains("fb16d0ee"));
        assert!(!empty.contains("Fix the header"));

        let linked = source_control_head_label(None, true, Some("fb16d0eeabcd"));
        let linked_hover =
            source_control_head_hover(&linked, true, Some("fb16d0eeabcd"), Some("Fix the header"));
        assert_eq!(linked, "fb16d0ee");
        assert_eq!(
            linked_worktree_folder(true, Some("linked")).as_deref(),
            Some("linked")
        );
        assert!(linked_hover.contains("Fix the header"));
        assert!(linked_hover.contains("fb16d0eeabcd"));
        assert!(!linked_hover.contains(" · "));
        assert!(!linked_hover.contains("Detached HEAD"));
        assert!(!linked_hover.contains("is a linked worktree"));
    }

    #[test]
    fn git_view_header_shows_repos_and_does_not_repeat_the_head_line() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace-root");
        fs::create_dir(&root).unwrap();
        let mut pane = ExplorerPane::new(&root, RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        let head = "feature";
        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                branch: Some("feature".to_owned()),
                detached: false,
                commit_abbrev: None,
                commit_subject: None,
                is_linked_worktree: true,
                directory_name: Some("linked".to_owned()),
            },
            status: Some(GitStatusSnapshot {
                groups: vec![crate::worktree::GitStatusGroup {
                    title: crate::worktree::GROUP_CHANGES,
                    rows: vec![GitStatusRow {
                        letter: 'M',
                        kind: ChangeKind::Modified,
                        path: root.join("notes.txt"),
                        relative: PathBuf::from("notes.txt"),
                        is_directory: false,
                        original_relative: None,
                    }],
                }],
                ..Default::default()
            }),
            ..ExplorerGitChrome::default()
        });

        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        pane.set_ui_scope(egui::Id::unique("repos-header"));
        let mut render =
            |pane: &mut ExplorerPane, width: f32, height: f32, events: Vec<egui::Event>| {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, height),
                    )),
                    events,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(raw, |ui| {
                    pane.tree_ui(ui, &mut log, &theme::Layout::for_window(width, height));
                });
                output.textures_delta.clear();
                output
            };

        let tree = render(&mut pane, 900.0, 620.0, Vec::new());
        let tree_text = output_text(&tree);
        assert!(tree_text.contains("EXPLORER"), "{tree_text}");
        assert!(tree_text.contains("workspace-root"), "{tree_text}");
        assert!(!tree_text.contains("REPOS"), "{tree_text}");
        assert!(!tree_text.contains(head), "{tree_text}");

        pane.source_control_open = true;
        let git = render(&mut pane, 900.0, 620.0, Vec::new());
        let git_text = output_text(&git);
        assert!(git_text.contains("REPOS"), "{git_text}");
        assert!(!git_text.contains("EXPLORER"), "{git_text}");
        assert!(
            !git_text.contains("workspace-root"),
            "git view must not show the root name: {git_text}"
        );
        assert_eq!(
            git_text.matches(head).count(),
            1,
            "head line must be painted once, not repeated in the body: {git_text}"
        );
        assert!(
            !git_text.contains("linked"),
            "linked worktree header must not append folder name: {git_text}"
        );
        assert!(!git_text.contains(" · "), "{git_text}");
        assert!(git_text.contains("Changes"), "{git_text}");
        assert!(git_text.contains("notes.txt"), "{git_text}");
        let branch_shape = git
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.job.text.contains("feature") => Some(text),
                _ => None,
            })
            .expect("branch name");
        let attached_mark = header_circles(&git)
            .into_iter()
            .find(|circle| {
                circle.center.x < branch_shape.pos.x
                    && branch_shape.pos.x - circle.center.x < 22.0
                    && (circle.center.y - (branch_shape.pos.y + branch_shape.galley.size().y * 0.5))
                        .abs()
                        < 10.0
            })
            .expect("linked worktree icon immediately before branch name");
        let icon_moved = vec![egui::Event::PointerMoved(attached_mark.center)];
        let _ = render(&mut pane, 900.0, 620.0, icon_moved.clone());
        let _ = render(&mut pane, 900.0, 620.0, icon_moved);
        let icon_hover = output_text(&render(&mut pane, 900.0, 620.0, Vec::new()));
        assert!(
            icon_hover.contains("linked worktree") && icon_hover.contains("linked"),
            "icon hover must say linked worktree and include folder name: {icon_hover}"
        );
        assert!(
            !icon_hover.contains(SWITCH_BRANCH),
            "icon hover must stay separate from Switch branch: {icon_hover}"
        );
        let branch_at = branch_shape.pos + branch_shape.galley.size() * 0.5;
        let branch_moved = vec![egui::Event::PointerMoved(branch_at)];
        let _ = render(&mut pane, 900.0, 620.0, Vec::new());
        let _ = render(&mut pane, 900.0, 620.0, branch_moved.clone());
        let _ = render(&mut pane, 900.0, 620.0, branch_moved);
        let branch_hover = output_text(&render(&mut pane, 900.0, 620.0, Vec::new()));
        assert!(
            branch_hover.contains(SWITCH_BRANCH),
            "branch hover must show Switch branch: {branch_hover}"
        );
        assert!(
            !branch_hover.contains("is a linked worktree"),
            "branch hover must not become linked-worktree hover: {branch_hover}"
        );

        pane.git_header.detached = true;
        pane.git_header.branch = None;
        pane.git_header.commit_abbrev = Some("fb16d0ee".to_owned());
        pane.git_header.commit_subject = Some("Fix the header".to_owned());
        let detached = render(
            &mut pane,
            900.0,
            620.0,
            vec![egui::Event::PointerMoved(egui::pos2(1.0, 600.0))],
        );
        let detached_text = output_text(&detached);
        assert_eq!(detached_text.matches("fb16d0ee").count(), 1);
        assert!(
            !detached_text.contains("linked"),
            "detached linked worktree header must not append folder name: {detached_text}"
        );
        assert!(!detached_text.contains(" · "), "{detached_text}");
        assert!(!detached_text.contains("Detached HEAD"), "{detached_text}");
        assert!(!detached_text.contains("feature"), "{detached_text}");
        let id_shape = detached
            .shapes
            .iter()
            .find(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => text.galley.job.text.contains("fb16d0ee"),
                _ => false,
            })
            .expect("commit id");
        let egui::Shape::Text(id_text) = &id_shape.shape else {
            unreachable!("commit id");
        };
        let detached_mark = header_circles(&detached)
            .into_iter()
            .find(|circle| {
                circle.center.x < id_text.pos.x
                    && id_text.pos.x - circle.center.x < 22.0
                    && (circle.center.y - (id_text.pos.y + id_text.galley.size().y * 0.5)).abs()
                        < 10.0
            })
            .expect("linked worktree icon immediately before detached commit id");
        let detached_icon_moved = vec![egui::Event::PointerMoved(detached_mark.center)];
        let _ = render(&mut pane, 900.0, 620.0, detached_icon_moved.clone());
        let _ = render(&mut pane, 900.0, 620.0, detached_icon_moved);
        let detached_icon_hover = output_text(&render(&mut pane, 900.0, 620.0, Vec::new()));
        assert!(
            detached_icon_hover.contains("linked worktree")
                && detached_icon_hover.contains("linked"),
            "detached icon hover must say linked worktree and include folder: {detached_icon_hover}"
        );
        assert!(
            !detached_icon_hover.contains("Fix the header")
                && !detached_icon_hover.contains(SWITCH_BRANCH),
            "detached icon hover must stay separate from commit subject and Switch branch: {detached_icon_hover}"
        );

        let id_at = id_text.pos + id_text.galley.size() * 0.5;
        let moved = vec![egui::Event::PointerMoved(id_at)];
        let _ = render(&mut pane, 900.0, 620.0, Vec::new());
        let _ = render(&mut pane, 900.0, 620.0, moved.clone());
        let _ = render(&mut pane, 900.0, 620.0, moved);
        let hovered = render(&mut pane, 900.0, 620.0, Vec::new());
        let hovered_text = output_text(&hovered);
        assert!(
            hovered_text.contains(SWITCH_BRANCH),
            "hover must show Switch branch: {hovered_text}"
        );
        assert!(
            hovered_text.contains("Fix the header"),
            "hover must show the commit subject: {hovered_text}"
        );
        assert!(
            hovered_text.contains("fb16d0ee"),
            "hover must keep the commit id: {hovered_text}"
        );
        assert!(
            !hovered_text.contains("is a linked worktree"),
            "commit-id hover must not become the worktree hover: {hovered_text}"
        );
        pane.git_header.commit_subject = Some(String::new());
        let _ = render(&mut pane, 900.0, 620.0, Vec::new());
        let empty_moved = vec![egui::Event::PointerMoved(id_at)];
        let _ = render(&mut pane, 900.0, 620.0, empty_moved.clone());
        let _ = render(&mut pane, 900.0, 620.0, empty_moved);
        let empty_hover = output_text(&render(&mut pane, 900.0, 620.0, Vec::new()));
        assert!(
            empty_hover.contains("fb16d0ee"),
            "empty subject hover must show the id: {empty_hover}"
        );
        assert!(
            !empty_hover.contains("Fix the header"),
            "empty subject must not keep the previous subject: {empty_hover}"
        );

        let marker = "hover-marker";
        let branch = format!("branch-{}-{marker}", "x".repeat(170));
        pane.git_header.detached = false;
        pane.git_header.is_linked_worktree = false;
        pane.git_header.branch = Some(branch);
        pane.git_header.directory_name = None;
        let long_head = source_control_head_label(pane.git_header.branch.as_deref(), false, None);
        assert!(long_head.chars().count() > 160);
        assert!(long_head.contains(marker));
        // Leave the previous commit-id hover so its tooltip cannot leak the marker.
        let narrow = render(
            &mut pane,
            280.0,
            400.0,
            vec![egui::Event::PointerMoved(egui::pos2(1.0, 390.0))],
        );
        let head_shape = narrow
            .shapes
            .iter()
            .find(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => text.galley.job.text.starts_with("branch-"),
                _ => false,
            })
            .expect("head line");
        let egui::Shape::Text(text) = &head_shape.shape else {
            unreachable!("head line");
        };
        assert!(text.galley.elided, "long head line must truncate");
        let icons_left = 280.0 - theme::Layout::for_window(280.0, 400.0).header_padding_x - 52.0;
        assert!(
            head_shape.clip_rect.right() <= icons_left - 8.0 + 0.5,
            "head clip {:?} must stop before both icons at {icons_left}",
            head_shape.clip_rect
        );
        assert!(
            !output_text(&narrow).contains(marker),
            "the painted head line must not include the tail"
        );
        let hover_at = text.pos + text.galley.size() * 0.5;
        // The widget rect comes from the previous pass. The tooltip Area is
        // painted on the pass after hover begins.
        let moved = vec![egui::Event::PointerMoved(hover_at)];
        let _ = render(&mut pane, 280.0, 400.0, moved.clone());
        let _ = render(&mut pane, 280.0, 400.0, moved);
        let hovered = render(&mut pane, 280.0, 400.0, Vec::new());
        assert!(
            output_text(&hovered).contains(marker),
            "hover must keep the full head line at {hover_at:?}: {}",
            output_text(&hovered)
        );
    }

    #[test]
    fn linked_worktree_header_shows_leading_icon_and_keeps_folder_name_in_icon_tooltip() {
        if crate::isolated_home::isolated("explorer_view::tests::linked_worktree_header_shows_leading_icon_and_keeps_folder_name_in_icon_tooltip") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = temp.path().join("main");
        let linked = temp.path().join("checkout-dir");
        fs::create_dir_all(&main).unwrap();
        let run_git = |dir: &Path, args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_AUTHOR_NAME", "Made Test")
                .env("GIT_AUTHOR_EMAIL", "made@example.invalid")
                .env("GIT_COMMITTER_NAME", "Made Test")
                .env("GIT_COMMITTER_EMAIL", "made@example.invalid")
                .output()
                .expect("git");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run_git(&main, &["init", "-q", "-b", "main"]);
        fs::write(main.join("README.md"), "# fixture\n").unwrap();
        run_git(&main, &["add", "README.md"]);
        run_git(&main, &["commit", "-q", "-m", "initial"]);
        run_git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature",
                linked.to_str().unwrap(),
            ],
        );

        let metadata = crate::worktree::GitRunner::with_program("git").read_metadata(&linked);
        assert_eq!(metadata.branch.as_deref(), Some("feature"));
        assert_eq!(
            metadata.worktree_label.as_deref(),
            Some("feature"),
            "diagnostics label stays the branch"
        );
        assert_eq!(metadata.directory_name.as_deref(), Some("checkout-dir"));
        assert!(metadata.is_linked_worktree);

        let mut pane = ExplorerPane::new(&linked, RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: metadata.is_known() && metadata.is_worktree,
                branch: metadata.branch.clone(),
                detached: metadata.detached,
                commit_abbrev: metadata.commit_abbrev.clone(),
                commit_subject: metadata.commit_subject.clone(),
                is_linked_worktree: metadata.is_linked_worktree,
                directory_name: metadata.directory_name.clone(),
            },
            ..ExplorerGitChrome::default()
        });
        pane.source_control_open = true;
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        pane.set_ui_scope(egui::Id::unique("folder-name-header"));
        let mut render = |pane: &mut ExplorerPane, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 620.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
            });
            output.textures_delta.clear();
            output
        };
        let attached = render(&mut pane, Vec::new());
        let attached_text = output_text(&attached);
        assert!(attached_text.contains("feature"), "{attached_text}");
        assert!(
            !attached_text.contains("checkout-dir"),
            "header must not append the folder name after the branch: {attached_text}"
        );
        assert!(!attached_text.contains(" · "), "{attached_text}");
        let branch = attached
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.job.text.contains("feature") => Some(text),
                _ => None,
            })
            .expect("branch name");
        let attached_mark = header_circles(&attached)
            .into_iter()
            .find(|circle| circle.center.x < branch.pos.x && branch.pos.x - circle.center.x < 22.0)
            .expect("worktree icon immediately before branch name");
        let moved = vec![egui::Event::PointerMoved(attached_mark.center)];
        let _ = render(&mut pane, moved.clone());
        let _ = render(&mut pane, moved);
        let icon_hover = output_text(&render(&mut pane, Vec::new()));
        assert!(
            icon_hover.contains("checkout-dir") && icon_hover.contains("linked worktree"),
            "icon hover must identify checkout-dir as a linked worktree: {icon_hover}"
        );

        run_git(&linked, &["checkout", "-q", "--detach"]);
        let detached_meta = crate::worktree::GitRunner::with_program("git").read_metadata(&linked);
        assert!(detached_meta.detached);
        assert_eq!(
            detached_meta.directory_name.as_deref(),
            Some("checkout-dir")
        );
        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                branch: detached_meta.branch.clone(),
                detached: true,
                commit_abbrev: detached_meta.commit_abbrev.clone(),
                commit_subject: detached_meta.commit_subject.clone(),
                is_linked_worktree: true,
                directory_name: detached_meta.directory_name.clone(),
            },
            ..ExplorerGitChrome::default()
        });
        pane.source_control_open = true;
        let detached = render(
            &mut pane,
            vec![egui::Event::PointerMoved(egui::pos2(1.0, 600.0))],
        );
        let detached_text = output_text(&detached);
        let id = visible_commit_id(detached_meta.commit_abbrev.as_deref());
        assert_eq!(id.chars().count(), 8);
        assert!(detached_text.contains(&id), "{detached_text}");
        assert!(
            !detached_text.contains("checkout-dir"),
            "detached header must not append folder name: {detached_text}"
        );
        assert!(!detached_text.contains("Detached HEAD"), "{detached_text}");
        assert!(!detached_text.contains(" · "), "{detached_text}");
        let id_shape = detached
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.job.text.contains(&id) => Some(text),
                _ => None,
            })
            .expect("commit id");
        assert!(
            header_circles(&detached)
                .iter()
                .any(|circle| circle.center.x < id_shape.pos.x
                    && id_shape.pos.x - circle.center.x < 22.0),
            "detached linked worktree needs leading worktree icon before commit id"
        );
    }

    #[test]
    fn matching_worktree_name_keeps_icon_and_switch_branch_separate() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace-root");
        fs::create_dir(&root).unwrap();
        let mut pane = ExplorerPane::new(&root, RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        pane.set_ui_scope(egui::Id::unique("matching-worktree-icon"));
        let mut render = |pane: &mut ExplorerPane, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 620.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
            });
            output.textures_delta.clear();
            output
        };
        fn hover_icon(
            render: &mut impl FnMut(&mut ExplorerPane, Vec<egui::Event>) -> egui::FullOutput,
            pane: &mut ExplorerPane,
            output: &egui::FullOutput,
            label: &str,
        ) -> String {
            let text = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.job.text.contains(label) => Some(text),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"));
            let mark = header_circles(output)
                .into_iter()
                .find(|circle| {
                    circle.center.x < text.pos.x
                        && text.pos.x - circle.center.x < 22.0
                        && (circle.center.y - (text.pos.y + text.galley.size().y * 0.5)).abs()
                            < 10.0
                })
                .unwrap_or_else(|| panic!("{label} has no worktree icon before the text"));
            let moved = vec![egui::Event::PointerMoved(mark.center)];
            let _ = render(pane, moved.clone());
            let _ = render(pane, moved);
            output_text(&render(pane, Vec::new()))
        }

        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                branch: Some("feature".to_owned()),
                detached: false,
                commit_abbrev: None,
                commit_subject: None,
                is_linked_worktree: true,
                directory_name: Some("feature".to_owned()),
            },
            ..ExplorerGitChrome::default()
        });
        pane.source_control_open = true;
        let attached = render(&mut pane, Vec::new());
        let attached_text = output_text(&attached);
        assert_eq!(
            attached_text.matches("feature").count(),
            1,
            "branch must not be printed again: {attached_text}"
        );
        let attached_hover = hover_icon(&mut render, &mut pane, &attached, "feature");
        assert!(
            attached_hover.contains("is a linked worktree"),
            "{attached_hover}"
        );
        assert!(attached_hover.contains("feature"), "{attached_hover}");
        assert!(
            !attached_hover.contains(SWITCH_BRANCH),
            "icon hover must not carry Switch branch: {attached_hover}"
        );
        let name_at = attached
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.job.text.contains("feature") => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("branch name");
        let name_moved = vec![egui::Event::PointerMoved(name_at)];
        let _ = render(&mut pane, Vec::new());
        let _ = render(&mut pane, name_moved.clone());
        let _ = render(&mut pane, name_moved);
        let name_hover = output_text(&render(&mut pane, Vec::new()));
        assert!(
            name_hover.contains(SWITCH_BRANCH),
            "branch hover must show Switch branch even when folder matches branch: {name_hover}"
        );
        assert!(
            !name_hover.contains("is a linked worktree"),
            "branch hover must stay separate from icon hover: {name_hover}"
        );

        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                branch: None,
                detached: true,
                commit_abbrev: Some("fb16d0ee".to_owned()),
                commit_subject: Some("Fix the header".to_owned()),
                is_linked_worktree: true,
                directory_name: Some("fb16d0ee".to_owned()),
            },
            ..ExplorerGitChrome::default()
        });
        pane.source_control_open = true;
        let detached = render(
            &mut pane,
            vec![egui::Event::PointerMoved(egui::pos2(1.0, 600.0))],
        );
        let detached_text = output_text(&detached);
        assert_eq!(
            detached_text.matches("fb16d0ee").count(),
            1,
            "id must not be printed again: {detached_text}"
        );
        assert!(!detached_text.contains("Detached HEAD"), "{detached_text}");
        let detached_hover = hover_icon(&mut render, &mut pane, &detached, "fb16d0ee");
        assert!(
            detached_hover.contains("is a linked worktree"),
            "{detached_hover}"
        );
        assert!(detached_hover.contains("fb16d0ee"), "{detached_hover}");

        let id_at = detached
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.job.text.contains("fb16d0ee") => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("commit id");
        let id_moved = vec![egui::Event::PointerMoved(id_at)];
        let _ = render(&mut pane, Vec::new());
        let _ = render(&mut pane, id_moved.clone());
        let _ = render(&mut pane, id_moved);
        let id_hover = output_text(&render(&mut pane, Vec::new()));
        assert!(
            id_hover.contains(SWITCH_BRANCH) && id_hover.contains("Fix the header"),
            "detached id hover must show Switch branch and commit subject: {id_hover}"
        );
        assert!(
            !id_hover.contains("is a linked worktree"),
            "detached id hover must not carry linked-worktree text: {id_hover}"
        );

        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                branch: Some("main".to_owned()),
                detached: false,
                commit_abbrev: None,
                commit_subject: None,
                is_linked_worktree: false,
                directory_name: Some("main".to_owned()),
            },
            ..ExplorerGitChrome::default()
        });
        pane.source_control_open = true;
        let plain = render(
            &mut pane,
            vec![egui::Event::PointerMoved(egui::pos2(1.0, 600.0))],
        );
        let plain_text = output_text(&plain);
        assert_eq!(plain_text.matches("main").count(), 1, "{plain_text}");
        assert!(
            header_circles(&plain)
                .iter()
                .all(|circle| circle.center.x > 800.0),
            "a non-linked checkout has no worktree icon"
        );
    }

    #[test]
    fn linked_worktree_has_leading_icon_without_folder_text_and_non_linked_does_not() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace-root");
        fs::create_dir(&root).unwrap();
        let mut pane = ExplorerPane::new(&root, RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                branch: None,
                detached: true,
                commit_abbrev: Some("fb16d0ee".to_owned()),
                commit_subject: Some("Fix the header".to_owned()),
                is_linked_worktree: true,
                directory_name: Some("feat-git-repos".to_owned()),
            },
            ..ExplorerGitChrome::default()
        });
        pane.source_control_open = true;

        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        pane.set_ui_scope(egui::Id::unique("linked-worktree-icon"));
        let mut render = |pane: &mut ExplorerPane, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 620.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
            });
            output.textures_delta.clear();
            output
        };

        let linked = render(&mut pane, Vec::new());
        let linked_text = output_text(&linked);
        assert!(linked_text.contains("fb16d0ee"), "{linked_text}");
        assert!(
            !linked_text.contains("feat-git-repos"),
            "detached linked header must not append folder name: {linked_text}"
        );
        assert!(!linked_text.contains(" · "), "{linked_text}");
        assert!(!linked_text.contains("Detached HEAD"), "{linked_text}");
        let id = linked
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.job.text.contains("fb16d0ee") => Some(text),
                _ => None,
            })
            .expect("commit id");
        let circles = header_circles(&linked);
        let mark = circles
            .iter()
            .find(|circle| {
                circle.center.x < id.pos.x
                    && id.pos.x - circle.center.x < 22.0
                    && (circle.center.y - (id.pos.y + id.galley.size().y * 0.5)).abs() < 10.0
            })
            .expect("icon immediately before the detached commit id");
        assert!(
            mark.radius < 1.2,
            "worktree mark is the small glyph, not a status dot"
        );

        let moved = vec![egui::Event::PointerMoved(mark.center)];
        let _ = render(&mut pane, moved.clone());
        let _ = render(&mut pane, moved);
        let icon_hover = output_text(&render(&mut pane, Vec::new()));
        assert!(
            icon_hover.contains("feat-git-repos"),
            "icon hover includes the worktree folder name: {icon_hover}"
        );
        assert!(
            icon_hover.contains("is a linked worktree"),
            "icon hover says it is a linked worktree: {icon_hover}"
        );
        assert!(
            !icon_hover.contains("Fix the header") && !icon_hover.contains(SWITCH_BRANCH),
            "icon hover must stay separate from commit subject and Switch branch: {icon_hover}"
        );

        let id_at = id.pos + id.galley.size() * 0.5;
        let id_moved = vec![egui::Event::PointerMoved(id_at)];
        let _ = render(&mut pane, Vec::new());
        let _ = render(&mut pane, id_moved.clone());
        let _ = render(&mut pane, id_moved);
        let id_hover = output_text(&render(&mut pane, Vec::new()));
        assert!(
            id_hover.contains(SWITCH_BRANCH),
            "commit-id hover includes Switch branch: {id_hover}"
        );
        assert!(
            id_hover.contains("Fix the header"),
            "commit-id hover keeps the subject: {id_hover}"
        );
        assert!(
            !id_hover.contains("is a linked worktree"),
            "commit-id hover must not become the worktree hover: {id_hover}"
        );

        // Attached linked worktree with distinct folder name shows only icon + branch.
        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                branch: Some("feat/worktree-repos-view".to_owned()),
                detached: false,
                commit_abbrev: None,
                commit_subject: None,
                is_linked_worktree: true,
                directory_name: Some("feat-worktree-repos-view".to_owned()),
            },
            ..ExplorerGitChrome::default()
        });
        let attached = render(
            &mut pane,
            vec![egui::Event::PointerMoved(egui::pos2(1.0, 600.0))],
        );
        let attached_text = output_text(&attached);
        assert_eq!(attached_text.matches("feat/worktree-repos-view").count(), 1);
        assert!(
            !attached_text.contains("feat-worktree-repos-view"),
            "attached linked header must never append folder name: {attached_text}"
        );
        let branch = attached
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text)
                    if text.galley.job.text.contains("feat/worktree-repos-view") =>
                {
                    Some(text)
                }
                _ => None,
            })
            .expect("branch");
        let attached_mark = header_circles(&attached)
            .into_iter()
            .find(|circle| {
                circle.center.x < branch.pos.x
                    && branch.pos.x - circle.center.x < 22.0
                    && (circle.center.y - (branch.pos.y + branch.galley.size().y * 0.5)).abs()
                        < 10.0
            })
            .expect("icon immediately before branch name");
        let moved = vec![egui::Event::PointerMoved(attached_mark.center)];
        let _ = render(&mut pane, moved.clone());
        let _ = render(&mut pane, moved);
        let attached_icon_hover = output_text(&render(&mut pane, Vec::new()));
        assert!(
            attached_icon_hover.contains("feat-worktree-repos-view")
                && attached_icon_hover.contains("is a linked worktree"),
            "{attached_icon_hover}"
        );
        assert!(!attached_icon_hover.contains(SWITCH_BRANCH));
        let branch_moved = vec![egui::Event::PointerMoved(
            branch.pos + branch.galley.size() * 0.5,
        )];
        let _ = render(&mut pane, Vec::new());
        let _ = render(&mut pane, branch_moved.clone());
        let _ = render(&mut pane, branch_moved);
        let branch_hover = output_text(&render(&mut pane, Vec::new()));
        assert!(branch_hover.contains(SWITCH_BRANCH), "{branch_hover}");
        assert!(
            !branch_hover.contains("is a linked worktree"),
            "{branch_hover}"
        );

        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                branch: Some("main".to_owned()),
                detached: false,
                commit_abbrev: None,
                commit_subject: None,
                is_linked_worktree: false,
                directory_name: Some("feat-git-repos".to_owned()),
            },
            ..ExplorerGitChrome::default()
        });
        let plain = render(
            &mut pane,
            vec![egui::Event::PointerMoved(egui::pos2(1.0, 600.0))],
        );
        let plain_text = output_text(&plain);
        assert!(plain_text.contains("main"), "{plain_text}");
        assert!(!plain_text.contains("feat-git-repos"), "{plain_text}");
        assert!(
            header_circles(&plain)
                .iter()
                .all(|circle| circle.center.x > 800.0),
            "a non-linked checkout has no worktree icon in the header text"
        );
    }

    #[test]
    fn source_control_rings_follow_open_changes_and_leave_the_others_original() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let mut pane = ExplorerPane::new(&root, RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);

        let ctx = egui::Context::default();
        theme::install(&ctx);
        pane.set_ui_scope(egui::Id::unique("source-control-rings"));
        let mut render = |pane: &mut ExplorerPane, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 620.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
            });
            output.textures_delta.clear();
            output
        };
        let away = vec![egui::Event::PointerMoved(egui::pos2(1.0, 600.0))];
        let paint =
            |render: &mut dyn FnMut(&mut ExplorerPane, Vec<egui::Event>) -> egui::FullOutput,
             pane: &mut ExplorerPane| { render(pane, away.clone()) };
        let row = |kind: ChangeKind, letter: char, directory: bool| GitStatusRow {
            letter,
            kind,
            path: root.join(if directory { "vendor" } else { "notes.txt" }),
            relative: PathBuf::from(if directory { "vendor" } else { "notes.txt" }),
            is_directory: directory,
            original_relative: None,
        };
        let show = |pane: &mut ExplorerPane,
                    status: Option<GitStatusSnapshot>,
                    linked: bool,
                    open: bool| {
            pane.apply_git_chrome(ExplorerGitChrome {
                header: GitHeader {
                    show_icon: true,
                    branch: Some("main".to_owned()),
                    detached: false,
                    commit_abbrev: None,
                    commit_subject: None,
                    is_linked_worktree: linked,
                    directory_name: linked.then(|| "linked".to_owned()),
                },
                status,
                ..ExplorerGitChrome::default()
            });
            pane.source_control_open = open;
        };
        let rings = |output: &egui::FullOutput| {
            let mut found: Vec<_> = header_circles(output)
                .into_iter()
                .filter(|circle| {
                    (circle.radius - 1.25).abs() < 0.05
                        && circle.stroke.width > 1.0
                        && circle.center.x > 800.0
                })
                .collect();
            found.sort_by(|a, b| a.center.y.total_cmp(&b.center.y));
            assert_eq!(found.len(), 3, "the three source-control rings");
            assert!(
                (found[0].center.x - found[2].center.x).abs() < 0.5,
                "highest and lowest rings stay on the stem"
            );
            assert!(
                found[1].center.x > found[0].center.x + 5.0,
                "middle ring is the branch tip"
            );
            [found[0], found[1], found[2]]
        };
        let ring_fill = |output: &egui::FullOutput, at: egui::Pos2| {
            header_circles(output).into_iter().find(|circle| {
                (circle.radius - 1.25).abs() < 0.05
                    && circle.fill != Color32::TRANSPARENT
                    && circle.center.distance(at) < 0.5
            })
        };
        let assert_stem_and_curve = |output: &egui::FullOutput, expected: Color32| {
            let [highest, middle, lowest] = rings(output);
            let anchor = egui::pos2(
                (highest.center.x + lowest.center.x) * 0.5,
                (highest.center.y + lowest.center.y) * 0.5,
            );
            let near =
                |pos: egui::Pos2| pos.distance(anchor) < 10.0 || pos.distance(middle.center) < 10.0;
            let solid = |stroke: &egui::epaint::PathStroke| match stroke.color {
                egui::epaint::ColorMode::Solid(color) => color,
                _ => panic!("glyph stroke should be a solid color"),
            };
            let mut stem = false;
            let mut curve = false;
            fn walk(
                shape: &egui::Shape,
                near: &dyn Fn(egui::Pos2) -> bool,
                solid: &dyn Fn(&egui::epaint::PathStroke) -> Color32,
                expected: Color32,
                stem: &mut bool,
                curve: &mut bool,
            ) {
                match shape {
                    egui::Shape::Path(path)
                        if path.stroke.width > 1.2 && path.points.iter().any(|pos| near(*pos)) =>
                    {
                        assert_eq!(solid(&path.stroke), expected, "stem keeps the icon color");
                        *stem = true;
                    }
                    egui::Shape::CubicBezier(curve_shape)
                        if curve_shape.stroke.width > 1.2
                            && curve_shape.points.iter().any(|pos| near(*pos)) =>
                    {
                        assert_eq!(
                            solid(&curve_shape.stroke),
                            expected,
                            "curve keeps the icon color"
                        );
                        *curve = true;
                    }
                    egui::Shape::Vec(shapes) => {
                        for shape in shapes {
                            walk(shape, near, solid, expected, stem, curve);
                        }
                    }
                    _ => {}
                }
            }
            for clipped in &output.shapes {
                walk(
                    &clipped.shape,
                    &near,
                    &solid,
                    expected,
                    &mut stem,
                    &mut curve,
                );
            }
            assert!(stem, "stem must still be painted");
            assert!(curve, "curve must still be painted");
        };
        let rest = theme::inactive_icon_color();

        show(
            &mut pane,
            Some(GitStatusSnapshot {
                groups: vec![crate::worktree::GitStatusGroup {
                    title: crate::worktree::GROUP_CHANGES,
                    rows: vec![row(ChangeKind::Modified, 'M', false)],
                }],
                ..Default::default()
            }),
            false,
            false,
        );
        let modified = paint(&mut render, &mut pane);
        let [highest, middle, lowest] = rings(&modified);
        assert_eq!(middle.stroke.color, theme::WARNING);
        assert_eq!(highest.stroke.color, rest);
        assert_eq!(lowest.stroke.color, rest);
        assert_stem_and_curve(&modified, rest);
        assert!(
            ring_fill(&modified, middle.center).is_none(),
            "off hover a colored ring stays hollow"
        );

        show(
            &mut pane,
            Some(GitStatusSnapshot {
                groups: vec![crate::worktree::GitStatusGroup {
                    title: crate::worktree::GROUP_UNTRACKED,
                    rows: vec![row(ChangeKind::New, 'U', true)],
                }],
                ..Default::default()
            }),
            false,
            false,
        );
        let [highest, middle, lowest] = rings(&paint(&mut render, &mut pane));
        assert_eq!(
            highest.stroke.color,
            theme::SUCCESS,
            "a directory row counts as new"
        );
        assert_eq!(middle.stroke.color, rest);
        assert_eq!(lowest.stroke.color, rest);

        show(
            &mut pane,
            Some(GitStatusSnapshot {
                groups: vec![crate::worktree::GitStatusGroup {
                    title: crate::worktree::GROUP_STAGED,
                    rows: vec![row(ChangeKind::New, 'A', false)],
                }],
                ..Default::default()
            }),
            false,
            false,
        );
        let [highest, middle, lowest] = rings(&paint(&mut render, &mut pane));
        assert_eq!(highest.stroke.color, theme::SUCCESS, "a staged add is new");
        assert_eq!(middle.stroke.color, rest);
        assert_eq!(lowest.stroke.color, rest);

        show(
            &mut pane,
            Some(GitStatusSnapshot {
                groups: vec![crate::worktree::GitStatusGroup {
                    title: crate::worktree::GROUP_CHANGES,
                    rows: vec![row(ChangeKind::Deleted, 'D', false)],
                }],
                ..Default::default()
            }),
            false,
            false,
        );
        let [highest, middle, lowest] = rings(&paint(&mut render, &mut pane));
        assert_eq!(lowest.stroke.color, theme::ERROR);
        assert_eq!(highest.stroke.color, rest);
        assert_eq!(middle.stroke.color, rest);

        show(
            &mut pane,
            Some(GitStatusSnapshot {
                groups: vec![crate::worktree::GitStatusGroup {
                    title: crate::worktree::GROUP_MERGE,
                    rows: vec![row(ChangeKind::Conflict, 'C', false)],
                }],
                ..Default::default()
            }),
            false,
            false,
        );
        let [highest, middle, lowest] = rings(&paint(&mut render, &mut pane));
        assert_eq!(
            lowest.stroke.color,
            theme::ERROR,
            "a conflict lights only the lowest ring"
        );
        assert_eq!(highest.stroke.color, rest);
        assert_eq!(middle.stroke.color, rest);

        show(
            &mut pane,
            Some(GitStatusSnapshot {
                groups: vec![crate::worktree::GitStatusGroup {
                    title: crate::worktree::GROUP_CHANGES,
                    rows: vec![row(ChangeKind::Renamed, 'R', false)],
                }],
                ..Default::default()
            }),
            false,
            false,
        );
        let [highest, middle, lowest] = rings(&paint(&mut render, &mut pane));
        assert_eq!(highest.stroke.color, rest, "a rename does not light a ring");
        assert_eq!(middle.stroke.color, rest);
        assert_eq!(lowest.stroke.color, rest);

        show(&mut pane, Some(GitStatusSnapshot::default()), false, false);
        let [highest, middle, lowest] = rings(&paint(&mut render, &mut pane));
        assert_eq!(
            highest.stroke.color, rest,
            "a clean snapshot leaves the rings original"
        );
        assert_eq!(middle.stroke.color, rest);
        assert_eq!(lowest.stroke.color, rest);

        show(&mut pane, None, false, false);
        let [highest, middle, lowest] = rings(&paint(&mut render, &mut pane));
        assert_eq!(
            highest.stroke.color, rest,
            "a missing snapshot leaves the rings original"
        );
        assert_eq!(middle.stroke.color, rest);
        assert_eq!(lowest.stroke.color, rest);

        show(
            &mut pane,
            Some(GitStatusSnapshot {
                groups: vec![crate::worktree::GitStatusGroup {
                    title: crate::worktree::GROUP_CHANGES,
                    rows: vec![row(ChangeKind::Modified, 'M', false)],
                }],
                ..Default::default()
            }),
            true,
            true,
        );
        let selected = paint(&mut render, &mut pane);
        let [highest, middle, lowest] = rings(&selected);
        assert_eq!(
            middle.stroke.color,
            theme::WARNING,
            "selected treatment must not replace a lit ring"
        );
        assert_eq!(highest.stroke.color, theme::TEXT_PRIMARY);
        assert_eq!(lowest.stroke.color, theme::TEXT_PRIMARY);
        assert_stem_and_curve(&selected, theme::TEXT_PRIMARY);
        let selected_fill =
            ring_fill(&selected, middle.center).expect("selected colored ring stays filled");
        assert_eq!(selected_fill.fill, theme::WARNING);
        assert!((selected_fill.radius - 1.25).abs() < 0.05);
        assert!(
            ring_fill(&selected, highest.center).is_none(),
            "an original-color ring stays hollow when selected"
        );
        assert!(ring_fill(&selected, lowest.center).is_none());
        let selected_fills = header_circles(&selected)
            .into_iter()
            .filter(|circle| {
                (circle.radius - 1.25).abs() < 0.05 && circle.fill != Color32::TRANSPARENT
            })
            .count();
        assert_eq!(
            selected_fills, 1,
            "selected fill covers only the colored ring, not the stem or curve"
        );
        let worktree = header_circles(&selected)
            .into_iter()
            .filter(|circle| circle.radius < 1.2 && circle.fill != Color32::TRANSPARENT)
            .collect::<Vec<_>>();
        assert!(
            !worktree.is_empty(),
            "linked-worktree icon is still painted"
        );
        assert!(
            worktree
                .iter()
                .all(|circle| circle.fill == theme::TEXT_TERTIARY),
            "linked-worktree icon stays uncolored: {worktree:?}"
        );

        show(
            &mut pane,
            Some(GitStatusSnapshot {
                groups: vec![crate::worktree::GitStatusGroup {
                    title: crate::worktree::GROUP_UNTRACKED,
                    rows: vec![row(ChangeKind::New, 'U', true)],
                }],
                ..Default::default()
            }),
            false,
            false,
        );
        let placed = paint(&mut render, &mut pane);
        let hover_at = rings(&placed)[0].center;
        let moved = vec![egui::Event::PointerMoved(hover_at)];
        let _ = render(&mut pane, moved.clone());
        let hovered = render(&mut pane, moved);
        let [highest, middle, lowest] = rings(&hovered);
        assert_eq!(
            highest.stroke.color,
            theme::SUCCESS,
            "hover must not replace a lit ring"
        );
        assert_eq!(middle.stroke.color, theme::TEXT_PRIMARY);
        assert_eq!(lowest.stroke.color, theme::TEXT_PRIMARY);
        assert_stem_and_curve(&hovered, theme::TEXT_PRIMARY);
        let filled = ring_fill(&hovered, highest.center).expect("hovered colored ring is filled");
        assert_eq!(filled.fill, theme::SUCCESS);
        assert!((filled.radius - 1.25).abs() < 0.05);
        assert!(
            ring_fill(&hovered, middle.center).is_none(),
            "an original-color ring stays hollow on hover"
        );
        assert!(ring_fill(&hovered, lowest.center).is_none());
        let fills = header_circles(&hovered)
            .into_iter()
            .filter(|circle| {
                (circle.radius - 1.25).abs() < 0.05 && circle.fill != Color32::TRANSPARENT
            })
            .count();
        assert_eq!(
            fills, 1,
            "hover fills only the colored ring, not the stem or curve"
        );
    }

    #[test]
    fn known_worktree_shows_both_header_icons_and_a_non_repo_shows_neither() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("notes.txt"), "one\n").unwrap();
        let mut pane = ExplorerPane::new(&root, RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);

        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        pane.set_ui_scope(egui::Id::unique("two-header-icons"));
        let mut frame = 0.0;
        let mut render = |pane: &mut ExplorerPane, events: Vec<egui::Event>| {
            frame += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 620.0),
                )),
                time: Some(frame),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
            });
            output.textures_delta.clear();
            output
        };
        let hover_at =
            |render: &mut dyn FnMut(&mut ExplorerPane, Vec<egui::Event>) -> egui::FullOutput,
             pane: &mut ExplorerPane,
             at: egui::Pos2| {
                let moved = vec![egui::Event::PointerMoved(at)];
                let _ = render(pane, moved.clone());
                let _ = render(pane, moved);
                render(pane, Vec::new())
            };
        let click_at =
            |render: &mut dyn FnMut(&mut ExplorerPane, Vec<egui::Event>) -> egui::FullOutput,
             pane: &mut ExplorerPane,
             at: egui::Pos2| {
                let _ = render(pane, vec![egui::Event::PointerMoved(at)]);
                let _ = render(
                    pane,
                    vec![egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
                let _ = render(
                    pane,
                    vec![egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            };
        let has_label = |output: &egui::FullOutput, label: &str| {
            text_positions(output).iter().any(|(text, _)| text == label)
        };
        let header_selected_center = |output: &egui::FullOutput| {
            fn visit(shape: &egui::Shape, found: &mut Option<egui::Pos2>) {
                match shape {
                    egui::Shape::Rect(rect)
                        if rect.fill == theme::BG_SELECTED
                            && (rect.rect.width() - 24.0).abs() < 1.0
                            && rect.rect.center().y < 40.0 =>
                    {
                        *found = Some(rect.rect.center());
                    }
                    egui::Shape::Vec(shapes) => {
                        for shape in shapes {
                            visit(shape, found);
                        }
                    }
                    _ => {}
                }
            }
            let mut found = None;
            for clipped in &output.shapes {
                visit(&clipped.shape, &mut found);
            }
            found.expect("folders selected fill")
        };
        let selected_at = |output: &egui::FullOutput, at: egui::Pos2| {
            fn visit(shape: &egui::Shape, at: egui::Pos2, found: &mut bool) {
                match shape {
                    egui::Shape::Rect(rect)
                        if rect.fill == theme::BG_SELECTED
                            && rect.rect.width() < 28.0
                            && rect.rect.center().distance(at) < 8.0 =>
                    {
                        *found = true;
                    }
                    egui::Shape::Vec(shapes) => {
                        for shape in shapes {
                            visit(shape, at, found);
                        }
                    }
                    _ => {}
                }
            }
            let mut found = false;
            for clipped in &output.shapes {
                visit(&clipped.shape, at, &mut found);
            }
            found
        };
        let status_near = |output: &egui::FullOutput, at: egui::Pos2| {
            header_circles(output).into_iter().any(|circle| {
                circle.center.distance(at) < 16.0
                    && (circle.fill == theme::SUCCESS
                        || circle.fill == theme::WARNING
                        || circle.fill == theme::ERROR
                        || circle.stroke.color == theme::SUCCESS
                        || circle.stroke.color == theme::WARNING
                        || circle.stroke.color == theme::ERROR)
            })
        };

        let plain = render(
            &mut pane,
            vec![egui::Event::PointerMoved(egui::pos2(1.0, 600.0))],
        );
        let plain_text = output_text(&plain);
        assert!(plain_text.contains("EXPLORER"), "{plain_text}");
        assert!(plain_text.contains("notes.txt"), "{plain_text}");
        assert!(!plain_text.contains("Source Control"), "{plain_text}");
        assert!(
            !has_label(&plain, "Explorer"),
            "a non-repo must not show the folders tooltip"
        );
        assert!(
            header_circles(&plain)
                .iter()
                .all(|circle| (circle.radius - 1.25).abs() > 0.05),
            "a non-repo has no source-control rings"
        );

        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                branch: Some("main".to_owned()),
                ..GitHeader::default()
            },
            status: Some(GitStatusSnapshot {
                groups: vec![crate::worktree::GitStatusGroup {
                    title: crate::worktree::GROUP_CHANGES,
                    rows: vec![GitStatusRow {
                        letter: 'M',
                        kind: ChangeKind::Modified,
                        path: root.join("notes.txt"),
                        relative: PathBuf::from("notes.txt"),
                        is_directory: false,
                        original_relative: None,
                    }],
                }],
                ..Default::default()
            }),
            failed: true,
            ..ExplorerGitChrome::default()
        });
        let explorer = render(
            &mut pane,
            vec![egui::Event::PointerMoved(egui::pos2(1.0, 600.0))],
        );
        assert!(output_text(&explorer).contains("notes.txt"));
        assert!(!pane.source_control_open());
        let rings = header_circles(&explorer)
            .into_iter()
            .filter(|circle| (circle.radius - 1.25).abs() < 0.05 && circle.center.x > 800.0)
            .collect::<Vec<_>>();
        assert_eq!(rings.len(), 3, "source-control icon keeps its three rings");
        let stem_x = rings
            .iter()
            .map(|circle| circle.center.x)
            .fold(f32::MAX, f32::min);
        let mut stem_y = rings
            .iter()
            .filter(|circle| (circle.center.x - stem_x).abs() < 0.5)
            .map(|circle| circle.center.y);
        let git_center = egui::pos2(
            stem_x + 3.25,
            (stem_y.next().unwrap() + stem_y.next().unwrap()) * 0.5,
        );
        let folders_center = header_selected_center(&explorer);
        assert!(
            (git_center.x - folders_center.x - 28.0).abs() < 0.5,
            "icon centers must be 28px apart, not 24: {:?} vs {:?}",
            folders_center,
            git_center
        );
        assert!(selected_at(&explorer, folders_center));
        assert!(!selected_at(&explorer, git_center));
        assert!(
            !status_near(&explorer, folders_center),
            "the folders icon is not recolored"
        );
        assert!(
            rings
                .iter()
                .any(|circle| circle.stroke.color == theme::WARNING),
            "ring color stays on the source-control icon"
        );

        let explorer_tip = hover_at(&mut render, &mut pane, folders_center);
        let git_tip = hover_at(&mut render, &mut pane, git_center);
        assert!(
            has_label(&explorer_tip, "Explorer"),
            "folders tooltip: {}",
            output_text(&explorer_tip)
        );
        assert!(
            has_label(&git_tip, "Source Control") && has_label(&git_tip, "Changes (1)"),
            "source-control tooltip: {}",
            output_text(&git_tip)
        );

        click_at(&mut render, &mut pane, folders_center);
        let still = render(&mut pane, Vec::new());
        assert!(output_text(&still).contains("EXPLORER"));
        assert!(output_text(&still).contains("notes.txt"));
        assert!(!pane.source_control_open());

        click_at(&mut render, &mut pane, git_center);
        let git = render(
            &mut pane,
            vec![egui::Event::PointerMoved(egui::pos2(1.0, 600.0))],
        );
        let git_text = output_text(&git);
        assert!(git_text.contains("REPOS"), "{git_text}");
        assert!(!git_text.contains("EXPLORER"), "{git_text}");
        assert!(pane.source_control_open());
        assert!(selected_at(&git, git_center));
        assert!(!selected_at(&git, folders_center));
        let git_tip = hover_at(&mut render, &mut pane, git_center);
        let explorer_tip = hover_at(&mut render, &mut pane, folders_center);
        assert!(has_label(&git_tip, "Source Control") && has_label(&git_tip, "Changes (1)"));
        assert!(
            has_label(&explorer_tip, "Explorer"),
            "names do not swap when the git view is open"
        );
        assert!(
            header_circles(&git)
                .iter()
                .any(|circle| circle.stroke.color == theme::WARNING),
            "rings stay colored in the git view"
        );
        assert!(!status_near(&git, folders_center));

        click_at(&mut render, &mut pane, git_center);
        assert!(
            pane.source_control_open(),
            "the active icon does not switch"
        );
        click_at(&mut render, &mut pane, folders_center);
        let back = render(&mut pane, Vec::new());
        assert!(!pane.source_control_open());
        assert!(output_text(&back).contains("EXPLORER"));
        assert!(output_text(&back).contains("notes.txt"));
        assert!(!output_text(&back).contains("REPOS"));

        pane.apply_git_chrome(ExplorerGitChrome {
            failed: true,
            ..ExplorerGitChrome::default()
        });
        let left = render(&mut pane, Vec::new());
        let left_text = output_text(&left);
        assert!(left_text.contains("EXPLORER"), "{left_text}");
        assert!(left_text.contains("notes.txt"), "{left_text}");
        assert!(!left_text.contains("REPOS"));
        assert!(!pane.source_control_open());
        assert!(
            header_circles(&left)
                .iter()
                .all(|circle| (circle.radius - 1.25).abs() > 0.05),
            "leaving a worktree removes both icons"
        );
    }

    #[test]
    fn repos_sections_and_source_control_tooltip_show_row_counts() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("notes.txt"), "one\n").unwrap();
        let mut pane = ExplorerPane::new(&root, RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);

        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        pane.set_ui_scope(egui::Id::unique("repos-counts"));
        let mut frame = 0.0;
        let mut render = |pane: &mut ExplorerPane, events: Vec<egui::Event>| {
            frame += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 620.0),
                )),
                time: Some(frame),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
            });
            output.textures_delta.clear();
            output
        };
        let row = |name: &str, directory: bool| GitStatusRow {
            letter: 'M',
            kind: ChangeKind::Modified,
            path: root.join(name),
            relative: PathBuf::from(name),
            is_directory: directory,
            original_relative: None,
        };
        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                branch: Some("main".to_owned()),
                ..GitHeader::default()
            },
            status: Some(GitStatusSnapshot {
                groups: vec![
                    crate::worktree::GitStatusGroup {
                        title: crate::worktree::GROUP_CHANGES,
                        rows: vec![row("notes.txt", false), row("vendor", true)],
                    },
                    crate::worktree::GitStatusGroup {
                        title: crate::worktree::GROUP_STAGED,
                        rows: Vec::new(),
                    },
                ],
                ..Default::default()
            }),
            ..ExplorerGitChrome::default()
        });
        pane.source_control_open = true;
        let git = render(
            &mut pane,
            vec![egui::Event::PointerMoved(egui::pos2(1.0, 600.0))],
        );
        let git_text = output_text(&git);
        assert!(
            git_text.contains("Changes (2)"),
            "section count includes a directory row: {git_text}"
        );
        assert!(
            !git_text.contains("Staged Changes") && !git_text.contains("(0)"),
            "an empty section is omitted: {git_text}"
        );
        let rings = header_circles(&git)
            .into_iter()
            .filter(|circle| {
                (circle.radius - 1.25).abs() < 0.05
                    && circle.stroke.width > 1.0
                    && circle.center.x > 800.0
            })
            .collect::<Vec<_>>();
        assert_eq!(rings.len(), 3);
        let stem_x = rings
            .iter()
            .map(|circle| circle.center.x)
            .fold(f32::MAX, f32::min);
        let mut stem_y = rings
            .iter()
            .filter(|circle| (circle.center.x - stem_x).abs() < 0.5)
            .map(|circle| circle.center.y);
        let git_center = egui::pos2(
            stem_x + 3.25,
            (stem_y.next().unwrap() + stem_y.next().unwrap()) * 0.5,
        );
        let moved = vec![egui::Event::PointerMoved(git_center)];
        let _ = render(&mut pane, moved.clone());
        let _ = render(&mut pane, moved);
        let tip = render(&mut pane, Vec::new());
        assert!(
            text_positions(&tip)
                .iter()
                .any(|(text, _)| text == "Changes (2)"),
            "one-section tooltip: {}",
            output_text(&tip)
        );
        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                branch: Some("main".to_owned()),
                ..GitHeader::default()
            },
            status: Some(GitStatusSnapshot {
                groups: vec![
                    crate::worktree::GitStatusGroup {
                        title: crate::worktree::GROUP_CHANGES,
                        rows: vec![row("notes.txt", false), row("vendor", true)],
                    },
                    crate::worktree::GitStatusGroup {
                        title: crate::worktree::GROUP_UNTRACKED,
                        rows: vec![row("extra.txt", false)],
                    },
                ],
                ..Default::default()
            }),
            ..ExplorerGitChrome::default()
        });
        pane.source_control_open = true;
        let both = render(
            &mut pane,
            vec![egui::Event::PointerMoved(egui::pos2(1.0, 600.0))],
        );
        let both_text = output_text(&both);
        assert!(both_text.contains("Changes (2)"), "{both_text}");
        assert!(both_text.contains("Untracked (1)"), "{both_text}");
        let moved = vec![egui::Event::PointerMoved(git_center)];
        let _ = render(&mut pane, moved.clone());
        let _ = render(&mut pane, moved);
        let both_tip = render(&mut pane, Vec::new());
        let told = output_text(&both_tip);
        assert!(
            told.trim_end()
                .ends_with("\nSource Control\nChanges (2)\nUntracked (1)"),
            "two-section tooltip: {told}"
        );
        let folders_center = git_center - egui::vec2(28.0, 0.0);
        let folders_moved = vec![egui::Event::PointerMoved(folders_center)];
        let _ = render(&mut pane, folders_moved.clone());
        let _ = render(&mut pane, folders_moved);
        let folders_tip = render(&mut pane, Vec::new());
        assert!(
            text_positions(&folders_tip)
                .iter()
                .any(|(text, _)| text == "Explorer"),
            "folders name stays Explorer: {}",
            output_text(&folders_tip)
        );

        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                branch: Some("main".to_owned()),
                ..GitHeader::default()
            },
            status: Some(GitStatusSnapshot::default()),
            ..ExplorerGitChrome::default()
        });
        pane.source_control_open = true;
        let clean = render(
            &mut pane,
            vec![egui::Event::PointerMoved(egui::pos2(1.0, 600.0))],
        );
        let clean_text = output_text(&clean);
        assert!(clean_text.contains("No changes"), "{clean_text}");
        assert!(!clean_text.contains("(0)"), "{clean_text}");
        let moved = vec![egui::Event::PointerMoved(git_center)];
        let _ = render(&mut pane, moved.clone());
        let _ = render(&mut pane, moved);
        let clean_tip = render(&mut pane, Vec::new());
        let told = output_text(&clean_tip);
        assert!(
            told.trim_end().ends_with("\nSource Control"),
            "a clean tree tooltip is only the name: {told}"
        );
    }

    #[test]
    fn new_file_rows_show_a_success_dot_including_inside_an_untracked_directory() {
        if crate::isolated_home::isolated("explorer_view::tests::new_file_rows_show_a_success_dot_including_inside_an_untracked_directory") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let run_git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Made Test")
                .env("GIT_AUTHOR_EMAIL", "made@example.invalid")
                .env("GIT_COMMITTER_NAME", "Made Test")
                .env("GIT_COMMITTER_EMAIL", "made@example.invalid")
                .output()
                .expect("git");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run_git(&["init", "-q", "-b", "main"]);
        fs::create_dir(root.join("tracked")).unwrap();
        fs::create_dir(root.join("edited")).unwrap();
        fs::write(root.join("tracked").join("keep.txt"), "keep\n").unwrap();
        fs::write(root.join("edited").join("keep.txt"), "keep\n").unwrap();
        fs::write(root.join(".gitignore"), "*.log\n").unwrap();
        run_git(&["add", "tracked/keep.txt", "edited/keep.txt", ".gitignore"]);
        run_git(&["commit", "-q", "-m", "base"]);
        fs::write(root.join("tracked").join("fresh.txt"), "new\n").unwrap();
        fs::create_dir(root.join("newdir")).unwrap();
        fs::write(root.join("newdir").join("inside.txt"), "nested\n").unwrap();
        fs::create_dir(root.join("ignored")).unwrap();
        fs::write(root.join("ignored").join("skip.log"), "secret\n").unwrap();
        fs::write(root.join("edited").join("keep.txt"), "changed\n").unwrap();

        let mut pane = ExplorerPane::new(root, RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        let canonical = pane.root().expect("root").to_path_buf();
        for name in ["tracked", "edited", "newdir"] {
            pane.toggle_dir(canonical.join(name));
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && {
            let _ = pane.visible_row_count();
            !pane.rows.iter().any(|row| row.name == "inside.txt")
        } {
            pane.tick(&mut log);
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = pane.visible_row_count();
        assert!(
            pane.rows.iter().any(|row| row.name == "inside.txt"),
            "untracked file must already be a tree row: {:?}",
            pane.rows
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>()
        );
        let snapshot = match crate::worktree::GitRunner::with_program("git")
            .read_status(&canonical, Some(canonical.as_path()))
        {
            crate::worktree::GitStatusRead::Ready(snapshot) => snapshot,
            other => panic!("status should be ready: {other:?}"),
        };
        let marks = file_status_marks(&snapshot);
        let fresh = marks
            .get(&canonical.join("tracked").join("fresh.txt"))
            .expect("new file in a tracked directory");
        assert_eq!(fresh.tooltip(), "New");
        assert_eq!(folder_mark_color(fresh), theme::SUCCESS);
        let inside = marks
            .get(&canonical.join("newdir").join("inside.txt"))
            .expect("file inside an untracked directory");
        assert_eq!(inside.tooltip(), "New");
        assert_eq!(folder_mark_color(inside), theme::SUCCESS);
        let modified = marks
            .get(&canonical.join("edited").join("keep.txt"))
            .expect("modified file");
        assert_eq!(modified.tooltip(), "Modified");
        assert_eq!(folder_mark_color(modified), theme::WARNING);
        assert!(!marks.contains_key(&canonical.join("ignored").join("skip.log")));
        assert_eq!(
            snapshot
                .folders
                .get(&canonical.join("tracked"))
                .expect("tracked parent")
                .tooltip(),
            "New"
        );
        assert_eq!(
            snapshot
                .folders
                .get(&canonical.join("newdir"))
                .expect("untracked parent")
                .tooltip(),
            "New"
        );
        assert_eq!(
            snapshot
                .folders
                .get(&canonical.join("edited"))
                .expect("modified parent")
                .tooltip(),
            "Modified"
        );
        assert!(!snapshot.folders.contains_key(&canonical.join("ignored")));
        pane.apply_git_chrome(ExplorerGitChrome {
            status: Some(snapshot),
            ..ExplorerGitChrome::default()
        });
        assert!(pane.rows.iter().all(|row| row.name != "gone.txt"));

        let ctx = egui::Context::default();
        theme::install(&ctx);
        pane.set_ui_scope(egui::Id::unique("new-file-dot"));
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 620.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
        });
        output.textures_delta.clear();
        let text = output_text(&output);
        assert!(text.contains("fresh.txt"));
        assert!(text.contains("inside.txt"));
        assert!(text.contains("keep.txt"));
        assert!(!text.contains("skip.log"));
        assert!(!text.contains("gone.txt"));
        for letter in ["M", "A", "U", "D", "R", "C"] {
            assert!(
                !text_positions(&output)
                    .iter()
                    .any(|(painted, _)| painted == letter),
                "file tree painted status letter {letter}"
            );
        }
        let dots = status_dots(&output);
        let positions = text_positions(&output);
        assert_eq!(
            dot_for_label(&positions, &dots, "fresh.txt").fill,
            theme::SUCCESS
        );
        assert_eq!(
            dot_for_label(&positions, &dots, "inside.txt").fill,
            theme::SUCCESS
        );
        assert_eq!(
            dot_for_label(&positions, &dots, "newdir").fill,
            theme::SUCCESS
        );
        assert_eq!(
            dot_for_label(&positions, &dots, "keep.txt").fill,
            theme::WARNING
        );
        let ignored = positions
            .iter()
            .find(|(label, _)| label.contains("ignored"))
            .expect("ignored directory is still a tree row")
            .1;
        assert!(
            dots.iter()
                .all(|dot| (dot.center.y - ignored.y).abs() > 12.0),
            "an ignored-only directory must not show a status dot"
        );
    }

    #[test]
    fn git_view_row_shows_an_icon_and_a_dot_whose_tooltip_sits_on_the_dot() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("notes.txt"), "one\n").unwrap();
        fs::create_dir(root.join("vendor")).unwrap();
        let mut pane = ExplorerPane::new(&root, RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        let canonical = pane.root().expect("root").to_path_buf();
        let notes = canonical.join("notes.txt");
        let vendor = canonical.join("vendor");
        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                ..GitHeader::default()
            },
            status: Some(GitStatusSnapshot {
                groups: vec![
                    crate::worktree::GitStatusGroup {
                        title: crate::worktree::GROUP_CHANGES,
                        rows: vec![GitStatusRow {
                            letter: 'M',
                            kind: ChangeKind::Modified,
                            path: notes.clone(),
                            relative: PathBuf::from("notes.txt"),
                            is_directory: false,
                            original_relative: None,
                        }],
                    },
                    crate::worktree::GitStatusGroup {
                        title: crate::worktree::GROUP_UNTRACKED,
                        rows: vec![GitStatusRow {
                            letter: 'U',
                            kind: ChangeKind::New,
                            path: vendor.clone(),
                            relative: PathBuf::from("vendor"),
                            is_directory: true,
                            original_relative: None,
                        }],
                    },
                ],
                ..Default::default()
            }),
            ..ExplorerGitChrome::default()
        });
        pane.source_control_open = true;

        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        pane.set_ui_scope(egui::Id::unique("git-row-icon-dot"));
        let mut render = |pane: &mut ExplorerPane, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 620.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
            });
            output.textures_delta.clear();
            output
        };
        let click =
            |render: &mut dyn FnMut(&mut ExplorerPane, Vec<egui::Event>) -> egui::FullOutput,
             pane: &mut ExplorerPane,
             at: egui::Pos2| {
                let _ = render(pane, vec![egui::Event::PointerMoved(at)]);
                let _ = render(
                    pane,
                    vec![egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
                let _ = render(
                    pane,
                    vec![egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            };

        let git = render(&mut pane, Vec::new());
        let positions = text_positions(&git);
        for letter in ["M", "A", "U", "D", "R", "C"] {
            assert!(
                !positions.iter().any(|(painted, _)| painted == letter),
                "git view painted status letter {letter}"
            );
        }
        let notes_text = positions
            .iter()
            .find(|(label, _)| label.contains("notes.txt"))
            .expect("notes.txt")
            .1;
        let vendor_text = positions
            .iter()
            .find(|(label, _)| label.contains("vendor"))
            .expect("vendor")
            .1;
        assert!(
            (notes_text.y - vendor_text.y).abs() > 20.0,
            "rows stay on separate 24px lines"
        );
        let icons = textured_rects(&git);
        assert!(
            icons.iter().any(|rect| {
                rect.center().x < notes_text.x
                    && notes_text.x - rect.center().x < 24.0
                    && (rect.center().y - notes_text.y).abs() < 12.0
            }),
            "file icon must sit immediately before notes.txt"
        );
        assert!(
            icons.iter().any(|rect| {
                rect.center().x < vendor_text.x
                    && vendor_text.x - rect.center().x < 24.0
                    && (rect.center().y - vendor_text.y).abs() < 12.0
            }),
            "folder icon must sit immediately before vendor"
        );
        let dots = status_dots(&git);
        let notes_dot = dot_for_label(&positions, &dots, "notes.txt");
        let vendor_dot = dot_for_label(&positions, &dots, "vendor");
        assert_eq!(notes_dot.fill, theme::WARNING);
        assert_eq!(vendor_dot.fill, theme::SUCCESS);
        assert!(notes_dot.center.x > notes_text.x + 40.0);
        assert!(notes_dot.center.x > 800.0, "dot stays on the right");

        let hover_at =
            |render: &mut dyn FnMut(&mut ExplorerPane, Vec<egui::Event>) -> egui::FullOutput,
             pane: &mut ExplorerPane,
             at: egui::Pos2| {
                let moved = vec![egui::Event::PointerMoved(at)];
                let _ = render(pane, moved.clone());
                let _ = render(pane, moved);
                render(pane, Vec::new())
            };
        // Outside the old 12px square (center ± 6) but inside the 28×24 right-edge strip.
        let near_dot = notes_dot.center + egui::vec2(-10.0, -10.0);
        let dot_hover = hover_at(&mut render, &mut pane, near_dot);
        let modified = text_positions(&dot_hover)
            .into_iter()
            .find(|(label, _)| label == "Modified")
            .expect("kind tooltip");
        assert!(
            (modified.1.x - notes_dot.center.x).abs() < 80.0,
            "Modified tooltip must sit on the dot, not the far side of the row: {:?} vs {:?}",
            modified.1,
            notes_dot.center
        );
        assert!(
            !output_text(&dot_hover).contains(&notes.display().to_string()),
            "kind-strip hover must not also show the path"
        );
        let path_hover = hover_at(&mut render, &mut pane, notes_text);
        let path_text = output_text(&path_hover);
        assert!(
            path_text.contains("notes.txt"),
            "row hover keeps the path: {path_text}"
        );
        assert!(
            !text_positions(&path_hover)
                .iter()
                .any(|(label, _)| label == "Modified"),
            "path hover must not show the kind tooltip"
        );

        click(&mut render, &mut pane, notes_text);
        assert!(pane.take_preview_opened(), "clicking a file opens preview");
        click(&mut render, &mut pane, vendor_text);
        assert!(
            !pane.take_preview_opened(),
            "clicking a directory does not open preview"
        );

        pane.source_control_open = false;
        let tree_ctx = egui::Context::default();
        theme::install(&tree_ctx);
        tree_ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        pane.set_ui_scope(egui::Id::unique("file-tree-dot-tooltip"));
        let mut render_tree = |pane: &mut ExplorerPane, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 620.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = tree_ctx.run_ui(raw, |ui| {
                pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
            });
            output.textures_delta.clear();
            output
        };
        let tree = render_tree(&mut pane, Vec::new());
        let tree_positions = text_positions(&tree);
        let tree_dot = dot_for_label(&tree_positions, &status_dots(&tree), "notes.txt");
        let tree_near_dot = tree_dot.center + egui::vec2(-10.0, -10.0);
        let tree_hover = hover_at(&mut render_tree, &mut pane, tree_near_dot);
        let tree_modified = text_positions(&tree_hover)
            .into_iter()
            .find(|(label, _)| label == "Modified")
            .unwrap_or_else(|| {
                panic!(
                    "file-tree kind tooltip at {:?}: {}",
                    tree_dot.center,
                    output_text(&tree_hover)
                )
            });
        assert!(
            (tree_modified.1.x - tree_dot.center.x).abs() < 80.0,
            "file-tree tooltip must sit on the dot: {:?} vs {:?}",
            tree_modified.1,
            tree_dot.center
        );
        assert!(
            !output_text(&tree_hover).contains(&notes.display().to_string()),
            "file-tree kind-strip hover must not also show the path"
        );
        let tree_name = tree_positions
            .iter()
            .find(|(label, _)| label.contains("notes.txt"))
            .expect("tree notes")
            .1;
        let tree_path = hover_at(&mut render_tree, &mut pane, tree_name);
        assert!(output_text(&tree_path).contains(&notes.display().to_string()));
        assert!(
            !text_positions(&tree_path)
                .iter()
                .any(|(label, _)| label == "Modified"),
            "hovering the file name shows the path, not the kind"
        );
    }

    fn textured_rects(output: &egui::FullOutput) -> Vec<egui::Rect> {
        fn visit(shape: &egui::Shape, rects: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(rect) if rect.fill_texture_id() != egui::TextureId::default() => {
                    rects.push(rect.rect);
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        visit(shape, rects);
                    }
                }
                _ => {}
            }
        }
        let mut rects = Vec::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut rects);
        }
        rects
    }

    #[test]
    fn changed_file_row_shows_one_dot_and_an_unchanged_file_does_not() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("changed.txt"), "edited\n").unwrap();
        fs::write(temp.path().join("clean.txt"), "same\n").unwrap();
        fs::write(temp.path().join("both.txt"), "partial\n").unwrap();
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        let root = pane.root().expect("root").to_path_buf();
        let snapshot = crate::worktree::group_status(
            &crate::worktree::parse_porcelain_v1_z(" M changed.txt\0AM both.txt\0D  gone.txt\0"),
            &root,
            Some(root.as_path()),
        );
        let marks = file_status_marks(&snapshot);
        let changed = marks
            .get(&root.join("changed.txt"))
            .expect("modified file mark");
        assert_eq!(changed.tooltip(), "Modified");
        assert_eq!(folder_mark_color(changed), theme::WARNING);
        let mixed = marks.get(&root.join("both.txt")).expect("mixed file mark");
        assert_eq!(mixed.tooltip(), "New, Modified");
        assert_eq!(folder_mark_color(mixed), theme::ACCENT);
        assert!(!marks.contains_key(&root.join("clean.txt")));
        assert!(
            marks.contains_key(&root.join("gone.txt")),
            "a deleted path can be marked, but it must not become a row"
        );
        pane.apply_git_chrome(ExplorerGitChrome {
            status: Some(snapshot),
            ..ExplorerGitChrome::default()
        });
        assert_eq!(pane.visible_row_count(), 3);
        assert!(pane.rows.iter().all(|row| row.name != "gone.txt"));

        let ctx = egui::Context::default();
        theme::install(&ctx);
        pane.set_ui_scope(egui::Id::unique("file-dot"));
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 620.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
        });
        output.textures_delta.clear();
        let text = output_text(&output);
        assert!(text.contains("changed.txt"));
        assert!(text.contains("clean.txt"));
        assert!(text.contains("both.txt"));
        assert!(!text.contains("gone.txt"));
        for letter in ["M", "A", "U", "D", "R", "C"] {
            assert!(
                !text_positions(&output)
                    .iter()
                    .any(|(painted, _)| painted == letter),
                "file tree painted status letter {letter}"
            );
        }
        let dots = status_dots(&output);
        let positions = text_positions(&output);
        let changed_dot = dot_for_label(&positions, &dots, "changed.txt");
        let mixed_dot = dot_for_label(&positions, &dots, "both.txt");
        assert_eq!(changed_dot.fill, theme::WARNING);
        assert_eq!(mixed_dot.fill, theme::ACCENT);
        assert!((changed_dot.radius - 3.0).abs() < 0.01);
        assert!((changed_dot.center.x - mixed_dot.center.x).abs() < 0.01);
        let clean = positions
            .iter()
            .find(|(label, _)| label.contains("clean.txt"))
            .expect("clean file")
            .1;
        assert!(
            dots.iter().all(|dot| (dot.center.y - clean.y).abs() > 12.0),
            "unchanged file must not show a status dot"
        );
    }

    #[test]
    fn folder_dot_and_letter_colors_use_existing_tokens() {
        assert_eq!(change_kind_color(ChangeKind::New), theme::SUCCESS);
        assert_eq!(change_kind_color(ChangeKind::Modified), theme::WARNING);
        assert_eq!(change_kind_color(ChangeKind::Deleted), theme::ERROR);
        assert_eq!(change_kind_color(ChangeKind::Conflict), theme::ERROR);
        assert_eq!(change_kind_color(ChangeKind::Renamed), theme::INFO);
        let mixed = FolderMark {
            kinds: vec![ChangeKind::New, ChangeKind::Modified],
        };
        assert_eq!(folder_mark_color(&mixed), theme::ACCENT);
        let single = FolderMark {
            kinds: vec![ChangeKind::Deleted],
        };
        assert_eq!(folder_mark_color(&single), theme::ERROR);
    }

    #[test]
    fn opening_a_missing_file_reaches_the_missing_preview() {
        let temp = tempfile::tempdir().unwrap();
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && pane.root().is_none() {
            pane.tick(&mut log);
            std::thread::sleep(Duration::from_millis(5));
        }
        let root = pane.root().expect("root").to_path_buf();
        let missing = root.join("gone.txt");
        pane.open_preview(missing);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && pane.preview_document().is_none() {
            pane.tick(&mut log);
            std::thread::sleep(Duration::from_millis(5));
        }
        let document = pane.preview_document().expect("missing preview");
        assert_eq!(document.kind, PreviewKind::Missing);
        assert!(document.lines.is_empty());
    }

    /// A pane whose root is listed and that never installs a watcher. Landing
    /// the watcher queues one more root reload, so a test that swaps the tree
    /// worker while a load is in flight would depend on how fast the platform
    /// starts its watch stream.
    fn unwatched_pane(root: &Path, log: &mut DiagnosticLog) -> ExplorerPane {
        let mut pane = ExplorerPane::new(root, RootGeneration::INITIAL);
        // Dropping the installer discards the queued install and its result.
        pane.watcher_installer = WatcherInstaller::blocked();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !pane.is_root_ready() {
            pane.tick(log);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(pane.is_root_ready());
        pane
    }

    fn settle(pane: &mut ExplorerPane, log: &mut DiagnosticLog) {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            pane.tick(log);
            let idle = pane.reload_queue.is_empty()
                && pane.tree.as_ref().unwrap().loading_dirs().next().is_none();
            if idle || Instant::now() > end {
                assert!(idle, "timed out");
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn crowded_pane(root: &Path, log: &mut DiagnosticLog, count: usize) -> (ExplorerPane, PathBuf) {
        let p = root.join("p");
        let mut dirs = vec![p.clone()];
        for n in 0..count {
            let dir = p.join(format!("d{n:03}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("old.txt"), "o").unwrap();
            dirs.push(dir);
        }
        let mut pane = unwatched_pane(root, log);
        for dir in dirs {
            pane.toggle_dir(dir);
            settle(&mut pane, log);
        }
        (pane, p)
    }

    fn replace_crowd(root: &Path, p: &Path) {
        fs::rename(p, root.parent().unwrap().join("away")).unwrap();
        for n in 0..100 {
            let dir = p.join(format!("d{n:03}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("new.txt"), "n").unwrap();
        }
    }

    fn stale_rows(pane: &ExplorerPane) -> (usize, usize) {
        let rows = pane.tree.as_ref().unwrap().rows();
        let count = |name| rows.iter().filter(|r| r.name == name).count();
        (count("old.txt"), count("new.txt"))
    }

    #[test]
    fn a_created_burst_over_more_folders_than_one_tick_reloads_them_all() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("r");
        fs::create_dir(&root).unwrap();
        let mut log = DiagnosticLog::new();
        let (mut pane, p) = crowded_pane(&root, &mut log, 100);
        assert_eq!(stale_rows(&pane), (100, 0));
        replace_crowd(&root, &p);
        let generation = pane.generation;
        pane.apply_tree_events(vec![WatchEvent::created(&p, generation)], &mut log);
        settle(&mut pane, &mut log);
        assert_eq!(stale_rows(&pane), (0, 100));
    }

    #[test]
    fn a_rescan_over_more_folders_than_one_tick_reloads_them_all() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("r");
        fs::create_dir(&root).unwrap();
        let mut log = DiagnosticLog::new();
        let (mut pane, p) = crowded_pane(&root, &mut log, 100);
        replace_crowd(&root, &p);
        let generation = pane.generation;
        pane.apply_tree_events(vec![WatchEvent::rescan(&root, generation)], &mut log);
        settle(&mut pane, &mut log);
        assert_eq!(stale_rows(&pane), (0, 100));
    }

    #[test]
    fn the_reload_backlog_is_bounded_per_tick_deduplicated_and_dropped_with_the_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("r");
        fs::create_dir(&root).unwrap();
        let mut log = DiagnosticLog::new();
        let (mut pane, p) = crowded_pane(&root, &mut log, 100);
        let generation = pane.generation;
        let burst = vec![WatchEvent::created(&p, generation); 3];
        pane.apply_tree_events(burst, &mut log);
        assert_eq!(pane.reload_queue.len(), 102, "each folder once");
        pane.apply_tree_events(vec![WatchEvent::rescan(&root, generation)], &mut log);
        assert_eq!(pane.reload_queue.len(), 102, "a rescan adds nothing new");
        pane.drain_reload_queue();
        assert_eq!(pane.reload_queue.len(), 102 - MAX_RELOAD_DIRS_PER_EVENT);
        assert!(pane.has_pending_reloads());
        // Work that arrives later goes behind, so it cannot starve the rest.
        let last = pane.reload_queue.back().cloned().unwrap();
        pane.apply_tree_events(
            vec![WatchEvent::created(root.join("zz"), generation)],
            &mut log,
        );
        assert_eq!(pane.reload_queue.back(), Some(&root));
        assert_eq!(
            pane.reload_queue.get(pane.reload_queue.len() - 2),
            Some(&last)
        );
        pane.install_root(&root);
        assert!(pane.reload_queue.is_empty() && !pane.has_pending_reloads());
    }

    /// A worker that accepts 64 jobs and never runs them, so a stall is exact.
    fn stalled_worker() -> TreeWorker {
        let (jobs, job_rx) = mpsc::sync_channel::<TreeJob>(64);
        std::mem::forget(job_rx);
        let (_result_tx, results) = mpsc::sync_channel::<TreeResult>(1);
        TreeWorker { jobs, results }
    }

    #[test]
    fn a_stalled_worker_never_makes_the_drain_drop_a_load() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("r");
        fs::create_dir(&root).unwrap();
        let mut log = DiagnosticLog::new();
        let (mut pane, p) = crowded_pane(&root, &mut log, 200);
        pane.tree_worker = stalled_worker();
        let generation = pane.generation;
        pane.apply_tree_events(vec![WatchEvent::created(&p, generation)], &mut log);
        for _ in 0..6 {
            pane.drain_reload_queue();
        }
        let waiting = pane.reload_queue.clone();
        pane.drain_reload_queue();
        assert_eq!(pane.reload_queue, waiting, "no start while requests wait");
        let loading = pane.tree.as_ref().unwrap().loading_dirs().count();
        assert_eq!(
            loading,
            MAX_PENDING_TREE_LOADS + pane.pending_tree_loads.len(),
            "every folder marked loading has a request in the worker or waiting"
        );
        assert_eq!(pane.pending_tree_loads.len(), MAX_PENDING_TREE_LOADS);
        assert_eq!(
            pane.reload_queue.len(),
            202 - 2 * MAX_RELOAD_DIRS_PER_EVENT,
            "the drain stopped while requests were waiting"
        );
    }

    #[test]
    fn a_dropped_load_unmarks_the_folder_and_asks_for_it_again() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("r");
        fs::create_dir(&root).unwrap();
        let mut log = DiagnosticLog::new();
        let mut pane = unwatched_pane(&root, &mut log);
        pane.tree_worker = TreeWorker::blocked();
        let dirs: Vec<PathBuf> = (0..=MAX_PENDING_TREE_LOADS)
            .map(|n| root.join(format!("d{n:03}")))
            .collect();
        for dir in &dirs {
            fs::create_dir(dir).unwrap();
            pane.queue_load(dir.clone());
        }
        let tree = pane.tree.as_ref().unwrap();
        assert_eq!(tree.loading_dirs().count(), MAX_PENDING_TREE_LOADS);
        assert!(
            !tree.is_loading(&dirs[0]),
            "the dropped folder is not stuck"
        );
        assert_eq!(pane.reload_queue.front(), Some(&dirs[0]));
    }

    #[test]
    fn the_drain_skips_folders_that_are_neither_listed_nor_expanded() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("r");
        fs::create_dir(&root).unwrap();
        let mut log = DiagnosticLog::new();
        let mut pane = unwatched_pane(&root, &mut log);
        let gone = root.join("gone");
        pane.reload_queue.push_back(gone.clone());
        pane.drain_reload_queue();
        assert!(pane.reload_queue.is_empty());
        let tree = pane.tree.as_ref().unwrap();
        assert!(!tree.is_loading(&gone) && tree.listing(&gone).is_none());
    }

    #[test]
    fn a_backlog_asks_for_a_repaint_from_the_tree_even_with_no_file_open() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("r");
        fs::create_dir(&root).unwrap();
        let mut log = DiagnosticLog::new();
        let mut pane = unwatched_pane(&root, &mut log);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        pane.set_ui_scope(egui::Id::unique("backlog-repaint"));
        let mut delay = |pane: &mut ExplorerPane| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 620.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
            });
            output.textures_delta.clear();
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
        };
        delay(&mut pane);
        delay(&mut pane);
        assert!(
            delay(&mut pane) > Duration::from_secs(60),
            "idle pane asks for nothing"
        );
        pane.reload_queue.push_back(root.clone());
        let request = pane.tree.as_mut().unwrap().begin_load(&root).unwrap();
        let guard = pane.tree.as_ref().unwrap().path_guard().clone();
        pane.pending_tree_loads.offer(request, guard);
        // A folder marked loading animates; keep the check about the backlog.
        pane.tree.as_mut().unwrap().cancel_load(&root);
        delay(&mut pane);
        let gated = delay(&mut pane);
        assert!(
            gated > Duration::from_secs(60),
            "gated by the worker: it wakes the window when it is free, got {gated:?}"
        );
        pane.pending_tree_loads.take();
        assert_eq!(delay(&mut pane), Duration::ZERO, "it can progress");
    }

    #[test]
    fn a_dropped_first_load_still_opens_its_folder_once_the_worker_runs() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("r");
        fs::create_dir(&root).unwrap();
        let mut log = DiagnosticLog::new();
        let (mut pane, p) = crowded_pane(&root, &mut log, 200);
        pane.tree_worker = stalled_worker();
        let generation = pane.generation;
        pane.apply_tree_events(vec![WatchEvent::created(&p, generation)], &mut log);
        for _ in 0..3 {
            pane.drain_reload_queue();
        }
        let clicked: Vec<PathBuf> = (0..70).map(|n| root.join(format!("q{n:02}"))).collect();
        for dir in &clicked {
            fs::create_dir(dir).unwrap();
            pane.toggle_dir(dir.clone());
        }
        // The jobs the stalled worker took are gone with it.
        let waiting: Vec<PathBuf> = pane
            .pending_tree_loads
            .jobs
            .iter()
            .map(|(request, _)| request.dir().to_path_buf())
            .collect();
        let lost: Vec<PathBuf> = pane
            .tree
            .as_ref()
            .unwrap()
            .loading_dirs()
            .filter(|dir| !waiting.iter().any(|w| w == dir))
            .map(Path::to_path_buf)
            .collect();
        for dir in lost {
            pane.tree.as_mut().unwrap().cancel_load(&dir);
        }
        pane.tree_worker = TreeWorker::start(AppWake::new());
        settle(&mut pane, &mut log);
        let tree = pane.tree.as_ref().unwrap();
        for dir in &clicked {
            assert!(tree.is_loaded(dir) && tree.is_expanded(dir), "{dir:?}");
        }
    }

    #[test]
    fn a_requeued_folder_is_not_queued_twice() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("r");
        fs::create_dir(&root).unwrap();
        let mut log = DiagnosticLog::new();
        let mut pane = unwatched_pane(&root, &mut log);
        pane.tree_worker = TreeWorker::blocked();
        let dirs: Vec<PathBuf> = (0..=MAX_PENDING_TREE_LOADS)
            .map(|n| root.join(format!("d{n:03}")))
            .collect();
        pane.reload_queue.push_back(dirs[0].clone());
        for dir in &dirs {
            fs::create_dir(dir).unwrap();
            pane.queue_load(dir.clone());
        }
        assert_eq!(
            pane.reload_queue.iter().filter(|d| **d == dirs[0]).count(),
            1
        );
    }

    #[test]
    fn skipped_entries_do_not_use_up_the_budget_of_a_tick() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("r");
        fs::create_dir(&root).unwrap();
        let mut log = DiagnosticLog::new();
        let mut pane = unwatched_pane(&root, &mut log);
        for n in 0..(2 * MAX_RELOAD_DIRS_PER_EVENT) {
            pane.reload_queue.push_back(root.join(format!("gone{n}")));
        }
        pane.reload_queue.push_back(root.clone());
        pane.drain_reload_queue();
        assert!(pane.reload_queue.is_empty());
        assert!(pane.tree.as_ref().unwrap().is_loading(&root));
    }

    #[test]
    fn a_refused_background_reload_leaves_the_open_file_alone() {
        let temp = tempfile::tempdir().unwrap();
        let (mut pane, _log, _file) = pane_with_open_file(temp.path(), "open.txt", "text");
        let root = pane.root.clone().unwrap();
        fs::write(root.join("a"), "now a file").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let before = pane.preview.error.clone();
        for dir in [root.join("a/b"), outside.path().join("b")] {
            pane.queue_reload(dir);
            assert_eq!(pane.preview.error, before);
        }
    }

    #[test]
    fn a_new_root_forgets_the_reloads_the_old_one_asked_for() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("first.txt"), "1").unwrap();
        let mut log = DiagnosticLog::new();
        let mut pane = unwatched_pane(temp.path(), &mut log);
        let root = pane.root.clone().expect("root");
        pane.tree_worker = TreeWorker::blocked();
        pane.queue_reload(root.clone());
        pane.queue_reload(root.clone());
        assert!(pane.reload_after.contains(&root));

        // The same folder as a new root is listed once, not once more for
        // what its predecessor waited for.
        pane.tree_worker = TreeWorker::start(AppWake::new());
        pane.install_root(&root);
        assert!(pane.reload_after.is_empty());
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !pane.is_root_ready() {
            pane.tick(&mut log);
            std::thread::sleep(Duration::from_millis(5));
        }
        let tree = pane.tree.as_ref().unwrap();
        assert!(tree.is_loaded(&root) && !tree.is_loading(&root));
    }

    #[test]
    fn tree_queue_saturation_keeps_cached_rows_and_does_not_install_errors() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("keep.txt"), "keep").unwrap();
        let mut log = DiagnosticLog::new();
        let mut pane = unwatched_pane(temp.path(), &mut log);
        let rows_before = pane.visible_row_count();
        assert!(rows_before >= 1);

        pane.tree_worker = TreeWorker::blocked();
        if let Some(root) = pane.root.clone() {
            pane.queue_reload(root);
        }
        assert!(!pane.pending_tree_loads.is_empty());
        assert_eq!(pane.visible_row_count(), rows_before);
        assert!(pane.root_error().is_none());
        pane.retry_pending_tree_loads();
        assert_eq!(pane.visible_row_count(), rows_before);
    }

    #[test]
    fn a_reload_requested_during_a_load_runs_after_it_lands() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("first.txt"), "1").unwrap();
        let mut log = DiagnosticLog::new();
        let mut pane = unwatched_pane(temp.path(), &mut log);
        let root = pane.root.clone().expect("root");

        // A load is in flight (its worker is not running yet) when a change
        // asks for another: it used to be dropped.
        pane.tree_worker = TreeWorker::blocked();
        pane.queue_reload(root.clone());
        fs::write(temp.path().join("second.txt"), "2").unwrap();
        pane.queue_reload(root.clone());
        assert!(
            pane.reload_after.contains(&root),
            "the reload is remembered"
        );

        pane.tree_worker = TreeWorker::start(AppWake::new());
        pane.retry_pending_tree_loads();
        let deadline = Instant::now() + Duration::from_secs(3);
        let listed = |pane: &ExplorerPane| {
            pane.tree
                .as_ref()
                .is_some_and(|tree| tree.is_loaded(&root) && !tree.is_loading(&root))
        };
        while Instant::now() < deadline && !(listed(&pane) && pane.reload_after.is_empty()) {
            pane.tick(&mut log);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(pane.reload_after.is_empty(), "the remembered reload ran");
        assert!(listed(&pane));
        assert!(
            pane.tree
                .as_ref()
                .unwrap()
                .listing(&root)
                .is_some_and(|listing| listing
                    .entries
                    .iter()
                    .any(|entry| entry.path.ends_with("second.txt"))),
            "the listing shows the file created while the load was in flight"
        );
    }

    /// An entry moved into a folder is selected there while a listing of the
    /// folder from before the move is still on its way.
    #[test]
    fn a_listing_from_before_a_move_keeps_the_moved_entry_selected() {
        let temp = tempfile::tempdir().unwrap();
        let mut log = DiagnosticLog::new();
        let mut pane = unwatched_pane(temp.path(), &mut log);
        let root = pane.root.clone().expect("root");
        let (jobs, taken) = mpsc::sync_channel(4);
        let (answer, results) = mpsc::sync_channel(4);
        pane.tree_worker = TreeWorker { jobs, results };
        let guard = pane.tree.as_ref().unwrap().path_guard().clone();
        let listing = |pane: &ExplorerPane| DirListing::load(&guard, &root, pane.generation);

        let request = pane.tree.as_mut().unwrap().begin_load(&root).unwrap();
        let before = listing(&pane).unwrap();
        let moved = root.join("moved.txt");
        fs::write(&moved, "here now").unwrap();
        pane.queue_reload(root.clone());
        pane.apply_selection_path(&moved);
        answer
            .send(TreeResult {
                request,
                listing: Ok(before),
            })
            .unwrap();
        pane.poll_tree_results(&mut log);
        let selection = |pane: &ExplorerPane| {
            let tree = pane.tree.as_ref().unwrap();
            tree.selection().map(Path::to_path_buf)
        };
        assert_eq!(selection(&pane), Some(moved.clone()));

        // The listing that was asked for then does decide.
        fs::remove_file(&moved).unwrap();
        let request = taken.try_recv().expect("asked again").request;
        let after = listing(&pane).unwrap();
        answer
            .send(TreeResult {
                request,
                listing: Ok(after),
            })
            .unwrap();
        pane.poll_tree_results(&mut log);
        assert_eq!(selection(&pane), None);
    }

    #[test]
    fn low_contrast_preview_spans_are_lifted_to_aa_before_rendering() {
        let background = [theme::BG_CARD.r(), theme::BG_CARD.g(), theme::BG_CARD.b()];
        let lifted = ensure_preview_contrast([30, 32, 34], background);
        assert!(
            contrast_ratio(lifted, background) >= 4.5,
            "adjusted syntax color still fails AA: {lifted:?}"
        );
        // A color that already passes is left untouched.
        let readable = ensure_preview_contrast([230, 232, 236], background);
        assert_eq!(readable, [230, 232, 236]);
    }

    #[test]
    fn preview_clears_content_when_the_selected_path_changes() {
        let mut preview = PreviewState::default();
        let first = Path::new("/tmp/first.txt");
        let second = Path::new("/tmp/second.txt");
        preview.begin_request(first, 1);
        preview.document = Some(dummy_document(first));
        preview.begin_request(first, 2);
        assert!(
            preview.document.is_some(),
            "same-path refresh retains content"
        );
        preview.begin_request(second, 3);
        assert!(
            preview.document.is_none(),
            "new path must clear stale content"
        );
    }

    #[test]
    fn pending_tree_loads_coalesce_by_directory_and_stay_bounded() {
        let temp = tempfile::tempdir().unwrap();
        for index in 0..(MAX_PENDING_TREE_LOADS + 5) {
            fs::create_dir_all(temp.path().join(format!("d{index}"))).unwrap();
        }
        let mut tree = TreeModel::new(temp.path(), RootGeneration::INITIAL).unwrap();
        let guard = tree.path_guard().clone();
        let first = tree.begin_load(temp.path()).unwrap();
        let mut pending = PendingTreeLoads::default();
        pending.offer(first.clone(), guard.clone());
        pending.offer(first.clone(), guard.clone());
        assert_eq!(pending.len(), 1, "duplicate directory coalesces");
        for index in 0..(MAX_PENDING_TREE_LOADS + 5) {
            let dir = temp.path().join(format!("d{index}"));
            let request = tree.begin_load(&dir).unwrap();
            pending.offer(request, guard.clone());
        }
        assert_eq!(pending.len(), MAX_PENDING_TREE_LOADS);
        assert_eq!(pending.take().len(), MAX_PENDING_TREE_LOADS);
        assert_eq!(pending.len(), 0);
    }

    #[test]
    fn stale_watcher_install_result_is_discarded() {
        let temp = tempfile::tempdir().unwrap();
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::new(4));
        pane.watcher_loading = true;
        pane.apply_watcher_result(WatcherResult {
            generation: RootGeneration::new(3),
            watcher: Err("stale".to_owned()),
        });
        assert!(pane.watcher_error().is_none());
        assert!(pane.watcher_loading());
    }

    /// Upper bound of a wait for a background root or preview load. It is a
    /// test bound, not a product budget (those are measured on their own):
    /// on a loaded CI runner, with the whole crate's tests in parallel, a
    /// preview load outlasted 3 s on unchanged code.
    const LOAD_DEADLINE: Duration = Duration::from_secs(30);

    fn wait_for_root(pane: &mut ExplorerPane, log: &mut DiagnosticLog) {
        let deadline = Instant::now() + LOAD_DEADLINE;
        while Instant::now() < deadline && !pane.is_root_ready() {
            pane.tick(log);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(pane.is_root_ready());
    }

    fn wait_for_preview(pane: &mut ExplorerPane, log: &mut DiagnosticLog) {
        let deadline = Instant::now() + LOAD_DEADLINE;
        while Instant::now() < deadline && pane.preview_document().is_none() {
            pane.tick(log);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(pane.preview_document().is_some());
    }

    fn status_dots(output: &egui::FullOutput) -> Vec<egui::epaint::CircleShape> {
        fn visit(shape: &egui::Shape, dots: &mut Vec<egui::epaint::CircleShape>) {
            match shape {
                egui::Shape::Circle(circle) if (circle.radius - 3.0).abs() < 0.1 => {
                    dots.push(*circle);
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        visit(shape, dots);
                    }
                }
                _ => {}
            }
        }
        let mut dots = Vec::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut dots);
        }
        dots
    }

    fn dot_for_label(
        positions: &[(String, egui::Pos2)],
        dots: &[egui::epaint::CircleShape],
        label: &str,
    ) -> egui::epaint::CircleShape {
        let text = positions
            .iter()
            .find(|(painted, _)| painted.contains(label))
            .unwrap_or_else(|| panic!("missing row {label}"))
            .1;
        *dots
            .iter()
            .find(|dot| (dot.center.y - text.y).abs() < 16.0)
            .unwrap_or_else(|| panic!("{label} has no status dot; dots={dots:?} text={text:?}"))
    }

    fn text_positions(output: &egui::FullOutput) -> Vec<(String, egui::Pos2)> {
        fn visit(shape: &egui::Shape, positions: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Text(text) => positions.push((text.galley.job.text.clone(), text.pos)),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        visit(shape, positions);
                    }
                }
                _ => {}
            }
        }
        let mut positions = Vec::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut positions);
        }
        positions
    }

    #[test]
    fn opening_a_file_requests_the_preview_surface_and_focus() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("main.rs");
        fs::write(&file, "fn main() {}\n").unwrap();
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        pane.open_preview(file.clone());
        assert!(pane.take_preview_opened(), "file open must select preview");
        assert!(!pane.take_preview_opened(), "the event is consumed once");
        assert_eq!(pane.preview_path(), Some(file.as_path()));
        wait_for_preview(&mut pane, &mut log);

        let ctx = egui::Context::default();
        theme::install(&ctx);
        pane.set_ui_scope(egui::Id::unique("test-preview-scope"));
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 620.0),
            )),
            ..Default::default()
        };
        let mut action = None;
        let mut output = ctx.run_ui(raw, |ui| {
            action = Some(pane.preview_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0)));
        });
        output.textures_delta.clear();
        assert_eq!(action, Some(PreviewUiAction::None));
        assert_eq!(
            ctx.memory(|memory| memory.focused()),
            Some(pane.preview_focus_id())
        );
        let text = output_text(&output);
        assert!(ctx
            .read_response(pane.preview_action_id(PreviewAction::Close))
            .is_some());
        assert!(ctx
            .read_response(pane.preview_action_id(PreviewAction::Refresh))
            .is_some());
        assert!(!text.contains("Copy path"));
        assert!(
            ctx.read_response(pane.preview_action_id(PreviewAction::Save))
                .is_some(),
            "a writable file is editable"
        );
        assert!(
            !text.contains("read-only"),
            "a writable file shows no read-only label"
        );
        assert!(!text.contains("Select a file"));
    }

    #[test]
    fn selecting_an_error_row_never_opens_or_replaces_a_preview() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("open.txt");
        fs::write(&file, "open").unwrap();
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        pane.open_preview(file.clone());
        wait_for_preview(&mut pane, &mut log);
        pane.take_preview_opened();

        pane.select_row_click(&TreeRow {
            path: temp.path().join("unreadable"),
            name: "unreadable".to_owned(),
            depth: 0,
            kind: EntryKind::Error,
            expanded: false,
            selected: false,
            error: Some("permission denied".to_owned()),
        });
        assert_eq!(pane.preview_path(), Some(file.as_path()));
        assert!(!pane.take_preview_opened());
        assert_eq!(pane.preview.error, None);
    }

    #[test]
    fn preview_line_numbers_stay_fixed_when_code_scrolls_horizontally() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("long.txt");
        fs::write(&file, format!("{}\nsecond\n", "x".repeat(200))).unwrap();
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        pane.open_preview(file);
        wait_for_preview(&mut pane, &mut log);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        pane.set_ui_scope(egui::Id::unique("fixed-gutter"));
        let mut render = |events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                let _ = pane.preview_ui(ui, &mut log, &theme::Layout::for_window(1280.0, 800.0));
            });
            output.textures_delta.clear();
            output
        };
        let initial = text_positions(&render(vec![egui::Event::PointerMoved(egui::pos2(
            600.0, 300.0,
        ))]));
        let line_one = initial
            .iter()
            .find(|(text, _)| text.trim() == "1")
            .map(|(_, pos)| *pos)
            .expect("line number 1");
        for _ in 0..3 {
            let _ = render(vec![
                egui::Event::PointerMoved(egui::pos2(600.0, 300.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(-160.0, 0.0),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                },
            ]);
        }
        let scrolled = text_positions(&render(Vec::new()));
        let line_one_after = scrolled
            .iter()
            .find(|(text, _)| text.trim() == "1")
            .map(|(_, pos)| *pos)
            .expect("line number 1 after scroll");
        assert!(
            (line_one_after.x - line_one.x).abs() < 0.01,
            "gutter moved horizontally: {line_one:?} -> {line_one_after:?}"
        );
        let code_before = initial
            .iter()
            .find(|(text, _)| text.contains("xxxx"))
            .map(|(_, pos)| *pos)
            .expect("code line");
        let code_after = scrolled
            .iter()
            .find(|(text, _)| text.contains("xxxx"))
            .map(|(_, pos)| *pos)
            .expect("code line after horizontal scroll");
        assert!(
            code_after.x < code_before.x - 1.0,
            "code did not scroll horizontally: {code_before:?} -> {code_after:?}"
        );
    }

    #[test]
    fn compact_preview_keeps_save_and_close_reachable() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("compact.rs");
        fs::write(&file, "fn main() {}\n").unwrap();
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        pane.open_preview(file);
        wait_for_preview(&mut pane, &mut log);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        pane.set_ui_scope(egui::Id::unique("compact-preview-scope"));
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(410.0, 392.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            let _ = pane.preview_ui(ui, &mut log, &theme::Layout::for_window(720.0, 480.0));
        });
        output.textures_delta.clear();
        let text = output_text(&output);
        assert!(text.contains("EDITOR"));
        assert!(ctx
            .read_response(pane.preview_action_id(PreviewAction::Save))
            .is_some());
        assert!(!text.contains("read-only"));
        assert!(ctx
            .read_response(pane.preview_action_id(PreviewAction::Close))
            .is_some());
        assert!(ctx
            .read_response(pane.preview_action_id(PreviewAction::Refresh))
            .is_some());
    }

    fn tree_key_frame(
        ctx: &egui::Context,
        pane: &mut ExplorerPane,
        log: &mut DiagnosticLog,
        width: f32,
        height: f32,
        keys: &[egui::Key],
    ) -> egui::FullOutput {
        let events = keys
            .iter()
            .map(|key| egui::Event::Key {
                key: *key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
            .collect();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, height),
            )),
            events,
            ..Default::default()
        };
        let layout = theme::Layout::for_window(width, height);
        let mut output = ctx.run_ui(raw, |ui| pane.tree_ui(ui, log, &layout));
        output.textures_delta.clear();
        output
    }

    #[test]
    fn keyboard_moves_selection_and_activates_only_on_enter_at_both_sizes() {
        for (width, height) in [(1280.0, 800.0), (720.0, 480.0)] {
            let temp = tempfile::tempdir().unwrap();
            let directory = temp.path().join("dir");
            fs::create_dir(&directory).unwrap();
            fs::write(directory.join("nested.txt"), "nested").unwrap();
            let file = temp.path().join("b.txt");
            fs::write(&file, "file").unwrap();
            let expected_directory = directory.canonicalize().unwrap();
            let expected_file = file.canonicalize().unwrap();
            let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
            // Keyboard behavior is the subject here; a live watcher must not
            // reorder or reload the fixture rows between key frames.
            pane.watcher_installer = WatcherInstaller::blocked();
            pane.watcher_loading = false;
            let mut log = DiagnosticLog::new();
            wait_for_root(&mut pane, &mut log);
            let ctx = egui::Context::default();
            theme::install(&ctx);
            pane.set_ui_scope(egui::Id::unique(("keyboard-tree", width as u32)));
            tree_key_frame(&ctx, &mut pane, &mut log, width, height, &[]);
            let tree_id = pane.tree_focus_id();
            let container = ctx.read_response(tree_id).expect("tree container");
            assert!(container.sense.is_focusable());
            let row = ctx
                .read_response(pane.row_widget_id(0))
                .expect("first tree row");
            assert!(
                !row.sense.is_focusable(),
                "rows must not be individual Tab stops"
            );
            ctx.memory_mut(|memory| memory.request_focus(tree_id));
            tree_key_frame(&ctx, &mut pane, &mut log, width, height, &[]);
            tree_key_frame(&ctx, &mut pane, &mut log, width, height, &[]);
            assert_eq!(
                pane.selected_path(),
                Some(expected_directory.as_path()),
                "focusing the tree must select the first row without activating it"
            );
            assert!(pane.preview_path().is_none());

            tree_key_frame(
                &ctx,
                &mut pane,
                &mut log,
                width,
                height,
                &[egui::Key::ArrowDown],
            );
            assert_eq!(pane.selected_path(), Some(expected_file.as_path()));
            assert!(pane.preview_path().is_none());
            tree_key_frame(&ctx, &mut pane, &mut log, width, height, &[egui::Key::Home]);
            assert_eq!(pane.selected_path(), Some(expected_directory.as_path()));
            assert!(pane.preview_path().is_none());
            tree_key_frame(&ctx, &mut pane, &mut log, width, height, &[egui::Key::End]);
            assert_eq!(pane.selected_path(), Some(expected_file.as_path()));
            assert!(pane.preview_path().is_none());
            tree_key_frame(&ctx, &mut pane, &mut log, width, height, &[egui::Key::Home]);
            assert_eq!(pane.selected_path(), Some(expected_directory.as_path()));
            assert!(pane.preview_path().is_none());

            tree_key_frame(
                &ctx,
                &mut pane,
                &mut log,
                width,
                height,
                &[egui::Key::Enter],
            );
            assert!(
                pane.preview_path().is_none(),
                "Enter on a directory must toggle it, not open a preview"
            );
            let deadline = Instant::now() + Duration::from_secs(3);
            while pane.visible_row_count() < 3 && Instant::now() < deadline {
                pane.tick(&mut log);
                std::thread::sleep(Duration::from_millis(5));
            }
            tree_key_frame(&ctx, &mut pane, &mut log, width, height, &[]);
            assert_eq!(pane.visible_row_count(), 3);
            tree_key_frame(
                &ctx,
                &mut pane,
                &mut log,
                width,
                height,
                &[egui::Key::ArrowDown],
            );
            let expected_nested = expected_directory.join("nested.txt");
            assert_eq!(pane.selected_path(), Some(expected_nested.as_path()));
            assert!(pane.preview_path().is_none());
            tree_key_frame(
                &ctx,
                &mut pane,
                &mut log,
                width,
                height,
                &[egui::Key::PageDown],
            );
            assert_eq!(pane.selected_path(), Some(expected_file.as_path()));
            assert!(pane.preview_path().is_none());
            tree_key_frame(&ctx, &mut pane, &mut log, width, height, &[egui::Key::Home]);
            tree_key_frame(&ctx, &mut pane, &mut log, width, height, &[egui::Key::End]);
            assert!(pane.preview_path().is_none());
            tree_key_frame(
                &ctx,
                &mut pane,
                &mut log,
                width,
                height,
                &[egui::Key::Enter],
            );
            assert_eq!(pane.preview_path(), Some(expected_file.as_path()));
        }
    }

    #[test]
    fn rows_that_share_a_path_are_selected_together() {
        let temp = tempfile::tempdir().unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            fs::write(temp.path().join(name), "x").unwrap();
        }
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        assert_eq!(pane.visible_row_count(), 3);
        // As the error row of an unreadable folder has the folder's path.
        pane.rows[1].path = pane.rows[0].path.clone();
        let flags = |pane: &ExplorerPane| -> Vec<bool> {
            pane.rows.iter().map(|row| row.selected).collect()
        };
        let (shared, other) = (pane.rows[0].path.clone(), pane.rows[2].path.clone());
        pane.apply_selection_path(&shared);
        assert_eq!(flags(&pane), [true, true, false]);
        pane.apply_selection_path(&other);
        assert_eq!(flags(&pane), [false, false, true]);
        // The same path, spelled in another way.
        pane.apply_selection_path(&shared.parent().unwrap().join("./a.txt"));
        assert!(!pane.rows_dirty);
        assert_eq!(flags(&pane), [true, true, false]);
    }

    #[test]
    fn ten_thousand_row_selection_updates_flags_without_rebuilding() {
        let temp = tempfile::tempdir().unwrap();
        for index in 0..10_000 {
            fs::write(temp.path().join(format!("file-{index:05}.txt")), "x").unwrap();
        }
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        assert_eq!(pane.visible_row_count(), 10_000);
        let rebuilds = pane.row_rebuilds();
        // Warm caches before measuring; the contract is steady-state selection
        // cost, not first-touch page faults from creating 10k files.
        for _ in 0..200 {
            pane.move_selection(1);
        }
        // Median of three p95 batches keeps the 5ms contract while tolerating
        // one scheduler- or I/O-noisy batch on hosted runners.
        let mut p95s = Vec::with_capacity(3);
        for _ in 0..3 {
            let mut samples = Vec::with_capacity(200);
            for _ in 0..200 {
                let started = Instant::now();
                pane.move_selection(1);
                samples.push(started.elapsed());
            }
            samples.sort_unstable();
            p95s.push(samples[189]);
        }
        p95s.sort_unstable();
        let p95 = p95s[1];
        // Test-local guard. The product contract is a 60 Hz frame p95 below
        // 16.667 ms (wiki/performance.md). macOS arm64 and Linux keep a 5 ms
        // guard; Windows CI debug runners exceed it, so they get one frame.
        // The value is also reported via stderr, which libtest does not
        // capture, and the rebuild assertion below guards the O(1) selection
        // path on every platform.
        let budget = if cfg!(windows) {
            Duration::from_millis(16)
        } else {
            Duration::from_millis(5)
        };
        use std::io::Write as _;
        let _ = writeln!(
            std::io::stderr(),
            "10k-row selection median p95 was {p95:?} (budget {budget:?}; batch p95s {p95s:?})"
        );
        assert_eq!(
            pane.row_rebuilds(),
            rebuilds,
            "selection movement must not rebuild all rows"
        );
        assert!(
            p95 < budget,
            "10k-row selection median p95 was {p95:?} (budget {budget:?})"
        );
        assert!(pane.preview_path().is_none());
        assert!(pane.selected_path().is_some());
        let rebuilds_before_click = pane.row_rebuilds();
        let first = pane.rows[0].clone();
        pane.select_row_click(&first);
        assert_eq!(
            pane.row_rebuilds(),
            rebuilds_before_click,
            "click selection must not rebuild all rows"
        );
    }

    #[test]
    fn a_new_root_clears_the_previous_preview() {
        let temp = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let file = temp.path().join("open.txt");
        fs::write(&file, "open").unwrap();
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        pane.open_preview(file);
        wait_for_preview(&mut pane, &mut log);
        pane.take_preview_opened();

        pane.install_root(other.path());
        assert!(pane.preview_path().is_none());
        assert!(pane.preview_document().is_none());
        assert!(!pane.take_preview_opened());
        assert_eq!(
            pane.root(),
            Some(other.path().canonicalize().unwrap().as_path())
        );
    }

    #[test]
    fn virtualized_tree_rows_fill_the_explorer_body() {
        let temp = tempfile::tempdir().unwrap();
        for index in 0..60 {
            fs::write(temp.path().join(format!("file-{index:03}.txt")), "x").unwrap();
        }
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        let total = pane.visible_row_count();
        assert!(
            total > 40,
            "need more rows than the body can show, got {total}"
        );

        let ctx = egui::Context::default();
        theme::install(&ctx);
        pane.set_ui_scope(egui::Id::unique("explorer-row-fill"));
        tree_key_frame(&ctx, &mut pane, &mut log, 1280.0, 800.0, &[]);

        let body = ctx
            .read_response(pane.tree_focus_id())
            .expect("tree container");
        let mut painted = 0usize;
        let mut lowest = f32::NEG_INFINITY;
        let mut row_height = None;
        for index in 0..total {
            if let Some(response) = ctx.read_response(pane.row_widget_id(index)) {
                painted += 1;
                lowest = lowest.max(response.rect.bottom());
                row_height = Some(response.rect.height());
            }
        }
        assert!(painted > 0, "no tree rows were painted");
        assert!(
            painted < total,
            "expected a virtual window, painted {painted} of {total}"
        );
        assert_eq!(row_height, Some(24.0), "row height must stay 24px");
        let gap = body.rect.bottom() - lowest;
        assert!(
            gap < 1.0,
            "virtual row window stops short of the explorer body by {gap}px \
             (lowest={lowest}, body_bottom={}, painted={painted}/{total})",
            body.rect.bottom()
        );
    }

    fn remote_projection() -> crate::remote_workspace::WorkspaceProjection {
        use crate::remote_workspace::{
            DirectoryProjection, ExplorerMode, Freshness, RootSource, WorkspaceProjection,
        };
        use made_remote::protocol::{DirectoryEntry, EntryKind as RemoteEntryKind, RemotePath};

        let root = RemotePath::new(b"/home/vscode".to_vec()).unwrap();
        let readme = RemotePath::new(b"/home/vscode/README.md".to_vec()).unwrap();
        let src = RemotePath::new(b"/home/vscode/src".to_vec()).unwrap();
        let main = RemotePath::new(b"/home/vscode/src/main.rs".to_vec()).unwrap();
        let mut directories = std::collections::HashMap::new();
        directories.insert(
            root.clone(),
            DirectoryProjection {
                path: root.clone(),
                entries: vec![
                    DirectoryEntry {
                        path: readme,
                        kind: RemoteEntryKind::File,
                    },
                    DirectoryEntry {
                        path: src.clone(),
                        kind: RemoteEntryKind::Directory,
                    },
                ],
                truncated: false,
                freshness: Freshness::Current,
            },
        );
        directories.insert(
            src.clone(),
            DirectoryProjection {
                path: src.clone(),
                entries: vec![DirectoryEntry {
                    path: main,
                    kind: RemoteEntryKind::File,
                }],
                truncated: false,
                freshness: Freshness::Current,
            },
        );
        WorkspaceProjection {
            source: RootSource::Launch,
            requested_root: None,
            root_state: Freshness::Current,
            root_gone: false,
            directories,
            expanded: std::collections::HashSet::from([src]),
            selected: Some(RemotePath::new(b"/home/vscode/README.md".to_vec()).unwrap()),
            git_selected: None,
            git_root_known: false,
            preview: None,
            preview_revision: 0,
            revision: 0,
            git: Vec::new(),
            git_view: None,
            sessions: None,
            session_state: Freshness::Stale,
            integration_error: None,
            focus: None,
            grok: None,
            claude: None,
            antigravity: None,
            codex: None,
            mode: ExplorerMode::Files,
            cleanup_unconfirmed: false,
            delete: None,
            branch_write: None,
            sync_write: None,
        }
    }

    fn remote_render_ctx(
        projection: &crate::remote_workspace::WorkspaceProjection,
        root: &made_remote::protocol::RemotePath,
    ) -> (egui::Context, egui::FullOutput, Vec<RemoteExplorerAction>) {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let layout = theme::Layout::for_window(1280.0, 800.0);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let mut actions = Vec::new();
        let mut cache = RemoteExplorerCache::default();
        let mut output = ctx.run_ui(raw, |ui| {
            actions = remote_explorer_ui(
                ui,
                root,
                projection,
                &layout,
                RemoteExplorerOptions {
                    scope: egui::Id::unique("remote-explorer-test"),
                    native_backdrop: false,
                    allow_root_retry: true,
                },
                &mut cache,
            );
        });
        output.textures_delta.clear();
        (ctx, output, actions)
    }

    fn remote_render(
        projection: &crate::remote_workspace::WorkspaceProjection,
        root: &made_remote::protocol::RemotePath,
    ) -> (egui::FullOutput, Vec<RemoteExplorerAction>) {
        let (_ctx, output, actions) = remote_render_ctx(projection, root);
        (output, actions)
    }

    fn remote_render_with_retry(
        projection: &crate::remote_workspace::WorkspaceProjection,
        root: &made_remote::protocol::RemotePath,
        allow_retry: bool,
    ) -> egui::FullOutput {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let layout = theme::Layout::for_window(1280.0, 800.0);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let mut cache = RemoteExplorerCache::default();
        let mut output = ctx.run_ui(raw, |ui| {
            let _ = remote_explorer_ui(
                ui,
                root,
                projection,
                &layout,
                RemoteExplorerOptions {
                    scope: egui::Id::unique("remote-explorer-retry-test"),
                    native_backdrop: false,
                    allow_root_retry: allow_retry,
                },
                &mut cache,
            );
        });
        output.textures_delta.clear();
        output
    }

    #[test]
    fn disconnected_remote_error_hides_the_inert_retry_action() {
        use crate::remote_workspace::{ExplorerMode, Freshness, RootSource};
        use made_remote::protocol::{ErrorCode, RemotePath};

        let root = RemotePath::new(b"/home/vscode".to_vec()).unwrap();
        let mut projection = remote_projection();
        projection.source = RootSource::Launch;
        projection.requested_root = None;
        projection.root_state = Freshness::Unavailable(ErrorCode::Unavailable);
        projection.directories.clear();
        projection.expanded.clear();
        projection.selected = None;
        projection.git_selected = None;
        projection.git_root_known = false;
        projection.git.clear();
        projection.git_view = None;
        projection.mode = ExplorerMode::Files;

        let disconnected = output_text(&remote_render_with_retry(&projection, &root, false));
        assert!(
            disconnected.contains("Explorer unavailable"),
            "{disconnected:?}"
        );
        assert!(
            !disconnected.contains("Retry"),
            "a pre-attach failure must not offer an inert Retry: {disconnected:?}"
        );

        let connected = output_text(&remote_render_with_retry(&projection, &root, true));
        assert!(
            connected.contains("Retry"),
            "a connected root failure keeps its retry action: {connected:?}"
        );

        // A session's folder that was gone is said to be, and only while the
        // connection is not what failed.
        projection.root_gone = true;
        let gone = output_text(&remote_render_with_retry(&projection, &root, true));
        assert!(gone.contains("This folder no longer exists"), "{gone:?}");
        assert!(!gone.contains("SSH attempt failed"), "{gone:?}");
        let lost = output_text(&remote_render_with_retry(&projection, &root, false));
        assert!(!lost.contains("no longer exists"), "{lost:?}");
    }

    #[test]
    fn remote_explorer_uses_local_explorer_chrome_without_ssh_status() {
        use crate::remote_workspace::{ExplorerMode, Freshness};
        use made_remote::protocol::RemotePath;

        let root = RemotePath::new(b"/home/vscode".to_vec()).unwrap();
        let mut projection = remote_projection();
        let (output, _) = remote_render(&projection, &root);
        let text = output_text(&output);
        for expected in ["EXPLORER", "vscode", "README.md", "src", "main.rs"] {
            assert!(text.contains(expected), "missing {expected:?} in {text:?}");
        }
        for forbidden in [
            "SSH connected",
            "SSH disconnected",
            "integration unknown",
            "integration connected",
            "Files",
            "Source Control",
            "Preview",
            "Remote listing",
        ] {
            assert!(
                !text.contains(forbidden),
                "remote explorer must not paint {forbidden:?}: {text:?}"
            );
        }

        projection.mode = ExplorerMode::Git;
        projection.git_view = Some(crate::remote_workspace::RemoteGitView {
            branch: Some("main".to_owned()),
            detached: false,
            commit: None,
            subject: None,
            linked_worktree: false,
            worktree_name: Some("PlantSuite".to_owned()),
            toplevel: None,
            common_dir: None,
            sync: None,
            groups: vec![crate::remote_workspace::RemoteGitGroup {
                title: crate::worktree::GROUP_CHANGES,
                rows: vec![crate::remote_workspace::RemoteGitRow {
                    path: RemotePath::new(b"/home/vscode/README.md".to_vec()).unwrap(),
                    original: None,
                    letter: 'M',
                    kind: made_remote::git::ChangeKind::Modified,
                    directory: false,
                }],
            }],
            freshness: Freshness::Current,
            folder_marks: std::collections::HashMap::new(),
            has_status: true,
        });
        let (output, _) = remote_render(&projection, &root);
        let text = output_text(&output);
        for expected in ["REPOS", "main", "Changes (1)", "README.md"] {
            assert!(text.contains(expected), "missing {expected:?} in {text:?}");
        }
        for forbidden in [
            "EXPLORER",
            "SSH connected",
            "SSH disconnected",
            "integration unknown",
            "Files",
            "Source Control",
            "Preview",
            "Remote Git metadata",
        ] {
            assert!(
                !text.contains(forbidden),
                "remote source control must not paint {forbidden:?}: {text:?}"
            );
        }

        let git = projection.git_view.as_mut().unwrap();
        let changes = git.groups[0].clone();
        for title in [
            crate::worktree::GROUP_UNTRACKED,
            crate::worktree::GROUP_STAGED,
        ] {
            let mut group = changes.clone();
            group.title = title;
            git.groups.push(group);
        }
        git.sync = Some(crate::worktree::SyncInfo {
            branch: Some("main".to_owned()),
            upstream: Some("origin/main".to_owned()),
            upstream_present: true,
            ahead: 2,
            ..Default::default()
        });
        let tooltip = remote_source_control_tooltip(projection.git_view.as_ref());
        let sections = [("Staged Changes", 1), ("Changes", 1), ("Untracked", 1)];
        assert_eq!(tooltip.sections, sections);
        assert_eq!(tooltip.sync, ["2 to push"]);
    }

    #[test]
    fn remote_preview_uses_the_full_left_surface() {
        use made_remote::protocol::{PreviewKind as RemotePreviewKind, RemotePath};

        let path = RemotePath::new(b"/home/vscode/README.md".to_vec()).unwrap();
        let content = "# PlantSuite\n\nRemote preview.\n";
        let document = PreviewDocument::from_remote(
            &path,
            RemotePreviewKind::Text,
            content.as_bytes(),
            &Highlighter::new(),
        );
        assert_eq!(document.size, Some(content.len() as u64));
        assert_eq!(document.line_count(), 3);

        let ctx = egui::Context::default();
        theme::install(&ctx);
        let layout = theme::Layout::for_window(1280.0, 800.0);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let refresh_id = egui::Id::unique("remote-preview-refresh");
        let close_id = egui::Id::unique("remote-preview-close");
        let mut output = ctx.run_ui(raw, |ui| {
            let _ = preview_card_ui(
                ui,
                PreviewCardState {
                    path_name: Some("README.md"),
                    path_full: Some("/home/vscode/README.md"),
                    document: Some(&document),
                    loading: false,
                    error: None,
                    focus_pending: false,
                },
                PreviewCardIds {
                    focus: egui::Id::unique("remote-preview-focus"),
                    close: close_id,
                    refresh: refresh_id,
                },
                &layout,
            );
        });
        output.textures_delta.clear();
        let text = output_text(&output);
        for expected in ["PREVIEW", "README.md", "read-only", "1", "PlantSuite"] {
            assert!(text.contains(expected), "missing {expected:?} in {text:?}");
        }
        assert!(ctx.read_response(refresh_id).is_some());
        assert!(ctx.read_response(close_id).is_some());
        for retired in ["Terminal", "updated", "ago"] {
            assert!(
                !text.contains(retired),
                "preview header must not paint {retired:?}: {text:?}"
            );
        }
        assert!(
            !text.contains("SSH"),
            "preview must not paint SSH chrome: {text:?}"
        );
    }
    /// Refreshing an already-loaded document spins the header Refresh icon and
    /// never shifts body content in Rendered or Source mode.
    #[test]
    fn a_document_read_again_for_long_has_a_mark_and_nothing_moves() {
        let text = "# Title\n\nSome words.\n";
        let path = PathBuf::from("a.md");
        let size = text.len() as u64;
        let document = PreviewDocument::from_text(path, text, size, &Highlighter::new());
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let layout = theme::Layout::for_window(1280.0, 800.0);
        let focus = egui::Id::unique("reading-mark-test");
        let mut view = RenderedView::new(MarkupKind::Markdown);
        view.set_debounce(std::time::Duration::ZERO);
        view.set_source(text, RootGeneration::INITIAL);
        let mut mode = DocMode::Rendered;
        let mut frame = |time: f64, loading: bool, mode: &mut DocMode| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                time: Some(time),
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                let card = FileViewCard {
                    base: PreviewCardState {
                        path_name: Some("a.md"),
                        path_full: Some("/work/a.md"),
                        document: Some(&document),
                        loading,
                        error: None,
                        focus_pending: false,
                    },
                    ids: FileViewIds {
                        base: PreviewCardIds {
                            focus,
                            close: focus.with("close"),
                            refresh: focus.with("refresh"),
                        },
                        save: focus.with("save"),
                        unsaved: focus.with("unsaved"),
                        editor: focus.with("editor"),
                    },
                    editor: None,
                    file_size: None,
                    read_only_label: true,
                    interactive: true,
                    read_only_line: None,
                    paste: &|| None,
                    notice: None,
                    media: None,
                    markup: Some(MarkupParts {
                        view: &mut view,
                        mode,
                        link: &mut None,
                        raw: None,
                    }),
                };
                let _ = file_view_card_ui(ui, card, &layout);
            });
            output.textures_delta.clear();
            let mut texts = Vec::new();
            for clipped in &output.shapes {
                if let egui::Shape::Text(text) = &clipped.shape {
                    texts.push((text.galley.job.text.clone(), text.pos));
                }
            }
            let wake = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            (texts, wake)
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !frame(0.0, false, &mut mode)
            .0
            .iter()
            .any(|(text, _)| text == "Title")
        {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        frame(0.1, false, &mut mode);
        let (before_rendered, _) = frame(0.2, false, &mut mode);
        let (loading_rendered, wake) = frame(1.0, true, &mut mode);
        assert_eq!(loading_rendered, before_rendered, "Rendered must not move");
        assert!(wake <= std::time::Duration::from_secs(1), "{wake:?}");

        mode = DocMode::Source;
        frame(2.0, false, &mut mode);
        let (before_source, _) = frame(2.1, false, &mut mode);
        let (loading_source, wake_source) = frame(2.5, true, &mut mode);
        assert_eq!(loading_source, before_source, "Source must not move");
        assert!(
            !loading_source
                .iter()
                .any(|(t, _)| t.contains("Loading preview")),
            "must not insert Loading preview row when content is shown"
        );
        assert!(
            wake_source <= std::time::Duration::from_secs(1),
            "{wake_source:?}"
        );
    }

    #[test]
    fn remote_git_failure_uses_the_local_unavailable_state_and_keeps_last_rows() {
        use crate::remote_workspace::{
            ExplorerMode, Freshness, RemoteGitGroup, RemoteGitRow, RemoteGitView,
        };
        use made_remote::protocol::RemotePath;

        let root = RemotePath::new(b"/home/vscode".to_vec()).unwrap();
        let mut projection = remote_projection();
        projection.mode = ExplorerMode::Git;
        projection.git_root_known = true;
        projection.git_view = Some(RemoteGitView {
            branch: Some("main".to_owned()),
            detached: false,
            commit: None,
            subject: None,
            linked_worktree: false,
            worktree_name: Some("PlantSuite".to_owned()),
            toplevel: None,
            common_dir: None,
            sync: None,
            groups: Vec::new(),
            freshness: Freshness::Unavailable(made_remote::protocol::ErrorCode::Unavailable),
            folder_marks: std::collections::HashMap::new(),
            has_status: false,
        });
        let (output, _) = remote_render(&projection, &root);
        let text = output_text(&output);
        assert!(text.contains("REPOS"), "{text}");
        assert!(text.contains("main"), "{text}");
        assert!(text.contains("Git status unavailable"), "{text}");
        assert!(!text.contains("No changes"), "{text}");

        projection.git_view = Some(RemoteGitView {
            branch: Some("main".to_owned()),
            detached: false,
            commit: None,
            subject: None,
            linked_worktree: false,
            worktree_name: Some("PlantSuite".to_owned()),
            toplevel: None,
            common_dir: None,
            sync: None,
            groups: vec![RemoteGitGroup {
                title: crate::worktree::GROUP_CHANGES,
                rows: vec![RemoteGitRow {
                    path: RemotePath::new(b"/home/vscode/README.md".to_vec()).unwrap(),
                    original: None,
                    letter: 'M',
                    kind: made_remote::git::ChangeKind::Modified,
                    directory: false,
                }],
            }],
            freshness: Freshness::Unavailable(made_remote::protocol::ErrorCode::Unavailable),
            folder_marks: std::collections::HashMap::new(),
            has_status: true,
        });
        let (output, _) = remote_render(&projection, &root);
        let text = output_text(&output);
        assert!(text.contains("Changes (1)"), "{text}");
        assert!(text.contains("README.md"), "{text}");
        assert!(text.contains("Git status unavailable"), "{text}");
        assert!(!text.contains("No changes"), "{text}");

        // A previously clean status must not silently become "No changes"
        // after a failed refresh.
        projection.git_view = Some(RemoteGitView {
            branch: Some("main".to_owned()),
            detached: false,
            commit: None,
            subject: None,
            linked_worktree: false,
            worktree_name: Some("PlantSuite".to_owned()),
            toplevel: None,
            common_dir: None,
            sync: None,
            groups: Vec::new(),
            freshness: Freshness::Unavailable(made_remote::protocol::ErrorCode::Unavailable),
            folder_marks: std::collections::HashMap::new(),
            has_status: true,
        });
        let (output, _) = remote_render(&projection, &root);
        let text = output_text(&output);
        assert!(text.contains("Git status unavailable"), "{text}");
        assert!(!text.contains("No changes"), "{text}");
    }

    #[test]
    fn remote_root_listing_failure_keeps_the_last_tree_and_shows_the_shared_strip() {
        use crate::remote_workspace::Freshness;
        use made_remote::protocol::RemotePath;

        let root = RemotePath::new(b"/home/vscode".to_vec()).unwrap();
        let mut projection = remote_projection();
        projection.directories.get_mut(&root).unwrap().freshness =
            Freshness::Unavailable(made_remote::protocol::ErrorCode::Unavailable);
        let (output, _) = remote_render(&projection, &root);
        let text = output_text(&output);
        assert!(
            text.contains("Active root unavailable — showing the last folder."),
            "{text}"
        );
        assert!(text.contains("README.md"), "{text}");
        assert!(text.contains("src"), "{text}");
        assert!(!text.contains("Explorer unavailable"), "{text}");
    }

    #[test]
    fn remote_expanded_directory_failure_adds_the_local_error_row() {
        use crate::remote_workspace::Freshness;
        use made_remote::protocol::RemotePath;

        let root = RemotePath::new(b"/home/vscode".to_vec()).unwrap();
        let src = RemotePath::new(b"/home/vscode/src".to_vec()).unwrap();
        let mut projection = remote_projection();
        projection.directories.get_mut(&src).unwrap().freshness =
            Freshness::Unavailable(made_remote::protocol::ErrorCode::Unavailable);
        let (output, _) = remote_render(&projection, &root);
        let text = output_text(&output);
        assert!(
            text.matches("src").count() >= 2,
            "expected the directory row and its error row: {text}"
        );
    }

    #[test]
    fn remote_depth_cap_emits_the_local_tree_limit_row() {
        use crate::remote_workspace::{
            DirectoryProjection, ExplorerMode, Freshness, RootSource, WorkspaceProjection,
        };
        use made_remote::protocol::{DirectoryEntry, EntryKind as RemoteEntryKind, RemotePath};

        let root = RemotePath::new(b"/home/vscode".to_vec()).unwrap();
        let mut directories = std::collections::HashMap::new();
        let mut expanded = std::collections::HashSet::new();
        let mut current = root.clone();
        for index in 0..66 {
            let child = RemotePath::new(format!("/home/vscode/d{index}").into_bytes()).unwrap();
            directories.insert(
                current.clone(),
                DirectoryProjection {
                    path: current.clone(),
                    entries: vec![DirectoryEntry {
                        path: child.clone(),
                        kind: RemoteEntryKind::Directory,
                    }],
                    truncated: false,
                    freshness: Freshness::Current,
                },
            );
            expanded.insert(current);
            current = child;
        }
        directories.insert(
            current.clone(),
            DirectoryProjection {
                path: current.clone(),
                entries: Vec::new(),
                truncated: false,
                freshness: Freshness::Current,
            },
        );
        expanded.insert(current);
        let projection = WorkspaceProjection {
            source: RootSource::Launch,
            requested_root: None,
            root_state: Freshness::Current,
            root_gone: false,
            directories,
            expanded,
            selected: None,
            git_selected: None,
            git_root_known: false,
            preview: None,
            preview_revision: 0,
            revision: 0,
            git: Vec::new(),
            git_view: None,
            sessions: None,
            session_state: Freshness::Stale,
            integration_error: None,
            focus: None,
            grok: None,
            claude: None,
            antigravity: None,
            codex: None,
            mode: ExplorerMode::Files,
            cleanup_unconfirmed: false,
            delete: None,
            branch_write: None,
            sync_write: None,
        };
        let mut rows = Vec::new();
        collect_remote_rows(
            &root,
            &projection,
            None,
            &std::collections::HashMap::new(),
            &mut rows,
            0,
        );
        assert!(
            rows.iter().any(|row| row.name == "(tree truncated)"),
            "expected the local tree limit row"
        );
    }

    #[test]
    fn remote_source_control_icon_appears_when_toplevel_is_known() {
        use made_remote::protocol::RemotePath;

        let root = RemotePath::new(b"/home/vscode".to_vec()).unwrap();
        let mut projection = remote_projection();
        projection.git_root_known = true;
        projection.git_view = None;
        let (ctx, output, _) = remote_render_ctx(&projection, &root);
        assert!(
            ctx.read_response(egui::Id::unique("remote-explorer-test").with("source-control"))
                .is_some(),
            "source-control icon must not wait for all eight Git reads"
        );
        assert!(output_text(&output).contains("EXPLORER"));
    }

    #[test]
    fn remote_header_uses_the_requested_root_while_loading() {
        use crate::remote_workspace::Freshness;
        use made_remote::protocol::RemotePath;

        let root = RemotePath::new(b"/home/vscode".to_vec()).unwrap();
        let requested = RemotePath::new(b"/workspaces/PlantSuite".to_vec()).unwrap();
        let mut projection = remote_projection();
        projection.root_state = Freshness::Loading;
        projection.requested_root = Some(requested);
        let (output, _) = remote_render(&projection, &root);
        let text = output_text(&output);
        assert!(text.contains("PlantSuite"), "{text}");
        assert!(!text.contains("vscode"), "{text}");
    }

    /// A pane with `name` open and loaded, ready for typing.
    #[test]
    fn revealing_a_folder_leaves_the_git_view_and_asks_for_the_explorer() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join("docs/images")).unwrap();
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        pane.git_header.show_icon = true;
        pane.source_control_open = true;
        assert!(pane.source_control_open());
        let root = pane.root.clone().unwrap();
        pane.reveal_folder(&root.join("docs/images"));
        assert!(!pane.source_control_open(), "the file tree shows");
        assert!(pane.take_reveal_request());
        assert!(!pane.take_reveal_request(), "once");
    }

    #[test]
    fn a_link_to_an_existing_file_outside_the_root_is_asked_about() {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let root = base.join("root");
        fs::create_dir_all(&root).unwrap();
        fs::write(base.join("shared.md"), "# Shared\n").unwrap();
        let (mut pane, _, _) = pane_with_open_file(&root, "guide.md", "# Guide\n");
        for (raw, found) in [
            ("../shared.md#top", true),
            ("../gone.md", false),
            ("..", false),
        ] {
            let made_explorer::markup::links::TargetKind::File(file) =
                made_explorer::markup::links::classify(raw).kind
            else {
                panic!("{raw} is no path")
            };
            pane.follow_link(LinkActivation::File(file));
            let deadline = Instant::now() + Duration::from_secs(5);
            while pane.link_pending() {
                assert!(Instant::now() < deadline);
                pane.poll_link_lookup();
                std::thread::sleep(Duration::from_millis(2));
            }
            let asked = found.then(|| (base.join("shared.md"), Some("top".to_owned())));
            assert_eq!(pane.take_outside_link(), asked, "{raw}");
            assert_eq!(pane.take_link_notice().is_some(), !found, "{raw}");
            assert_eq!(pane.preview_path(), Some(root.join("guide.md").as_path()));
        }
    }

    /// A link of a document kept open after a root change leads inside its own
    /// root: what the explorer does not show is neither opened nor revealed.
    #[test]
    fn a_retained_document_follows_links_only_into_the_current_root() {
        let temp = tempfile::tempdir().unwrap();
        let old = temp.path().join("old");
        fs::create_dir_all(old.join("next/sub")).unwrap();
        fs::write(old.join("a.md"), "a\n").unwrap();
        fs::write(old.join("next/b.md"), "b\n").unwrap();
        let (mut pane, _, _) = pane_with_open_file(&old, "guide.md", "# Guide\n");
        type_into_editor(&mut pane, "edit");
        let retained = pane.detach_retained().expect("unsaved edits");
        let mut pane = ExplorerPane::new(old.join("next"), RootGeneration::new(1));
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        pane.adopt_retained(retained);
        let open = pane.preview_path().unwrap().to_path_buf();
        let mut follow = |raw: &str| {
            let made_explorer::markup::links::TargetKind::File(file) =
                made_explorer::markup::links::classify(raw).kind
            else {
                panic!("{raw} is no path")
            };
            pane.follow_link(LinkActivation::File(file));
            let deadline = Instant::now() + Duration::from_secs(5);
            while pane.link_pending() {
                assert!(Instant::now() < deadline);
                pane.poll_link_lookup();
                std::thread::sleep(Duration::from_millis(2));
            }
            let revealed = pane.take_reveal_request();
            (
                pane.take_link_notice(),
                revealed,
                pane.prompt_intent().cloned(),
            )
        };
        let outside = Some(LINK_OUTSIDE_FOLDER.to_owned());
        assert_eq!(follow("a.md"), (outside.clone(), false, None));
        assert_eq!(follow("."), (outside, false, None));
        assert_eq!(follow("next/sub"), (None, true, None));
        let (notice, _, prompt) = follow("next/b.md");
        assert_eq!(notice, None);
        assert!(matches!(prompt, Some(Intent::OpenFile(_))));
        assert_eq!(
            pane.preview_path(),
            Some(open.as_path()),
            "kept until answered"
        );
        assert!(pane.has_unsaved_edits());
    }

    #[test]
    fn an_image_that_is_no_file_opens_after_unsaved_edits_were_answered_for() {
        let temp = tempfile::tempdir().unwrap();
        let (mut pane, mut log, _) = pane_with_open_file(temp.path(), "a.txt", "alpha\n");
        type_into_editor(&mut pane, "mine");
        let mut bitmap = b"BM".to_vec();
        bitmap.extend(58_u32.to_le_bytes());
        bitmap.extend([0; 4]);
        bitmap.extend(54_u32.to_le_bytes());
        bitmap.extend(40_u32.to_le_bytes());
        bitmap.extend([1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 24, 0]);
        bitmap.resize(58, 0);
        let image = |bytes: &[u8]| made_chat::Image {
            source: made_chat::ImageSource::Data {
                media_type: "image/bmp".into(),
                bytes: bytes.into(),
            },
            name: Some("screen.bmp".into()),
        };
        pane.open_image(image(&bitmap));
        assert!(pane.media().is_none() && pane.has_unsaved_edits());
        assert!(matches!(pane.prompt_intent(), Some(Intent::OpenImage(_))));
        pane.answer_prompt(Choice::DontSave);
        let end = Instant::now() + Duration::from_secs(10);
        while pane.preview_loading() {
            assert!(Instant::now() < end);
            pane.tick(&mut log);
            std::thread::sleep(Duration::from_millis(5));
        }
        let kind = pane.media().and_then(MediaView::kind);
        assert_eq!(kind, Some(MediaKind::Image(media::ImageFormat::Bmp)));
        assert_eq!(pane.file_tab_summary().unwrap().label, "screen.bmp");
        assert!(pane.take_preview_opened());
        // One that cannot be read says so, and a file takes its place.
        pane.open_image(image(b"text"));
        assert!(pane.media().is_none() && pane.preview.error.is_some());
        pane.open_image(image(&bitmap));
        pane.open_preview(temp.path().join("a.txt"));
        assert!(pane.media().is_none());
    }

    fn pane_with_open_file(
        temp: &Path,
        name: &str,
        content: &str,
    ) -> (ExplorerPane, DiagnosticLog, PathBuf) {
        let file = temp.join(name);
        fs::write(&file, content).unwrap();
        let mut pane = ExplorerPane::new(temp, RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        pane.open_preview(file.clone());
        wait_for_preview(&mut pane, &mut log);
        (pane, log, file)
    }

    fn type_into_editor(pane: &mut ExplorerPane, text: &str) {
        let editing = pane
            .file
            .as_mut()
            .and_then(|file| file.editing.as_mut())
            .expect("an editable file");
        editing.editor.document_mut().text_mut().push_str(text);
        editing.editor.refresh_modified();
    }

    fn tick_until(
        pane: &mut ExplorerPane,
        log: &mut DiagnosticLog,
        mut done: impl FnMut(&ExplorerPane) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !done(pane) {
            pane.tick(log);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(done(pane), "timed out");
    }

    #[test]
    fn a_clean_load_that_lands_after_typing_began_still_checks_the_disk() {
        let temp = tempfile::tempdir().unwrap();
        // Big enough for the reload to take longer than the typing.
        let content = "alpha\n".repeat(200_000);
        let (mut pane, mut log, file) = pane_with_open_file(temp.path(), "a.txt", &content);

        // The disk changes; the pane asks for a clean reload and, before it
        // answers, the user types.
        fs::write(&file, "theirs\n".repeat(200_000)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pane.preview_loading() && Instant::now() < deadline {
            pane.tick(&mut log);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(pane.preview_loading(), "the change asked for a reload");
        type_into_editor(&mut pane, "mine");

        tick_until(&mut pane, &mut log, |pane| {
            pane.notice() == Some(&Notice::DiskChanged)
        });
        assert!(pane.has_unsaved_edits(), "the edits stay");
    }

    #[test]
    fn a_disk_check_the_worker_had_no_room_for_is_asked_again() {
        let temp = tempfile::tempdir().unwrap();
        let (mut pane, mut log, file) = pane_with_open_file(temp.path(), "a.txt", "alpha\n");
        type_into_editor(&mut pane, "mine");

        // A worker that takes nothing: its queue is full from the start.
        let (jobs, _held) = mpsc::sync_channel::<FileJob>(0);
        let (_unused, results) = mpsc::channel::<FileEvent>();
        let session = pane.file.as_mut().unwrap();
        let real = std::mem::replace(&mut session.worker, FileWorker { jobs, results });
        // The change is noticed while the check has nowhere to go.
        fs::write(&file, "theirs\n").unwrap();
        let noticed = Instant::now() + Duration::from_millis(600);
        while Instant::now() < noticed {
            pane.tick(&mut log);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(pane.notice().is_none());

        // The real worker is back: the check that did not fit goes out.
        pane.file.as_mut().unwrap().worker = real;
        tick_until(&mut pane, &mut log, |pane| {
            pane.notice() == Some(&Notice::DiskChanged)
        });
    }

    #[test]
    fn activating_a_git_view_row_asks_before_replacing_a_document_with_unsaved_edits() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.txt"), "alpha\n").unwrap();
        fs::write(root.join("changed.txt"), "beta\n").unwrap();
        let mut pane = ExplorerPane::new(&root, RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        let canonical = pane.root().expect("root").to_path_buf();
        let a = canonical.join("a.txt");
        let changed = canonical.join("changed.txt");
        pane.open_preview(a.clone());
        wait_for_preview(&mut pane, &mut log);
        type_into_editor(&mut pane, "mine");
        pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                ..GitHeader::default()
            },
            status: Some(GitStatusSnapshot {
                groups: vec![crate::worktree::GitStatusGroup {
                    title: crate::worktree::GROUP_CHANGES,
                    rows: vec![GitStatusRow {
                        letter: 'M',
                        kind: ChangeKind::Modified,
                        path: changed.clone(),
                        relative: PathBuf::from("changed.txt"),
                        is_directory: false,
                        original_relative: None,
                    }],
                }],
                ..Default::default()
            }),
            ..ExplorerGitChrome::default()
        });
        pane.source_control_open = true;

        let ctx = egui::Context::default();
        theme::install(&ctx);
        pane.set_ui_scope(egui::Id::unique("git-row-prompt"));
        let mut render = |pane: &mut ExplorerPane, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 620.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
            });
            output.textures_delta.clear();
            output
        };
        let row = text_positions(&render(&mut pane, Vec::new()))
            .into_iter()
            .find(|(label, _)| label.contains("changed.txt"))
            .expect("the changed file is a row of the git view")
            .1
            + egui::vec2(6.0, 6.0);
        let _ = render(&mut pane, vec![egui::Event::PointerMoved(row)]);
        for pressed in [true, false] {
            let _ = render(
                &mut pane,
                vec![egui::Event::PointerButton {
                    pos: row,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }

        assert!(
            matches!(
                pane.prompt_intent(),
                Some(Intent::OpenDiff(target)) if target.path == changed
            ),
            "the git view asks before replacing the document"
        );
        assert_eq!(pane.preview_path(), Some(a.as_path()));
        assert_eq!(pane.editor_text(), Some("alpha\nmine"));
        pane.answer_prompt(Choice::Cancel);
        assert_eq!(pane.preview_path(), Some(a.as_path()));
        assert_eq!(
            pane.editor_text(),
            Some("alpha\nmine"),
            "Cancel keeps the edits"
        );
    }

    #[test]
    fn a_save_hands_the_worker_the_document_and_encodes_nothing_on_the_ui_thread() {
        let temp = tempfile::tempdir().unwrap();
        let (mut pane, _log, _file) = pane_with_open_file(temp.path(), "a.txt", "alpha\r\n");
        type_into_editor(&mut pane, "mine");

        // The worker's queue, read by the test instead of the worker.
        let (jobs, queued) = mpsc::sync_channel::<FileJob>(1);
        let (_unused, results) = mpsc::channel::<FileEvent>();
        let session = pane.file.as_mut().unwrap();
        let _real = std::mem::replace(&mut session.worker, FileWorker { jobs, results });
        pane.start_save(false);

        // The job is the document as it was typed, not its encoded bytes: the
        // line alignment that encodes it runs on the worker.
        let Ok(FileJob::Save { document, .. }) = queued.try_recv() else {
            panic!("a save job is queued");
        };
        assert_eq!(document.text(), "alpha\nmine");
        assert!(document.is_modified());
        assert!(pane.save_in_flight());
    }

    #[test]
    fn external_git_watch_targets_finds_git_dirs_for_repo_subdirectory_only() {
        let temp = tempfile::tempdir().unwrap();
        let repo = std::fs::canonicalize(temp.path()).unwrap();
        let git_dir = repo.join(".git");
        let refs_dir = git_dir.join("refs");
        let subdir = repo.join("crates").join("app");
        std::fs::create_dir_all(&refs_dir).unwrap();
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir_all(&subdir).unwrap();

        assert!(
            external_git_watch_targets(&repo).is_empty(),
            "repo root already watches its own .git directory recursively"
        );

        let targets = external_git_watch_targets(&subdir);
        assert!(
            targets.contains(&(git_dir.clone(), false)),
            "subdirectory must watch ancestor .git dir: {targets:?}"
        );
        assert!(
            targets.contains(&(refs_dir.clone(), true)),
            "subdirectory must watch ancestor .git/refs recursively: {targets:?}"
        );

        // Linked worktree: `.git` is a file pointing to `<common>/worktrees/wt`
        // outside the worktree root.
        let wt_git_dir = git_dir.join("worktrees").join("wt");
        let wt_root = temp.path().join("linked-wt");
        std::fs::create_dir_all(&wt_git_dir).unwrap();
        std::fs::write(wt_git_dir.join("commondir"), "../..\n").unwrap();
        std::fs::write(wt_git_dir.join("HEAD"), "ref: refs/heads/wt\n").unwrap();
        std::fs::create_dir_all(&wt_root).unwrap();
        std::fs::write(
            wt_root.join(".git"),
            format!("gitdir: {}\n", wt_git_dir.display()),
        )
        .unwrap();

        let wt_targets = external_git_watch_targets(&wt_root);
        assert!(
            wt_targets.contains(&(wt_git_dir, false)),
            "linked worktree must watch its gitdir: {wt_targets:?}"
        );
        assert!(
            wt_targets.contains(&(git_dir, false)),
            "linked worktree must watch common gitdir: {wt_targets:?}"
        );
        assert!(
            wt_targets.contains(&(refs_dir, true)),
            "linked worktree must watch common refs recursively: {wt_targets:?}"
        );
    }

    #[test]
    fn hidden_open_file_reselect_restores_without_reloading_and_dirty_close_prompts() {
        let temp = tempfile::tempdir().unwrap();
        let (mut pane, _log, file) = pane_with_open_file(temp.path(), "note.txt", "hello\n");
        let summary = pane.file_tab_summary().expect("open file summary");
        assert_eq!(summary.label, "note.txt");
        assert_eq!(summary.mode, "EDITOR");
        assert!(!summary.is_diff);
        assert!(!summary.dirty);

        // Hide the file behind the terminal, edit it, and modify the file on disk.
        type_into_editor(&mut pane, "unsaved");
        assert!(pane.file_tab_summary().unwrap().dirty);
        pane.set_preview_hidden(true);
        std::fs::write(&file, "changed-on-disk\n").unwrap();

        // Re-selecting the same open file restores it without reloading or prompting.
        let serial_before = pane.file_view_serial();
        pane.open_preview(file.clone());
        assert!(pane.take_preview_opened());
        assert_eq!(pane.file_view_serial(), serial_before);
        assert!(pane.prompt_view().is_none());
        assert_eq!(pane.editor_text(), Some("hello\nunsaved"));

        // Requesting close on a dirty file opens the unsaved-edits prompt
        // instead of closing immediately.
        pane.request_close_preview();
        assert!(!pane.take_close_ready());
        assert!(pane.prompt_view().is_some());

        // Choosing Don't Save makes close ready.
        pane.answer_prompt(Choice::DontSave);
        assert!(pane.take_close_ready());
    }

    #[test]
    fn replacing_hidden_dirty_file_prompts_and_deleting_marks_close_ready() {
        let temp = tempfile::tempdir().unwrap();
        let other = temp.path().join("other.txt");
        fs::write(&other, "other\n").unwrap();
        let (mut pane, _log, file) = pane_with_open_file(temp.path(), "first.txt", "alpha\n");
        type_into_editor(&mut pane, "dirty");
        pane.set_preview_hidden(true);

        // Opening another file while the hidden file is dirty prompts instead
        // of silently dropping edits.
        pane.open_preview(other.clone());
        assert!(pane.prompt_view().is_some());
        assert_eq!(pane.preview_path(), Some(file.as_path()));
        pane.answer_prompt(Choice::DontSave);
        assert_eq!(pane.preview_path(), Some(other.as_path()));

        // Deleting a hidden open file marks `close_ready` so the owner can
        // clear the stale companion icon.
        let (mut pane, _log, file) = pane_with_open_file(temp.path(), "gone.txt", "bye\n");
        let deleted = pane.file.as_ref().unwrap().unsaved.path().to_path_buf();
        let _ = file;
        pane.set_preview_hidden(true);
        pane.close_document_inside(&deleted);
        assert!(pane.take_close_ready());
    }

    #[test]
    fn worktree_section_omitted_for_single_or_non_git_and_never_shown_in_repos() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("README.md"), "hello\n").unwrap();
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);
        let root = pane.root().unwrap().to_path_buf();

        let ctx = egui::Context::default();
        theme::install(&ctx);
        pane.set_ui_scope(egui::Id::unique("wt-explorer-omission"));
        let mut render = |pane: &mut ExplorerPane, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(320.0, 560.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
            });
            output.textures_delta.clear();
            output
        };

        // Non-git (empty worktree list): no WORKTREES section.
        let out = render(&mut pane, Vec::new());
        assert!(!output_text(&out).contains("WORKTREES"));

        // Single worktree: still no WORKTREES section.
        pane.worktree_section_mut()
            .set_items(vec![crate::worktree::WorktreeSectionItem {
                path: root.clone(),
                folder: "made".to_owned(),
                head: Some("main".to_owned()),
                detached: false,
                is_main: true,
                missing: false,
                counts: crate::open_workspace::CountsState::Ready(
                    made_remote::git::ChangeCounts::default(),
                ),
            }]);
        let out = render(&mut pane, Vec::new());
        assert!(!output_text(&out).contains("WORKTREES"));

        // Two worktrees in EXPLORER: WORKTREES (2) appears and clicking the linked row emits a pick.
        let sibling = temp.path().join("subagent-auth");
        pane.worktree_section_mut().set_items(vec![
            crate::worktree::WorktreeSectionItem {
                path: root.clone(),
                folder: "made".to_owned(),
                head: Some("main".to_owned()),
                detached: false,
                is_main: true,
                missing: false,
                counts: crate::open_workspace::CountsState::Ready(
                    made_remote::git::ChangeCounts::default(),
                ),
            },
            crate::worktree::WorktreeSectionItem {
                path: sibling.clone(),
                folder: "subagent-auth".to_owned(),
                head: Some("feat/auth".to_owned()),
                detached: false,
                is_main: false,
                missing: false,
                counts: crate::open_workspace::CountsState::Ready(made_remote::git::ChangeCounts {
                    conflicted: 0,
                    staged: 1,
                    modified: 2,
                    untracked: 0,
                }),
            },
        ]);
        pane.set_session_root(Some(root.clone()));
        let out = render(&mut pane, Vec::new());
        let text = output_text(&out);
        assert!(
            text.contains("WORKTREES (2)"),
            "EXPLORER shows WORKTREES: {text}"
        );
        assert!(text.contains("subagent-auth"), "{text}");

        // Click `subagent-auth` row -> emits WorktreePick(sibling).
        let row_pos = text_positions(&out)
            .into_iter()
            .find(|(label, _)| label.contains("subagent-auth"))
            .expect("subagent-auth row must be painted")
            .1
            + egui::vec2(6.0, 4.0);
        let _ = render(&mut pane, vec![egui::Event::PointerMoved(row_pos)]);
        for pressed in [true, false] {
            let _ = render(
                &mut pane,
                vec![egui::Event::PointerButton {
                    pos: row_pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert_eq!(
            pane.take_worktree_pick(),
            Some(WorktreePick(sibling)),
            "clicking non-active worktree row must emit WorktreePick"
        );

        // Switching to REPOS never renders WORKTREES.
        pane.git_header.show_icon = true;
        pane.git_header.branch = Some("main".to_owned());
        pane.source_control_open = true;
        let repos_out = render(&mut pane, Vec::new());
        let repos_text = output_text(&repos_out);
        assert!(repos_text.contains("REPOS"), "{repos_text}");
        assert!(
            !repos_text.contains("WORKTREES"),
            "REPOS must never show WORKTREES: {repos_text}"
        );
    }

    #[test]
    fn worktree_peek_strip_and_removal_notice_render_in_both_explorer_and_repos() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("main.rs"), "fn main() {}\n").unwrap();
        let mut pane = ExplorerPane::new(temp.path(), RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        wait_for_root(&mut pane, &mut log);

        pane.git_header.show_icon = true;
        pane.git_header.branch = Some("feat/auth".to_owned());
        pane.git_status = Some(GitStatusSnapshot {
            groups: Vec::new(),
            folders: Default::default(),
            sync: Some(made_remote::git::SyncInfo {
                branch: Some("feat/auth".to_owned()),
                upstream: Some("origin/feat/auth".to_owned()),
                upstream_present: true,
                ahead: 1,
                behind: 0,
                sync_remote: Some("origin".to_owned()),
                remote_count: 1,
                ..Default::default()
            }),
        });
        pane.set_sync_state(
            SyncTabState {
                known: true,
                supported: true,
                ..Default::default()
            },
            false,
        );

        let ctx = egui::Context::default();
        theme::install(&ctx);
        pane.set_ui_scope(egui::Id::unique("wt-peek-and-notice"));
        let ids = pane.worktree_section_ids();
        let mut render = |pane: &mut ExplorerPane, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(320.0, 560.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                pane.tree_ui(ui, &mut log, &theme::Layout::for_window(900.0, 620.0));
            });
            output.textures_delta.clear();
            output
        };

        // Without peek info, no peek strip is painted (0px height).
        let base_exp = render(&mut pane, Vec::new());
        assert!(ctx.read_response(ids.peek_return()).is_none());
        let base_file_y = text_positions(&base_exp)
            .into_iter()
            .find(|(t, _)| t.contains("main.rs"))
            .expect("tree row painted")
            .1
            .y;

        // With peek info in EXPLORER: 24px strip appears directly below header, pushing tree down 24px.
        pane.set_peek_info(Some(PeekInfo {
            viewed_folder: "subagent-auth".to_owned(),
            viewed_path: PathBuf::from("/work/subagent-auth"),
            agent: true,
            terminal_folder_offered: false,
            session_worktree_folder: "made".to_owned(),
            session_root_name: "made".to_owned(),
            session_root_path: PathBuf::from("/work/made"),
            session_is_subdirectory: false,
        }));
        let peek_exp = render(&mut pane, Vec::new());
        let peek_exp_text = output_text(&peek_exp);
        assert!(
            peek_exp_text.contains("Outside agent session (made)"),
            "EXPLORER peek strip copy: {peek_exp_text}"
        );
        let peek_file_y = text_positions(&peek_exp)
            .into_iter()
            .find(|(t, _)| t.contains("main.rs"))
            .expect("tree row painted")
            .1
            .y;
        assert!(
            (peek_file_y - base_file_y - worktree_section::PEEK_STRIP_HEIGHT).abs() < 1.5,
            "peek strip must occupy 24px above tree: base={base_file_y} peek={peek_file_y}"
        );

        // In REPOS: peek strip sits directly below header AND above sync strip.
        pane.source_control_open = true;
        let peek_repos = render(&mut pane, Vec::new());
        let _ = render(&mut pane, Vec::new());
        let peek_repos_text = output_text(&peek_repos);
        assert!(
            peek_repos_text.contains("Outside agent session (made)"),
            "REPOS peek strip copy: {peek_repos_text}"
        );
        let sync_ids = SyncIds::new(pane.ui_scope);
        let peek_rect = ctx
            .read_response(ids.peek_return())
            .expect("peek return button in REPOS")
            .rect;
        let sync_rect = ctx
            .read_response(sync_ids.strip())
            .expect("sync strip in REPOS")
            .rect;
        assert!(
            peek_rect.bottom() <= sync_rect.top() + 0.5,
            "peek strip ({peek_rect:?}) must be above sync strip ({sync_rect:?})"
        );

        // Clicking `Session` return button sets take_return_to_session().
        let _ = render(
            &mut pane,
            vec![egui::Event::PointerMoved(peek_rect.center())],
        );
        for pressed in [true, false] {
            let _ = render(
                &mut pane,
                vec![egui::Event::PointerButton {
                    pos: peek_rect.center(),
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert!(
            pane.take_return_to_session(),
            "activating Session button must emit return_to_session"
        );
        assert!(!pane.take_return_to_session(), "consumed once");

        // Dismissible WARNING_TINT removal notice appears in both REPOS and EXPLORER, and clears on dismiss.
        let notice = "Worktree subagent-auth was removed — returned to session.";
        pane.set_worktree_notice(Some(notice.to_owned()));
        let repos_notice = render(&mut pane, Vec::new());
        assert!(
            output_text(&repos_notice).contains("was removed"),
            "notice must show in REPOS"
        );
        pane.source_control_open = false;
        let exp_notice = render(&mut pane, Vec::new());
        let _ = render(&mut pane, Vec::new());
        assert!(
            output_text(&exp_notice).contains("was removed"),
            "notice must persist into EXPLORER"
        );
        let dismiss_rect = ctx
            .read_response(ids.notice_dismiss())
            .expect("dismiss button for removal notice")
            .rect;
        let _ = render(
            &mut pane,
            vec![egui::Event::PointerMoved(dismiss_rect.center())],
        );
        for pressed in [true, false] {
            let _ = render(
                &mut pane,
                vec![egui::Event::PointerButton {
                    pos: dismiss_rect.center(),
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert!(
            pane.worktree_notice().is_none(),
            "dismissing removal notice must clear it"
        );
    }
}
