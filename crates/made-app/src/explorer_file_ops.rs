//! Explorer file operations: presentation and flow (explorer-editing-and-git-actions,
//! C3).
//!
//! [`ExplorerFileOps`] is the state of everything the user sees and does to
//! create, rename, delete and move entries of the explorer tree: the context
//! menu, the inline name field, the delete confirmation, the drag in progress
//! and the failure notice. It performs no filesystem work on the UI thread:
//! each operation is a job for one worker thread that runs the guarded
//! operations of `made_explorer` ([`FileOps`], [`PermanentDelete`]) or the
//! operating-system trash of `made_platform`, and its result comes back tagged
//! with the root generation it started with, so a result for a previous root is
//! never applied. What a finished operation means for the tree and the open
//! document is returned as [`TreeEffect`]s; the explorer pane applies them.
//!
//! Delete is decided here:
//!
//! 1. The first confirmation always says what a *trash* delete does: the entry
//!    moves to the Trash (the Recycle Bin on Windows) and can be restored.
//! 2. Confirming runs the trash move. When the trash reports itself
//!    unavailable, nothing has been removed, and the dialog changes to the
//!    confirmation that matches a permanent deletion of that entry. No delete
//!    action is offered while the recoverability determination runs.
//! 3. A permanent deletion that git can restore needs only the ordinary
//!    `Delete` confirmation; every other one, including every undetermined
//!    case, states that it is permanent and cannot be undone. The determination
//!    is repeated after the confirmation and before anything is removed; when
//!    it is no longer recoverable, nothing is removed and the permanent
//!    confirmation is shown instead.
//!
//! The determination itself is a read-only git question answered elsewhere. It
//! reaches this module through [`RecoverabilityProbe`]; until one is installed
//! every entry is treated as not recoverable, which lands on the permanent
//! confirmation.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    UiBuilder,
};
use made_explorer::file_ops::{
    validate_name, FileOpDone, FileOpError, FileOpOutcome, FileOps, NameRules,
};
use made_explorer::paths::PathGuard;
use made_explorer::permanent_delete::{
    PermanentDelete, PermanentDeleteError, PermanentDeleteOutcome,
};
use made_explorer::preview_refresh::{pause_watches_under, WatchPause};
use made_explorer::root_switch::{GenerationGate, RootGeneration};
use made_explorer::tree::{EntryKind, TreeRow};
use made_remote::protocol::{
    DeleteWire, ErrorCode, FileFailure, FileOpReply, FileOpWire, RemotePath,
};

use crate::remote_workspace::{
    ActionFailure, ActionKind, DeleteStage as DeleteStageOfWorkspace, RemoteResult,
    RemoteWorkspace, REASON_CONNECTION_LOST,
};
use made_platform::trash::{move_to_trash, trash_usable_for, TrashError, TrashUsability};
use made_platform::{is_sharing_violation, PlatformFamily};

use crate::explorer_icons;
use crate::git_discard_view::{fresh_press, Arming, BUTTON_PADDING};
use crate::sanitize::sanitize_display;
use crate::theme;
use crate::wake::{AppWake, WakingSender};

/// Height of an explorer row, in points.
pub const ROW_HEIGHT: f32 = 24.0;

/// Most entries counted for the "N items" line of a folder's delete
/// confirmation; a folder with more shows no count.
pub const MAX_COUNTED_ITEMS: usize = 100_000;

/// How long the platform may take to say whether the Trash can take an entry
/// before the answer is taken to be unknown.
const TRASH_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// How far the pointer moves with the primary button down before a press is a
/// drag and not a click, in points.
const DRAG_THRESHOLD: f32 = 4.0;
/// Distance from the top or bottom edge of the tree, in points, inside which a
/// drag scrolls the tree.
const AUTOSCROLL_EDGE: f32 = 28.0;
/// Points per second the tree scrolls while a drag is held at an edge.
const AUTOSCROLL_SPEED: f32 = 540.0;

// ── Public vocabulary ───────────────────────────────────────────────────────

/// Whether git can restore everything a permanent deletion would remove.
///
/// Every case the determination cannot settle is [`Recoverability::NotRecoverable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recoverability {
    /// Tracked, unmodified, inside a working tree: git restores all of it.
    Recoverable,
    /// Anything else, including every undetermined case.
    NotRecoverable,
}

/// The read-only recoverability determination for a path. It runs on the
/// worker thread and may block on git.
pub type RecoverabilityProbe = Arc<dyn Fn(&Path) -> Recoverability + Send + Sync>;

/// Asks whether the trash can take a path, without side effects.
pub type TrashUsabilityFn = Arc<dyn Fn(&Path) -> TrashUsability + Send + Sync>;

/// Moves a path to the operating-system trash.
pub type TrashFn = Arc<dyn Fn(&Path) -> Result<(), TrashError> + Send + Sync>;

/// What the guarded operations act in: the owning tab's current root.
#[derive(Debug, Clone)]
pub struct OpsEnv {
    /// Guard of the current root.
    pub guard: PathGuard,
    /// Generation of the current root.
    pub generation: RootGeneration,
}

/// What a context menu, or a key, acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpsTarget {
    /// A file, folder or symlink row.
    Row {
        /// Path of the row.
        path: PathBuf,
        /// Kind of the row.
        kind: EntryKind,
    },
    /// Several selected rows, in tree order.
    Rows(Vec<(PathBuf, EntryKind)>),
    /// The empty tree area: the root.
    Empty,
}

impl OpsTarget {
    /// The rows it stands for; none for the empty area.
    fn into_rows(self) -> Vec<(PathBuf, EntryKind)> {
        match self {
            Self::Row { path, kind } => vec![(path, kind)],
            Self::Rows(rows) => rows,
            Self::Empty => Vec::new(),
        }
    }
}

/// One item of the context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuItem {
    /// Create a file in the target folder.
    NewFile,
    /// Create a folder in the target folder.
    NewFolder,
    /// Copy the path of the row.
    CopyPath,
    /// Make a folder row the current directory of the tab's shell.
    SetTerminalFolder,
    /// Rename the row.
    Rename,
    /// Delete the row, or every selected row.
    Delete,
}

impl MenuItem {
    /// The item's label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NewFile => "New File",
            Self::NewFolder => "New Folder",
            Self::CopyPath => "Copy Path",
            Self::SetTerminalFolder => "Set as terminal folder",
            Self::Rename => "Rename",
            Self::Delete => "Delete",
        }
    }

    /// Whether the item changes nothing, so it is offered even where file
    /// operations are not.
    const fn is_read_only(self) -> bool {
        matches!(self, Self::CopyPath | Self::SetTerminalFolder)
    }

    /// The keyboard shortcut hint shown beside the label.
    const fn hint(self) -> &'static str {
        match self {
            Self::NewFile | Self::NewFolder | Self::CopyPath | Self::SetTerminalFolder => "",
            Self::Rename => "F2",
            Self::Delete => {
                if matches!(PlatformFamily::current(), PlatformFamily::MacOs) {
                    "\u{2318}\u{232b}"
                } else {
                    "Del"
                }
            }
        }
    }
}

/// The items a menu offers for `target`: all of them for a row, only
/// Delete for several rows, New File and New Folder for the empty area. Rename
/// and Delete are never offered for the root.
#[must_use]
pub fn menu_items(target: &OpsTarget) -> &'static [MenuItem] {
    match target {
        OpsTarget::Row { .. } => &[
            MenuItem::NewFile,
            MenuItem::NewFolder,
            MenuItem::CopyPath,
            MenuItem::Rename,
            MenuItem::Delete,
        ],
        OpsTarget::Rows(_) => &[MenuItem::Delete],
        OpsTarget::Empty => &[MenuItem::NewFile, MenuItem::NewFolder],
    }
}

/// The items of a folder row's menu while the tab's terminal is a running
/// shell: [`menu_items`] after `Set as terminal folder`.
const FOLDER_ROW_WITH_TERMINAL: [MenuItem; 6] = [
    MenuItem::SetTerminalFolder,
    MenuItem::NewFile,
    MenuItem::NewFolder,
    MenuItem::CopyPath,
    MenuItem::Rename,
    MenuItem::Delete,
];

/// The folder New File and New Folder create in: a folder row's own folder, a
/// file or symlink row's folder, or the root from the empty area.
#[must_use]
pub fn target_folder(target: &OpsTarget, root: &Path) -> PathBuf {
    match target {
        OpsTarget::Row {
            path,
            kind: EntryKind::Directory,
        } => path.clone(),
        OpsTarget::Row { path, .. } => path
            .parent()
            .map_or_else(|| root.to_path_buf(), Path::to_path_buf),
        OpsTarget::Rows(_) | OpsTarget::Empty => root.to_path_buf(),
    }
}

/// How many characters of `name` rename preselects: the name without its last
/// extension. A name with no extension, or only a leading dot, is selected whole.
#[must_use]
pub fn rename_selection_len(name: &str) -> usize {
    let stem = Path::new(name)
        .file_stem()
        .map_or(name, |stem| stem.to_str().unwrap_or(name));
    // `file_stem` of "a." is "a"; keep the dot out of an empty extension.
    if stem.len() < name.len() && name.ends_with('.') {
        return name.chars().count();
    }
    stem.chars().count()
}

/// The words of a refusal or failure, without the path.
#[must_use]
pub fn reason_text(error: &FileOpError) -> String {
    match error {
        FileOpError::InvalidName(error) => capitalize(&error.to_string()),
        FileOpError::OutsideRoot { .. } => "it is outside the workspace folder".to_owned(),
        FileOpError::RootNotOperable => {
            "the workspace folder itself cannot be renamed, moved or deleted".to_owned()
        }
        FileOpError::SourceMissing { .. } => "it no longer exists".to_owned(),
        FileOpError::NotAFolder { .. } => "the destination is not a folder".to_owned(),
        FileOpError::NameTaken { name } => {
            format!("\"{}\" already exists here", sanitize_display(name, 80))
        }
        FileOpError::MoveIntoSelf => {
            "a folder cannot be moved into itself or one of its subfolders".to_owned()
        }
        FileOpError::CrossesFilesystem => {
            "the destination is on another filesystem; nothing was moved or copied".to_owned()
        }
        FileOpError::Trash { reason } => sanitize_display(reason, 200),
        FileOpError::Io { source, .. } => io_reason(source),
    }
}

/// How the removal of one path went, for the Undo of an untracked file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovedOne {
    /// The path is in the trash.
    Trashed,
    /// The trash cannot take it; nothing was removed.
    TrashUnavailable,
    /// The path was deleted permanently (a symlink as the link).
    Deleted,
    /// What is there is not a file or a link any more; nothing was removed.
    NotPlain,
    /// Nothing was removed, or what was removed is not known, for this reason.
    Failed(String),
}

/// Moves one path to the trash through the guarded operations of the
/// explorer: a symlink is the link, a path outside the root is refused. Unlike
/// the delete dialog it asks git nothing; the caller has decided that the path
/// is an untracked file. A folder in its place is left alone.
#[must_use]
pub fn trash_path(env: &OpsEnv, rules: NameRules, trash: &TrashFn, entry: &Path) -> RemovedOne {
    if is_folder(entry) {
        return RemovedOne::NotPlain;
    }
    let mut unavailable = false;
    let ops = FileOps::new(env.guard.clone(), env.generation, rules);
    let outcome = ops.delete_with(entry, |path| {
        trash(path).map_err(|error| {
            unavailable = matches!(error, TrashError::Unavailable { .. });
            error.to_string()
        })
    });
    match outcome.result {
        Ok(_) => RemovedOne::Trashed,
        Err(_) if unavailable => RemovedOne::TrashUnavailable,
        Err(error) => RemovedOne::Failed(reason_text(&error)),
    }
}

/// Deletes one path permanently after the guarded resolution of the explorer: a
/// path outside the root is refused and a symlink is removed as the link. It
/// asks git nothing. A folder in its place is left alone with all that is in
/// it, also one that takes the place at the last moment: nothing here removes
/// more than one file or link.
#[must_use]
pub fn delete_path_permanently(env: &OpsEnv, entry: &Path) -> RemovedOne {
    let mut folder = false;
    let mut failure = None;
    let ops = FileOps::new(env.guard.clone(), env.generation, NameRules::Posix);
    let outcome = ops.delete_with(entry, |path| {
        remove_one(path).inspect_err(|error| {
            folder = is_folder(path);
            failure = Some(io_reason(error));
        })
    });
    match (outcome.result, failure) {
        (Ok(_), _) => RemovedOne::Deleted,
        (Err(_), _) if folder => RemovedOne::NotPlain,
        (Err(_), Some(reason)) => RemovedOne::Failed(reason),
        (Err(error), None) => RemovedOne::Failed(reason_text(&error)),
    }
}

/// Removes one file or link, never a folder. A link to a folder is a folder
/// entry on some filesystems and is removed with the folder call there, which
/// refuses a folder that holds anything.
fn remove_one(path: &Path) -> std::io::Result<()> {
    let link = std::fs::symlink_metadata(path)?.file_type().is_symlink();
    let windows = matches!(PlatformFamily::current(), PlatformFamily::Windows);
    match std::fs::remove_file(path) {
        Err(first) if link && windows => std::fs::remove_dir(path).map_err(|_| first),
        other => other,
    }
}

/// Whether `path` is a folder itself, not a link to one.
fn is_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_dir())
}

/// The words of an I/O failure.
fn io_reason(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
        std::io::ErrorKind::ReadOnlyFilesystem => "the filesystem is read-only".to_owned(),
        _ => sanitize_display(&error.to_string(), 200),
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// Why `kind` cannot be moved there, in words that fit the entry.
fn move_into_self_text(kind: EntryKind) -> String {
    if kind == EntryKind::Directory {
        reason_text(&FileOpError::MoveIntoSelf)
    } else {
        "it cannot be moved into itself".to_owned()
    }
}

/// Where a drop would land.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropVerdict {
    /// The entry moves into this folder (the root is the root folder).
    Target(PathBuf),
    /// Nothing happens: the folder already holds the entry.
    NoOp,
    /// Refused, and said so: into one of the entry's own descendants.
    NotAllowed,
    /// Refused without a word: onto the entry itself. The cue is the same, and
    /// releasing there does nothing, as when a click slips into a drag.
    OntoItself,
}

/// Judges a drop of `source` on `hovered`: a folder row targets itself, a file
/// or symlink row targets its folder, the empty area targets the root.
#[must_use]
pub fn drop_verdict(
    source: &Path,
    hovered: Option<(&Path, EntryKind)>,
    root: &Path,
) -> DropVerdict {
    let destination = match hovered {
        Some((path, kind)) => {
            if path == source {
                return DropVerdict::OntoItself;
            }
            if path.starts_with(source) {
                return DropVerdict::NotAllowed;
            }
            match kind {
                EntryKind::Directory => path.to_path_buf(),
                _ => path
                    .parent()
                    .map_or_else(|| root.to_path_buf(), Path::to_path_buf),
            }
        }
        None => root.to_path_buf(),
    };
    if destination == source {
        DropVerdict::OntoItself
    } else if destination.starts_with(source) {
        DropVerdict::NotAllowed
    } else if source.parent() == Some(destination.as_path()) {
        DropVerdict::NoOp
    } else {
        DropVerdict::Target(destination)
    }
}

/// Judges a drop of several entries together: one that is refused refuses them
/// all, and nothing happens only when the folder already holds every one.
#[must_use]
pub fn group_drop_verdict(
    sources: &[(PathBuf, EntryKind)],
    hovered: Option<(&Path, EntryKind)>,
    root: &Path,
) -> DropVerdict {
    let mut result = DropVerdict::NoOp;
    for (source, _) in sources {
        match drop_verdict(source, hovered, root) {
            DropVerdict::OntoItself => return DropVerdict::OntoItself,
            DropVerdict::NotAllowed => result = DropVerdict::NotAllowed,
            DropVerdict::Target(folder) if result == DropVerdict::NoOp => {
                result = DropVerdict::Target(folder);
            }
            DropVerdict::Target(_) | DropVerdict::NoOp => {}
        }
    }
    result
}

/// The entries of `rows` that are not inside another of them: acting on a
/// folder already acts on what it holds.
#[must_use]
pub fn outermost(rows: &[(PathBuf, EntryKind)]) -> Vec<(PathBuf, EntryKind)> {
    let paths: BTreeSet<&Path> = rows.iter().map(|(path, _)| path.as_path()).collect();
    rows.iter()
        .filter(|(path, _)| !path.ancestors().skip(1).any(|above| paths.contains(above)))
        .cloned()
        .collect()
}

// ── Inline name field ───────────────────────────────────────────────────────

/// What the inline name field is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineKind {
    /// A new file in `folder`.
    NewFile {
        /// Folder the file is created in.
        folder: PathBuf,
    },
    /// A new folder in `folder`.
    NewFolder {
        /// Folder the folder is created in.
        folder: PathBuf,
    },
    /// A new name for an existing entry.
    Rename {
        /// The entry.
        path: PathBuf,
        /// Its kind.
        kind: EntryKind,
    },
}

/// The inline name field: the text being typed, its reason when refused, and
/// whether a result is awaited.
#[derive(Debug, Clone)]
pub struct InlineField {
    kind: InlineKind,
    text: String,
    error: Option<String>,
    /// The job whose result is awaited.
    token: Option<u64>,
    /// The characters to preselect on the first frame.
    preselect: Option<usize>,
    /// The first frame requests the keyboard focus.
    focus_pending: bool,
    /// The field has had the keyboard focus, so losing it means "cancel".
    had_focus: bool,
}

impl InlineField {
    /// What the field is for.
    #[must_use]
    pub const fn kind(&self) -> &InlineKind {
        &self.kind
    }

    /// The text typed so far.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The reason the last attempt was refused, while the field stays open.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Whether a result is awaited.
    #[must_use]
    pub const fn is_busy(&self) -> bool {
        self.token.is_some()
    }

    /// The kind of entry the field names, for its icon.
    #[must_use]
    pub const fn entry_kind(&self) -> EntryKind {
        match self.kind {
            InlineKind::NewFile { .. } => EntryKind::File,
            InlineKind::NewFolder { .. } => EntryKind::Directory,
            InlineKind::Rename { kind, .. } => kind,
        }
    }

    /// The icon resolved for the typed name.
    #[must_use]
    pub fn icon(&self) -> Option<explorer_icons::IconId> {
        explorer_icons::resolve(&self.text, self.entry_kind(), false)
    }
}

// ── Delete confirmation ─────────────────────────────────────────────────────

/// Which confirmation the delete dialog shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteStage {
    /// Whether the Trash can take the entry is being asked; nothing is offered.
    Probing,
    /// The entry moves to the Trash: `Move to Trash` and `Cancel`.
    Trash,
    /// An operation is running; the dialog offers nothing until it finishes.
    Working,
    /// The recoverability determination runs; no delete action is offered.
    Determining,
    /// Permanent, and git can restore it: `Delete` and `Cancel`, no mention of
    /// the Trash or of permanence.
    Ordinary,
    /// Permanent and not recoverable from git (or undetermined): states that
    /// the deletion is permanent and cannot be undone; `Delete Permanently`
    /// and `Cancel`.
    Permanent,
}

/// One entry of a delete.
#[derive(Debug, Clone)]
struct DeleteEntry {
    path: PathBuf,
    name: String,
    kind: EntryKind,
}

/// How a confirmed delete removes its entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeleteStep {
    Trash,
    Permanent { recheck: bool },
}

/// Names a delete of several entries lists before it says how many more.
const MAX_LISTED_NAMES: usize = 5;

/// The delete confirmation, and the delete itself once it is confirmed. Several
/// entries are asked about together and removed one after the other.
#[derive(Debug, Clone)]
pub struct DeleteDialog {
    /// The entries still to be asked about or removed; never empty.
    entries: Vec<DeleteEntry>,
    /// The entry the running question or removal is about.
    cursor: usize,
    /// The delete began with several entries.
    batch: bool,
    /// How the entries are removed, once confirmed.
    step: DeleteStep,
    /// Entries the Trash could not take; nothing of them was removed.
    left: Vec<DeleteEntry>,
    /// What went wrong so far.
    failures: Vec<String>,
    items: Option<usize>,
    loses_unsaved_edits: bool,
    stage: DeleteStage,
    /// When the Trash question was asked, while it is unanswered.
    probe_started: Option<Instant>,
    /// The stage the keyboard focus was last placed for.
    focused_for: Option<DeleteStage>,
    /// Whether the delete action has been seen for long enough to act.
    arming: Arming,
    /// The job whose result is awaited.
    token: Option<u64>,
}

impl DeleteDialog {
    /// The entry being deleted, the first of several.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.entries
            .first()
            .map_or(Path::new(""), |entry| entry.path.as_path())
    }

    /// Every entry still to be deleted.
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.entries.iter().map(|entry| entry.path.as_path())
    }

    /// The entry the running question or removal is about.
    fn current(&self) -> Option<&DeleteEntry> {
        self.entries.get(self.cursor)
    }

    /// The folders among the entries.
    fn folders(&self) -> Vec<PathBuf> {
        self.entries
            .iter()
            .filter(|entry| entry.kind == EntryKind::Directory)
            .map(|entry| entry.path.clone())
            .collect()
    }

    /// The confirmed removal of the current entry.
    fn work(&self) -> Option<Work> {
        let entry = self.current()?.path.clone();
        Some(match self.step {
            DeleteStep::Trash => Work::Trash { entry },
            DeleteStep::Permanent { recheck } => Work::DeletePermanently { entry, recheck },
        })
    }

    /// Goes on with `entries` alone: the rest is done with.
    fn narrow_to(&mut self, entries: Vec<DeleteEntry>) {
        self.entries = entries;
        self.cursor = 0;
        self.items = None;
        self.token = None;
    }

    /// Which confirmation is showing.
    #[must_use]
    pub const fn stage(&self) -> DeleteStage {
        self.stage
    }

    /// The number of items in a folder, when known.
    #[must_use]
    pub const fn items(&self) -> Option<usize> {
        self.items
    }

    /// Whether deleting loses unsaved edits of the open document.
    #[must_use]
    pub const fn loses_unsaved_edits(&self) -> bool {
        self.loses_unsaved_edits
    }

    /// The words and the actions the dialog shows now.
    #[must_use]
    pub fn text(&self) -> DialogText {
        let several = self.entries.len() > 1;
        let what = match self.entries.first() {
            Some(entry) if !several => format!("\"{}\"", sanitize_display(&entry.name, 80)),
            _ => format!("{} items", self.entries.len()),
        };
        let mut lines = Vec::new();
        let (title, confirm) = match self.stage {
            DeleteStage::Trash => {
                let bin = trash_name();
                lines.push(if several {
                    format!("{what} move to the {bin}, where you can restore them.")
                } else {
                    format!("{what} moves to the {bin}, where you can restore it.")
                });
                (
                    format!("Move {what} to the {bin}?"),
                    Some(DELETE_ACTIONS[0]),
                )
            }
            DeleteStage::Probing => {
                lines.push("Checking what this delete does\u{2026}".to_owned());
                (format!("Delete {what}?"), None)
            }
            DeleteStage::Working => (format!("Deleting {what}\u{2026}"), None),
            DeleteStage::Determining => {
                lines.push("Checking what can be restored\u{2026}".to_owned());
                (format!("Delete {what}?"), None)
            }
            DeleteStage::Ordinary => {
                lines.push(format!("{what} will be deleted."));
                (format!("Delete {what}?"), Some(DELETE_ACTIONS[1]))
            }
            DeleteStage::Permanent => {
                lines.push(format!(
                    "{what} will be deleted permanently. This cannot be undone."
                ));
                (
                    format!("Delete {what} permanently?"),
                    Some(DELETE_ACTIONS[2]),
                )
            }
        };
        if several {
            for entry in self.entries.iter().take(MAX_LISTED_NAMES) {
                lines.push(format!("\u{2022} {}", sanitize_display(&entry.name, 80)));
            }
            let more = self.entries.len().saturating_sub(MAX_LISTED_NAMES);
            if more > 0 {
                lines.push(format!("and {more} more"));
            }
        }
        if let Some(items) = self.items {
            let plural = if items == 1 { "" } else { "s" };
            match (self.folders().len(), several) {
                (0, _) => {}
                (_, false) => lines.push(format!("It contains {items} item{plural}.")),
                (1, true) => lines.push(format!("The folder contains {items} item{plural}.")),
                (_, true) => lines.push(format!("The folders contain {items} item{plural}.")),
            }
        }
        if self.loses_unsaved_edits {
            lines.push("Unsaved edits in the open document will be lost.".to_owned());
        }
        DialogText {
            title,
            lines,
            confirm,
        }
    }
}

/// What the delete dialog says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogText {
    /// The question.
    pub title: String,
    /// What it explains, line by line.
    pub lines: Vec<String>,
    /// The label of the delete action, or `None` while none is offered.
    pub confirm: Option<&'static str>,
}

/// The labels a delete action can have.
const DELETE_ACTIONS: [&str; 3] = ["Move to Trash", "Delete", "Delete Permanently"];

/// The width of the widest delete action.
fn delete_action_width(ui: &Ui) -> f32 {
    DELETE_ACTIONS
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap(
                    (*label).to_owned(),
                    FontId::proportional(theme::BUTTON_SIZE),
                    theme::TEXT_PRIMARY,
                )
                .size()
                .x
        })
        .fold(0.0, f32::max)
        + BUTTON_PADDING
}

/// The name of the platform's trash.
#[must_use]
pub const fn trash_name() -> &'static str {
    if matches!(PlatformFamily::current(), PlatformFamily::Windows) {
        "Recycle Bin"
    } else {
        "Trash"
    }
}

/// How many entries are inside `path` (not counting it), links never followed;
/// `None` past [`MAX_COUNTED_ITEMS`] or when it cannot be read.
#[must_use]
pub fn count_items(path: &Path) -> Option<usize> {
    let mut count = 0_usize;
    let mut pending = vec![path.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).ok()? {
            let entry = entry.ok()?;
            count += 1;
            if count > MAX_COUNTED_ITEMS {
                return None;
            }
            if entry.file_type().ok()?.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    Some(count)
}

// ── Menu, drag, notice ──────────────────────────────────────────────────────

/// The open context menu.
#[derive(Debug, Clone)]
pub struct MenuState {
    target: OpsTarget,
    at: Pos2,
    focus: usize,
    /// Move the keyboard focus to the item at `focus` on the next frame.
    focus_pending: bool,
    /// The frame the menu was first painted in.
    opened_frame: Option<u64>,
    /// `Set as terminal folder` was offered when the menu opened.
    terminal_folder: bool,
}

impl MenuState {
    /// What the menu acts on.
    #[must_use]
    pub const fn target(&self) -> &OpsTarget {
        &self.target
    }

    /// The items it offers.
    #[must_use]
    pub fn items(&self) -> &'static [MenuItem] {
        match &self.target {
            OpsTarget::Row {
                kind: EntryKind::Directory,
                ..
            } if self.terminal_folder => &FOLDER_ROW_WITH_TERMINAL,
            target => menu_items(target),
        }
    }
}

/// A drag in progress.
#[derive(Debug, Clone)]
pub struct DragState {
    /// The row that was grabbed.
    source: PathBuf,
    /// Every entry that moves, the grabbed one included.
    sources: Vec<(PathBuf, EntryKind)>,
    kind: EntryKind,
    name: String,
    pointer: Pos2,
    verdict: Option<DropVerdict>,
    cancelled: bool,
}

impl DragState {
    /// The entry being dragged: the grabbed row.
    #[must_use]
    pub fn source(&self) -> &Path {
        &self.source
    }

    /// Every entry that moves with it, itself included.
    #[must_use]
    pub fn sources(&self) -> &[(PathBuf, EntryKind)] {
        &self.sources
    }

    /// The name shown near the pointer.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What a drop here would do, as of the last frame.
    #[must_use]
    pub const fn verdict(&self) -> Option<&DropVerdict> {
        self.verdict.as_ref()
    }

    /// Whether Escape cancelled the drag.
    #[must_use]
    pub const fn is_cancelled(&self) -> bool {
        self.cancelled
    }
}

/// What a finished operation means for the tree and the open document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeEffect {
    /// Expand a folder so a row can appear inside it.
    ExpandFolder(PathBuf),
    /// A file or folder was created.
    Created {
        /// Path of the new entry.
        path: PathBuf,
        /// File or folder.
        kind: EntryKind,
    },
    /// An entry was renamed or moved.
    Moved {
        /// Path before.
        from: PathBuf,
        /// Path after.
        to: PathBuf,
    },
    /// An entry was deleted, to the trash or for good.
    Deleted {
        /// Path of the entry.
        path: PathBuf,
    },
    /// A deletion failed partway: part of the entry remains.
    PartiallyDeleted {
        /// Path of the entry.
        path: PathBuf,
    },
}

// ── Worker ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum Work {
    Create {
        folder: PathBuf,
        name: String,
        kind: EntryKind,
    },
    Rename {
        entry: PathBuf,
        name: String,
    },
    Move {
        entry: PathBuf,
        destination: PathBuf,
    },
    Trash {
        entry: PathBuf,
    },
    Probe {
        entry: PathBuf,
    },
    Determine {
        entry: PathBuf,
    },
    DeletePermanently {
        entry: PathBuf,
        /// The determination before the confirmation said recoverable, so it
        /// is repeated before anything is removed.
        recheck: bool,
    },
    Count {
        entries: Vec<PathBuf>,
    },
}

struct Job {
    token: u64,
    env: OpsEnv,
    rules: NameRules,
    work: Work,
    probe: RecoverabilityProbe,
    trash: TrashFn,
    usability: TrashUsabilityFn,
}

enum Outcome {
    Op(FileOpOutcome),
    /// The trash moved the entry, or reported itself unavailable, or failed.
    Trash(FileOpOutcome, bool),
    Usability(TrashUsability),
    Recoverability(Recoverability),
    Permanent(PermanentDeleteOutcome),
    /// The repeated determination was no longer recoverable: nothing removed.
    NoLongerRecoverable,
    Count(Option<usize>),
}

struct Finished {
    token: u64,
    generation: RootGeneration,
    work: Work,
    outcome: Outcome,
    /// Keeps the shown files in the entry unwatched until what the operation
    /// means for them is applied.
    pause: Option<WatchPause>,
}

/// The waits before a rename or a move that was denied is tried again.
const DENIED_WAITS: [Duration; 5] = [
    Duration::from_millis(20),
    Duration::from_millis(40),
    Duration::from_millis(80),
    Duration::from_millis(160),
    Duration::from_millis(320),
];

/// Runs a rename or a move, and on a Windows root runs it again for a short
/// while when it is denied. Windows denies moving a folder while anything in it
/// is open, and a file while a program that does not share it has it open, which
/// a listing, a preview being read or a virus scanner does for an instant. Each
/// try is the whole operation, so it checks again the entry,
/// the root and that the name is free.
fn past_a_passing_reader(
    rules: NameRules,
    mut operation: impl FnMut() -> FileOpOutcome,
) -> FileOpOutcome {
    let mut outcome = operation();
    if rules != NameRules::Windows {
        return outcome;
    }
    for wait in DENIED_WAITS {
        let denied = matches!(
            &outcome.result,
            Err(FileOpError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::PermissionDenied
                    || is_sharing_violation(source)
        );
        if !denied {
            break;
        }
        thread::sleep(wait);
        outcome = operation();
    }
    outcome
}

fn run(job: Job) -> Finished {
    let Job {
        token,
        env,
        rules,
        work,
        probe,
        trash,
        usability,
    } = job;
    let generation = env.generation;
    let ops = FileOps::new(env.guard.clone(), env.generation, rules);
    let mut pause = None;
    let outcome = match &work {
        Work::Create { folder, name, kind } => Outcome::Op(match kind {
            EntryKind::Directory => ops.create_folder(folder, name),
            _ => ops.create_file(folder, name),
        }),
        Work::Rename { entry, name } => {
            pause = Some(pause_watches_under(entry));
            Outcome::Op(past_a_passing_reader(rules, || ops.rename(entry, name)))
        }
        Work::Move { entry, destination } => {
            pause = Some(pause_watches_under(entry));
            Outcome::Op(past_a_passing_reader(rules, || {
                ops.move_entry(entry, destination)
            }))
        }
        Work::Trash { entry } => {
            pause = Some(pause_watches_under(entry));
            let mut unavailable = false;
            let outcome = ops.delete_with(entry, |path| {
                trash(path).map_err(|error| {
                    unavailable = matches!(error, TrashError::Unavailable { .. });
                    error.to_string()
                })
            });
            Outcome::Trash(outcome, unavailable)
        }
        Work::Probe { entry } => Outcome::Usability(usability(entry)),
        Work::Determine { entry } => Outcome::Recoverability(probe(entry)),
        Work::DeletePermanently { entry, recheck } => {
            if *recheck && probe(entry) != Recoverability::Recoverable {
                Outcome::NoLongerRecoverable
            } else {
                pause = Some(pause_watches_under(entry));
                Outcome::Permanent(PermanentDelete::new(env.guard, env.generation).delete(entry))
            }
        }
        Work::Count { entries } => Outcome::Count(
            entries
                .iter()
                .try_fold(0_usize, |total, entry| Some(total + count_items(entry)?)),
        ),
    };
    Finished {
        token,
        generation,
        work,
        outcome,
        pause,
    }
}

struct Worker {
    jobs: SyncSender<Job>,
    results: Receiver<Finished>,
    /// For the questions that must not wait behind file operations.
    results_tx: WakingSender<Finished>,
}

impl Worker {
    fn start(wake: AppWake) -> Self {
        let (jobs, job_rx) = mpsc::sync_channel::<Job>(32);
        let (results_tx, results) = WakingSender::<Finished>::channel(wake);
        let result_tx = results_tx.clone();
        thread::Builder::new()
            .name("made-file-ops".to_owned())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    if result_tx.send(run(job)).is_err() {
                        break;
                    }
                }
            })
            .ok();
        Self {
            jobs,
            results,
            results_tx,
        }
    }
}

// ── State ───────────────────────────────────────────────────────────────────

/// Everything the explorer shows and does for file operations in one tree.
pub struct ExplorerFileOps {
    rules: NameRules,
    probe: RecoverabilityProbe,
    trash: TrashFn,
    usability: TrashUsabilityFn,
    /// How long the Trash question may take.
    probe_timeout: Duration,
    worker: Worker,
    next_token: u64,
    menu: Option<MenuState>,
    inline: Option<InlineField>,
    dialog: Option<DeleteDialog>,
    notice: Option<String>,
    drag: Option<DragState>,
    /// Deletes whose dialog was dismissed while they ran.
    background: Vec<DeleteDialog>,
    /// The rows selected together with the tree's own selection, which is one
    /// of them. Empty while only one row is selected.
    marks: BTreeSet<PathBuf>,
    /// Where a range selected with Shift starts.
    mark_anchor: Option<PathBuf>,
    /// Moves waiting for the one before them: entry and destination.
    move_queue: VecDeque<(PathBuf, PathBuf)>,
    /// The running move of the queue.
    move_token: Option<u64>,
    /// What went wrong with the moves of the queue so far.
    move_failures: Vec<String>,
    effects: VecDeque<TreeEffect>,
    /// The pauses of the operations whose effects are not applied yet.
    pauses: Vec<WatchPause>,
    /// Row index a keyboard-opened context menu waits to anchor to.
    keyboard_menu_row: Option<usize>,
    /// The tree gets the keyboard focus back on the next frame.
    restore_tree_focus: bool,
    /// The tree was painted since the last frame began.
    painted: bool,
    /// The scroll offset of the tree as of the last frame.
    scroll_offset: f32,
    /// The scroll the held drag asks for on the next frame, in points.
    autoscroll: f32,
    /// The operations are run by a remote server, not by the worker: they are
    /// queued as [`RemoteJob`]s for the owner to send.
    remote: bool,
    remote_jobs: Vec<RemoteJob>,
    /// What each queued remote job was, until its answer arrives.
    remote_work: std::collections::HashMap<u64, Work>,
    /// Why file operations are not offered, when the server's helper cannot
    /// run them. The menu says so and nothing starts.
    unavailable: Option<&'static str>,
    /// A folder row's menu offers `Set as terminal folder`: the tab's
    /// terminal is a running shell. The owner sets it every frame.
    terminal_folder_offered: bool,
    /// The folder `Set as terminal folder` chose, for the owner to take.
    terminal_folder: Option<PathBuf>,
}

/// One operation for the server to run. Paths are the display paths of the
/// remote rows: the owner maps them back to the exact remote paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteJob {
    /// The token the answer comes back under.
    pub token: u64,
    /// What to run.
    pub op: RemoteOp,
    /// One of several confirmed together. Its path is the exact one it was
    /// confirmed with, whatever the tree lists by now.
    pub batch: bool,
}

/// What a remote job asks the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteOp {
    /// Create a file or folder named `name` in `folder`.
    Create {
        folder: PathBuf,
        name: String,
        directory: bool,
    },
    /// Rename `entry` inside its folder.
    Rename { entry: PathBuf, name: String },
    /// Move `entry` into the folder `destination`.
    Move {
        entry: PathBuf,
        destination: PathBuf,
    },
    /// Whether git can restore everything deleting `entry` removes.
    Determine { entry: PathBuf },
    /// Delete `entry` for good; with `recheck` the determination is repeated
    /// first.
    Delete { entry: PathBuf, recheck: bool },
}

/// The display path of a remote path. It is injective: two different remote
/// paths never share one, so a row is identified by it without ambiguity, and
/// [`remote_from_display`] gives the exact remote path back. Bytes that are not
/// UTF-8 are written as `%HH`; a literal `%` and a backslash (a separator on a
/// Windows client) are written `%25` and `%5C`. It is never used to reach a
/// file.
#[must_use]
pub fn remote_display_path(path: &RemotePath) -> PathBuf {
    let mut text = String::with_capacity(path.as_bytes().len());
    let mut rest = path.as_bytes();
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                push_escaped(&mut text, valid);
                break;
            }
            Err(error) => {
                let (valid, after) = rest.split_at(error.valid_up_to());
                push_escaped(&mut text, std::str::from_utf8(valid).unwrap_or_default());
                let bad = error.error_len().unwrap_or(after.len());
                for byte in &after[..bad] {
                    text.push_str(&format!("%{byte:02X}"));
                }
                rest = &after[bad..];
            }
        }
    }
    PathBuf::from(text)
}

fn push_escaped(text: &mut String, valid: &str) {
    for ch in valid.chars() {
        match ch {
            '%' => text.push_str("%25"),
            '\\' => text.push_str("%5C"),
            other => text.push(other),
        }
    }
}

/// The exact remote path a display path of [`remote_display_path`] stands for.
#[must_use]
pub fn remote_from_display(path: &Path) -> Option<RemotePath> {
    let text = path.to_str()?.as_bytes();
    let mut bytes = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if text[at] == b'%' {
            let pair = text.get(at + 1..at + 3)?;
            let value = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
            bytes.push(value);
            at += 3;
        } else {
            bytes.push(text[at]);
            at += 1;
        }
    }
    RemotePath::new(bytes).ok()
}

/// A remote path as text for people: bytes that are not UTF-8 show as `\xHH`,
/// so names that would read alike differ.
#[must_use]
pub fn remote_marked_text(path: &RemotePath) -> String {
    let mut text = String::with_capacity(path.as_bytes().len());
    let mut rest = path.as_bytes();
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                text.push_str(valid);
                break;
            }
            Err(error) => {
                let (valid, after) = rest.split_at(error.valid_up_to());
                text.push_str(std::str::from_utf8(valid).unwrap_or_default());
                let bad = error.error_len().unwrap_or(after.len());
                for byte in &after[..bad] {
                    text.push_str(&format!("\\x{byte:02x}"));
                }
                rest = &after[bad..];
            }
        }
    }
    text
}

/// The generation only the placeholder of a remote explorer carries.
const REMOTE_GENERATION: RootGeneration = RootGeneration::new(u64::MAX);

impl OpsEnv {
    /// The environment a remote explorer passes where a local one passes its
    /// root's guard. The guard is never used: a remote operation runs on the
    /// server, under the server's own guard.
    #[must_use]
    pub fn for_remote() -> Option<Self> {
        Some(Self {
            guard: PathGuard::new(std::path::MAIN_SEPARATOR_STR).ok()?,
            generation: REMOTE_GENERATION,
        })
    }

    /// Whether this is the placeholder of a remote explorer. A local worker
    /// refuses it: its guard is not a root anyone chose.
    #[must_use]
    pub fn is_remote(&self) -> bool {
        self.generation == REMOTE_GENERATION
    }
}

impl std::fmt::Debug for ExplorerFileOps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExplorerFileOps")
            .field("menu", &self.menu)
            .field("inline", &self.inline)
            .field("dialog", &self.dialog)
            .field("notice", &self.notice)
            .field("drag", &self.drag)
            .finish_non_exhaustive()
    }
}

impl Default for ExplorerFileOps {
    fn default() -> Self {
        Self::for_host(AppWake::new())
    }
}

impl ExplorerFileOps {
    /// The state for a local root, named as the host's filesystem names;
    /// its worker wakes the window through `wake`.
    #[must_use]
    pub fn for_host(wake: AppWake) -> Self {
        Self::with_wake(
            if matches!(PlatformFamily::current(), PlatformFamily::Windows) {
                NameRules::Windows
            } else {
                NameRules::Posix
            },
            wake,
        )
    }

    /// Creates the state for a root whose filesystem follows `rules`.
    ///
    /// Until [`ExplorerFileOps::set_recoverability_probe`] is called, every
    /// permanent deletion counts as not recoverable.
    #[must_use]
    pub fn new(rules: NameRules) -> Self {
        Self::with_wake(rules, AppWake::new())
    }

    /// [`Self::new`] whose worker wakes the window through `wake`.
    #[must_use]
    pub fn with_wake(rules: NameRules, wake: AppWake) -> Self {
        Self {
            rules,
            probe: Arc::new(|_| Recoverability::NotRecoverable),
            trash: Arc::new(move_to_trash),
            usability: Arc::new(trash_usable_for),
            probe_timeout: TRASH_PROBE_TIMEOUT,
            worker: Worker::start(wake),
            next_token: 0,
            menu: None,
            inline: None,
            dialog: None,
            notice: None,
            drag: None,
            background: Vec::new(),
            marks: BTreeSet::new(),
            mark_anchor: None,
            move_queue: VecDeque::new(),
            move_token: None,
            move_failures: Vec::new(),
            effects: VecDeque::new(),
            pauses: Vec::new(),
            painted: true,
            keyboard_menu_row: None,
            restore_tree_focus: false,
            scroll_offset: 0.0,
            autoscroll: 0.0,
            remote: false,
            remote_jobs: Vec::new(),
            remote_work: std::collections::HashMap::new(),
            unavailable: None,
            terminal_folder_offered: false,
            terminal_folder: None,
        }
    }

    /// The state for a remote workspace: the operations run on the server
    /// (POSIX names), there is no Trash, and a delete goes straight to the
    /// server's recoverability determination.
    #[must_use]
    pub fn new_remote() -> Self {
        Self {
            remote: true,
            ..Self::new(NameRules::Posix)
        }
    }

    /// Whether the operations are run by a remote server.
    #[must_use]
    pub const fn is_remote(&self) -> bool {
        self.remote
    }

    /// Says why no operation can run (the server's helper predates them), or
    /// that they can. While it is set the menu shows the reason with every
    /// item disabled, and a key or a drop gives the reason as the notice.
    pub fn set_unavailable(&mut self, reason: Option<&'static str>) {
        self.unavailable = reason;
        if reason.is_some() {
            self.inline = None;
            self.drag = None;
        }
    }

    /// Whether an operation must not start; the reason is then the notice.
    fn refused(&mut self) -> bool {
        match self.unavailable {
            Some(reason) => {
                self.menu = None;
                self.notice = Some(reason.to_owned());
                true
            }
            None => false,
        }
    }

    /// Fail every operation in flight with `reason` and close every menu,
    /// field, dialog and drag: the folder they were about is gone, or the
    /// server cannot answer. The notice says why.
    /// Show `text` as the notice, whether or not work was abandoned.
    pub(crate) fn set_remote_notice(&mut self, text: &str) {
        self.notice = Some(text.to_owned());
    }

    pub(crate) fn abandon_remote(&mut self, reason: &str) {
        let tokens: Vec<u64> = self.remote_work.keys().copied().collect();
        let had_work = !tokens.is_empty() || self.dialog.is_some() || self.inline.is_some();
        for token in tokens {
            self.finish_remote_failed(token, reason);
        }
        self.reset();
        self.remote_jobs.clear();
        self.remote_work.clear();
        if had_work {
            self.notice = Some(reason.to_owned());
        }
    }

    /// The jobs the server has to run, once each.
    pub(crate) fn take_remote_jobs(&mut self) -> Vec<RemoteJob> {
        std::mem::take(&mut self.remote_jobs)
    }

    /// Sets the naming rules of the filesystem that holds the root.
    pub fn set_name_rules(&mut self, rules: NameRules) {
        self.rules = rules;
    }

    /// Installs the recoverability determination.
    pub fn set_recoverability_probe(&mut self, probe: RecoverabilityProbe) {
        self.probe = probe;
    }

    /// Sets how long the question whether the Trash can take an entry may take.
    pub fn set_trash_probe_timeout(&mut self, timeout: Duration) {
        self.probe_timeout = timeout;
    }

    /// Replaces the question whether the trash can take an entry. The default
    /// is the platform's own.
    pub fn set_trash_usability(&mut self, usability: TrashUsabilityFn) {
        self.usability = usability;
    }

    /// Replaces the trash. The default is the operating-system trash.
    pub fn set_trash(&mut self, trash: TrashFn) {
        self.trash = trash;
    }

    /// The trash this state moves entries to.
    #[must_use]
    pub fn trash_fn(&self) -> TrashFn {
        Arc::clone(&self.trash)
    }

    /// The question whether the trash can take an entry.
    #[must_use]
    pub fn trash_usability_fn(&self) -> TrashUsabilityFn {
        Arc::clone(&self.usability)
    }

    /// The name rules of this root's filesystem.
    #[must_use]
    pub const fn name_rules(&self) -> NameRules {
        self.rules
    }

    /// Drops every open menu, field, dialog, drag and notice: the root changed.
    pub fn reset(&mut self) {
        self.menu = None;
        self.inline = None;
        self.dialog = None;
        self.notice = None;
        self.drag = None;
        self.background.clear();
        self.clear_marks();
        self.move_queue.clear();
        self.move_token = None;
        self.move_failures.clear();
        self.effects.clear();
        self.pauses.clear();
        self.keyboard_menu_row = None;
        self.autoscroll = 0.0;
        self.terminal_folder = None;
    }

    /// Closes the menu, the field and the drag, but keeps a notice and an
    /// operation under way.
    pub fn close_transient(&mut self) {
        self.menu = None;
        self.cancel_inline();
        self.drag = None;
        self.autoscroll = 0.0;
    }

    // ── Queries ─────────────────────────────────────────────────────────────

    /// The open context menu.
    #[must_use]
    pub const fn menu(&self) -> Option<&MenuState> {
        self.menu.as_ref()
    }

    /// The inline name field.
    #[must_use]
    pub const fn inline(&self) -> Option<&InlineField> {
        self.inline.as_ref()
    }

    /// The delete confirmation.
    #[must_use]
    pub const fn dialog(&self) -> Option<&DeleteDialog> {
        self.dialog.as_ref()
    }

    /// The failure notice.
    #[must_use]
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The drag in progress.
    #[must_use]
    pub const fn drag(&self) -> Option<&DragState> {
        self.drag.as_ref()
    }

    /// The scroll offset of the tree as of the last frame.
    #[must_use]
    pub const fn scroll_offset(&self) -> f32 {
        self.scroll_offset
    }

    /// Whether the row at `path` is one of several selected rows.
    #[must_use]
    pub fn is_marked(&self, path: &Path) -> bool {
        self.marks.contains(path)
    }

    /// The rows selected together; empty while only one row is selected.
    #[must_use]
    pub const fn marks(&self) -> &BTreeSet<PathBuf> {
        &self.marks
    }

    /// Leaves only the tree's own selection selected.
    pub fn clear_marks(&mut self) {
        self.marks.clear();
        self.mark_anchor = None;
    }

    /// A deleted entry, and what it held, is not selected any more.
    fn forget_marks(&mut self, deleted: &Path) {
        self.marks.retain(|mark| !mark.starts_with(deleted));
    }

    /// The selected rows follow an entry that moved.
    fn remap_marks(&mut self, from: &Path, to: &Path) {
        if self.marks.is_empty() {
            return;
        }
        self.marks = std::mem::take(&mut self.marks)
            .into_iter()
            .map(|mark| match mark.strip_prefix(from) {
                Ok(rest) if rest.as_os_str().is_empty() => to.to_path_buf(),
                Ok(rest) => to.join(rest),
                Err(_) => mark,
            })
            .collect();
    }

    /// Whether the inline field names a new file or folder.
    #[must_use]
    pub const fn is_creating(&self) -> bool {
        matches!(
            self.inline,
            Some(InlineField {
                kind: InlineKind::NewFile { .. } | InlineKind::NewFolder { .. },
                ..
            })
        )
    }

    /// Called once at the start of a frame: a drag does not outlive a frame in
    /// which the tree was not painted (the explorer hidden, the folder emptied).
    pub fn begin_frame(&mut self) {
        if !self.painted && self.drag.is_some() {
            self.drag = None;
            self.autoscroll = 0.0;
        }
        self.painted = false;
    }

    /// Whether the inline field has not had the keyboard yet, so its row is
    /// scrolled into view.
    pub(crate) fn inline_needs_reveal(&self) -> bool {
        self.inline.as_ref().is_some_and(|field| !field.had_focus)
    }

    /// Whether a dialog or a menu owns the keyboard, so the tree ignores keys.
    #[must_use]
    pub const fn blocks_tree(&self) -> bool {
        self.dialog.is_some() || self.menu.is_some()
    }

    /// Takes the effects of finished operations.
    pub fn take_effects(&mut self) -> Vec<TreeEffect> {
        self.effects.drain(..).collect()
    }

    /// Ends the pauses of the finished operations, once their effects are
    /// applied: the shown files are watched again where they are now.
    pub fn resume_watches(&mut self) {
        self.pauses.clear();
    }

    /// Whether the tree gets the keyboard focus back, once.
    pub fn take_restore_tree_focus(&mut self) -> bool {
        std::mem::take(&mut self.restore_tree_focus)
    }

    // ── Starting things ─────────────────────────────────────────────────────

    /// Opens the context menu for `target` at `at`.
    pub fn open_menu(&mut self, target: OpsTarget, at: Pos2) {
        self.cancel_inline();
        self.menu = Some(MenuState {
            target,
            at,
            focus: 0,
            focus_pending: true,
            opened_frame: None,
            terminal_folder: self.terminal_folder_offered,
        });
    }

    /// Whether a folder row's menu offers `Set as terminal folder`.
    pub fn set_terminal_folder_offered(&mut self, offered: bool) {
        self.terminal_folder_offered = offered;
    }

    /// `Set as terminal folder` was chosen for `folder` outside of the menu.
    pub(crate) fn choose_terminal_folder(&mut self, folder: Option<PathBuf>) {
        self.terminal_folder = folder;
    }

    /// The folder `Set as terminal folder` chose: a local path, or a remote
    /// row's display path.
    pub fn take_terminal_folder(&mut self) -> Option<PathBuf> {
        self.terminal_folder.take()
    }

    /// Closes the context menu.
    pub fn close_menu(&mut self) {
        if self.menu.take().is_some() {
            self.restore_tree_focus = true;
        }
    }

    /// Starts a new file or folder in `folder`: the field appears as the first
    /// child of that folder once the folder is expanded.
    pub fn begin_new(&mut self, folder: PathBuf, kind: EntryKind) {
        if self.refused() {
            return;
        }
        self.menu = None;
        self.effects
            .push_back(TreeEffect::ExpandFolder(folder.clone()));
        let kind = if kind == EntryKind::Directory {
            InlineKind::NewFolder { folder }
        } else {
            InlineKind::NewFile { folder }
        };
        self.inline = Some(InlineField {
            kind,
            text: String::new(),
            error: None,
            token: None,
            preselect: None,
            focus_pending: true,
            had_focus: false,
        });
    }

    /// Starts renaming a row: the field replaces its label, with the name
    /// without its last extension selected.
    pub fn begin_rename(&mut self, path: PathBuf, kind: EntryKind) {
        if self.refused() {
            return;
        }
        self.menu = None;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.inline = Some(InlineField {
            kind: InlineKind::Rename { path, kind },
            preselect: Some(rename_selection_len(&name)),
            text: name,
            error: None,
            token: None,
            focus_pending: true,
            had_focus: false,
        });
    }

    /// Cancels the inline field without writing anything.
    pub fn cancel_inline(&mut self) {
        if self.inline.take().is_some() {
            self.restore_tree_focus = true;
        }
    }

    /// Sets the text of the inline field.
    pub fn set_inline_text(&mut self, text: &str) {
        if let Some(field) = self.inline.as_mut() {
            if field.text != text {
                text.clone_into(&mut field.text);
                field.error = None;
            }
        }
    }

    /// Confirms the inline field: a name that is not valid is refused with its
    /// reason and the field stays open; otherwise the operation is queued.
    pub fn submit_inline(&mut self, env: &OpsEnv) {
        let Some(field) = self.inline.as_mut() else {
            return;
        };
        if field.token.is_some() {
            return;
        }
        let name = field.text.clone();
        if let Err(error) = validate_name(&name, self.rules) {
            field.error = Some(reason_text(&FileOpError::InvalidName(error)));
            field.focus_pending = true;
            return;
        }
        let work = match field.kind.clone() {
            InlineKind::NewFile { folder } => Work::Create {
                folder,
                name,
                kind: EntryKind::File,
            },
            InlineKind::NewFolder { folder } => Work::Create {
                folder,
                name,
                kind: EntryKind::Directory,
            },
            InlineKind::Rename { path, .. } => Work::Rename { entry: path, name },
        };
        let token = self.next_token();
        if self.submit(Some(env), token, work) {
            if let Some(field) = self.inline.as_mut() {
                field.token = Some(token);
                field.error = None;
            }
        }
    }

    /// Starts deleting `path`: the confirmation opens, naming the entry.
    pub fn begin_delete(
        &mut self,
        env: &OpsEnv,
        path: PathBuf,
        kind: EntryKind,
        loses_unsaved_edits: bool,
    ) {
        self.begin_delete_all(env, vec![(path, kind)], loses_unsaved_edits);
    }

    /// Starts deleting every one of `rows`, with one confirmation for all.
    pub fn begin_delete_all(
        &mut self,
        env: &OpsEnv,
        rows: Vec<(PathBuf, EntryKind)>,
        loses_unsaved_edits: bool,
    ) {
        let entries: Vec<DeleteEntry> = outermost(&rows)
            .into_iter()
            .map(|(path, kind)| DeleteEntry {
                name: file_name(&path),
                path,
                kind,
            })
            .collect();
        if entries.is_empty() || self.refused() {
            return;
        }
        self.menu = None;
        self.cancel_inline();
        // An entry whose delete is still running was dismissed, and cannot be
        // asked about again until it finishes.
        if self.background.iter().any(|running| running.batch) {
            self.notice = Some("The selected items are still being deleted.".to_owned());
            return;
        }
        if let Some(entry) = entries.iter().find(|entry| {
            self.background
                .iter()
                .any(|running| running.paths().any(|path| path == entry.path))
        }) {
            self.notice = Some(format!(
                "\"{}\" is still being deleted.",
                sanitize_display(&entry.name, 80)
            ));
            return;
        }
        let dialog = DeleteDialog {
            batch: entries.len() > 1,
            entries,
            cursor: 0,
            step: DeleteStep::Trash,
            left: Vec::new(),
            failures: Vec::new(),
            items: None,
            loses_unsaved_edits,
            stage: DeleteStage::Probing,
            focused_for: None,
            arming: Arming::default(),
            token: None,
            probe_started: None,
        };
        let folders = dialog.folders();
        self.dialog = Some(dialog);
        if self.remote {
            // No Trash on a server: the dialog goes straight to what git can
            // restore, and no delete action is offered until that is known.
            self.start_determination(Some(env));
            return;
        }
        // Whether the Trash can take it decides which question is asked.
        self.probe_current(env);
        if !folders.is_empty() {
            let count = self.next_token();
            self.submit(Some(env), count, Work::Count { entries: folders });
        }
    }

    /// Asks whether the Trash can take the dialog's current entry.
    fn probe_current(&mut self, env: &OpsEnv) {
        let token = self.next_token();
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        let Some(entry) = dialog.current().map(|entry| entry.path.clone()) else {
            return;
        };
        dialog.token = Some(token);
        dialog.probe_started = Some(Instant::now());
        if !self.submit(Some(env), token, Work::Probe { entry }) {
            // Not asked: an unknown Trash, which the confirmation settles.
            self.finish_usability(env, token, TrashUsability::Unknown);
        }
    }

    /// The user gave the confirmation the dialog is showing.
    pub fn confirm_delete(&mut self, env: &OpsEnv) {
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        dialog.step = match dialog.stage {
            DeleteStage::Trash => DeleteStep::Trash,
            DeleteStage::Ordinary => DeleteStep::Permanent { recheck: true },
            DeleteStage::Permanent => DeleteStep::Permanent { recheck: false },
            DeleteStage::Probing | DeleteStage::Working | DeleteStage::Determining => return,
        };
        dialog.cursor = 0;
        let batch = dialog.batch;
        let Some(work) = dialog.work() else {
            return;
        };
        let token = self.next_token();
        // A delete that cannot be queued leaves the dialog as it was.
        if self.submit_as(Some(env), token, work, batch) {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.stage = DeleteStage::Working;
                dialog.token = Some(token);
            }
        }
    }

    /// Dismisses the delete confirmation. Before the user's confirmation
    /// nothing is changed. A delete that is already running cannot be stopped:
    /// it continues in the background, its result appears as a notice, and its
    /// entry cannot be asked about again until it is done.
    pub fn cancel_delete(&mut self) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        if dialog.stage == DeleteStage::Working && dialog.token.is_some() {
            self.background.push(dialog);
        }
        self.restore_tree_focus = true;
    }

    /// Dismisses the failure notice.
    pub fn dismiss_notice(&mut self) {
        self.notice = None;
    }

    /// Moves `source` into the folder `destination`.
    pub fn submit_move(&mut self, env: &OpsEnv, source: &Path, destination: &Path) {
        if self.refused() {
            return;
        }
        let token = self.next_token();
        self.submit(
            Some(env),
            token,
            Work::Move {
                entry: source.to_path_buf(),
                destination: destination.to_path_buf(),
            },
        );
    }

    /// Moves every one of `sources` into the folder `destination`, one after
    /// the other. What fails is told once, when the last one is done.
    pub fn submit_moves(&mut self, env: &OpsEnv, sources: &[PathBuf], destination: &Path) {
        if let [source] = sources {
            self.submit_move(env, source, destination);
            return;
        }
        if self.refused() {
            return;
        }
        self.move_queue.extend(
            sources
                .iter()
                .map(|source| (source.clone(), destination.to_path_buf())),
        );
        self.pump_moves(Some(env));
    }

    /// Starts the next queued move once the one before it is done.
    fn pump_moves(&mut self, env: Option<&OpsEnv>) {
        if self.move_token.is_some() {
            return;
        }
        if let Some((entry, destination)) = self.move_queue.pop_front() {
            let token = self.next_token();
            let work = Work::Move { entry, destination };
            if self.submit_as(env, token, work, true) {
                self.move_token = Some(token);
                return;
            }
            // The notice says that the queue is busy: the rest stays put.
            self.move_queue.clear();
        }
        let failures = std::mem::take(&mut self.move_failures);
        self.tell_failures(failures);
    }

    /// Says what went wrong with one or several entries.
    fn tell_failures(&mut self, failures: Vec<String>) {
        let more = failures.len().saturating_sub(1);
        if let Some(first) = failures.into_iter().next() {
            self.notice = Some(match more {
                0 => first,
                1 => format!("{first} One more item failed."),
                _ => format!("{first} {more} more items failed."),
            });
        }
    }

    /// Starts a drag of the row at `source`.
    pub fn begin_drag(&mut self, source: PathBuf, kind: EntryKind, pointer: Pos2) {
        let sources = vec![(source.clone(), kind)];
        self.begin_drag_all(source, kind, sources, pointer);
    }

    /// Starts a drag of `sources` by the row at `source`.
    pub fn begin_drag_all(
        &mut self,
        source: PathBuf,
        kind: EntryKind,
        sources: Vec<(PathBuf, EntryKind)>,
        pointer: Pos2,
    ) {
        self.menu = None;
        self.drag = Some(DragState {
            name: if sources.len() > 1 {
                format!("{} items", sources.len())
            } else {
                file_name(&source)
            },
            source,
            sources,
            kind,
            pointer,
            verdict: None,
            cancelled: false,
        });
    }

    /// Records where the pointer is and what a drop there would do.
    pub fn update_drag(&mut self, pointer: Pos2, verdict: Option<DropVerdict>) {
        if let Some(drag) = self.drag.as_mut() {
            drag.pointer = pointer;
            drag.verdict = verdict;
        }
    }

    /// Cancels the drag: nothing moves.
    pub fn cancel_drag(&mut self) {
        if let Some(drag) = self.drag.as_mut() {
            drag.cancelled = true;
            drag.verdict = None;
        }
        self.autoscroll = 0.0;
    }

    /// Ends the drag. When the pointer was released over a valid target, the
    /// move is queued; a drop onto the entry itself or one of its descendants
    /// is refused with a message and nothing is written.
    pub fn finish_drag(&mut self, env: &OpsEnv, released_inside: bool) {
        self.autoscroll = 0.0;
        let Some(drag) = self.drag.take() else {
            return;
        };
        if drag.cancelled || !released_inside {
            return;
        }
        match drag.verdict {
            Some(DropVerdict::Target(destination)) => {
                // What the folder already holds stays where it is.
                let moving: Vec<PathBuf> = drag
                    .sources
                    .into_iter()
                    .map(|(path, _)| path)
                    .filter(|path| path.parent() != Some(destination.as_path()))
                    .collect();
                self.submit_moves(env, &moving, &destination);
            }
            Some(DropVerdict::NotAllowed) if drag.sources.len() > 1 => {
                self.notice = Some(format!(
                    "Could not move {}: {}.",
                    drag.name,
                    reason_text(&FileOpError::MoveIntoSelf)
                ));
            }
            Some(DropVerdict::NotAllowed) => {
                self.notice = Some(format!(
                    "Could not move \"{}\": {}.",
                    sanitize_display(&drag.name, 80),
                    move_into_self_text(drag.kind)
                ));
            }
            Some(DropVerdict::NoOp | DropVerdict::OntoItself) | None => {}
        }
    }

    /// [`Self::finish_drag`] for a remote workspace, which has no environment
    /// to hand.
    pub fn finish_drag_remote(&mut self, released_inside: bool) {
        if let Some(env) = OpsEnv::for_remote() {
            self.finish_drag(&env, released_inside);
        }
    }

    // ── Results ─────────────────────────────────────────────────────────────

    /// Applies the results the worker has finished. Results for another root
    /// generation are dropped.
    pub fn poll(&mut self, env: Option<&OpsEnv>) {
        while let Ok(finished) = self.worker.results.try_recv() {
            let Some(env) = env else {
                continue;
            };
            if !GenerationGate::new(env.generation).accepts(finished.generation) {
                continue;
            }
            self.apply(env, finished);
        }
        // A Trash question that is not answered in time is an unknown Trash:
        // the confirmation then asks the Trash question and settles it by
        // trying.
        let timed_out = env.and_then(|env| {
            let dialog = self.dialog.as_ref()?;
            let started = dialog.probe_started?;
            let late =
                dialog.stage == DeleteStage::Probing && started.elapsed() >= self.probe_timeout;
            late.then_some(())?;
            Some((env.clone(), dialog.token?))
        });
        if let Some((env, token)) = timed_out {
            self.finish_usability(&env, token, TrashUsability::Unknown);
        }
    }

    fn apply(&mut self, env: &OpsEnv, finished: Finished) {
        let Finished {
            token,
            work,
            outcome,
            pause,
            ..
        } = finished;
        self.pauses.extend(pause);
        match outcome {
            Outcome::Op(outcome) => match work {
                Work::Create { folder, name, .. } => {
                    self.finish_inline(token, outcome.result, &name, &folder);
                }
                Work::Rename { entry, name } => {
                    let folder = entry.parent().map(Path::to_path_buf).unwrap_or_default();
                    self.finish_inline(token, outcome.result, &name, &folder);
                }
                Work::Move { entry, destination } => {
                    self.finish_move(Some(env), token, &entry, &destination, outcome.result);
                }
                _ => {}
            },
            Outcome::Trash(outcome, unavailable) => {
                self.finish_trash(env, token, outcome.result, unavailable);
            }
            Outcome::Recoverability(recoverability) => {
                self.finish_determination(Some(env), token, recoverability)
            }
            Outcome::Usability(usability) => self.finish_usability(env, token, usability),
            Outcome::Permanent(outcome) => {
                if let Ok(result) = outcome.accept(GenerationGate::new(env.generation)) {
                    self.finish_permanent(Some(env), token, result);
                }
            }
            Outcome::NoLongerRecoverable => self.finish_no_longer_recoverable(Some(env), token),
            Outcome::Count(items) => {
                if let Work::Count { entries } = &work {
                    if let Some(dialog) = self.dialog.as_mut() {
                        if &dialog.folders() == entries {
                            dialog.items = items;
                        }
                    }
                }
            }
        }
    }

    fn finish_move(
        &mut self,
        env: Option<&OpsEnv>,
        token: u64,
        entry: &Path,
        destination: &Path,
        result: Result<FileOpDone, FileOpError>,
    ) {
        let queued = self.move_token == Some(token);
        match result {
            Ok(done) => self.effect_of(done),
            Err(error) => {
                let text = format!(
                    "Could not move \"{}\" into \"{}\": {}.",
                    display_name(entry),
                    display_name(destination),
                    reason_text(&error)
                );
                if queued {
                    self.move_failures.push(text);
                } else {
                    self.notice = Some(text);
                }
            }
        }
        if queued {
            self.move_token = None;
            self.pump_moves(env);
        }
    }

    /// The repeated determination was no longer recoverable: the entry was not
    /// removed, and the permanent confirmation for it and what follows it takes
    /// the dialog's place.
    fn finish_no_longer_recoverable(&mut self, env: Option<&OpsEnv>, token: u64) {
        if let Some(dialog) = self.live_dialog(token) {
            let rest = dialog.entries.split_off(dialog.cursor);
            dialog.narrow_to(rest);
            dialog.stage = DeleteStage::Permanent;
            let failures = std::mem::take(&mut dialog.failures);
            self.tell_failures(failures);
        } else if let Some(running) = self.running_delete(token) {
            if let Some(entry) = running.current() {
                let text = format!(
                    "\"{}\" changed and was not deleted. Delete it again to confirm.",
                    display_name(&entry.path)
                );
                running.failures.push(text);
            }
            self.advance_delete(env, token);
        }
    }

    fn finish_inline(
        &mut self,
        token: u64,
        result: Result<FileOpDone, FileOpError>,
        name: &str,
        folder: &Path,
    ) {
        if self.inline.as_ref().and_then(|field| field.token) != Some(token) {
            // The field was closed while the operation ran; its result still
            // belongs to the tree.
            if let Ok(done) = result {
                self.effect_of(done);
            }
            return;
        }
        match result {
            Ok(done) => {
                self.inline = None;
                self.restore_tree_focus = true;
                self.effect_of(done);
            }
            Err(error @ (FileOpError::InvalidName(_) | FileOpError::NameTaken { .. })) => {
                if let Some(field) = self.inline.as_mut() {
                    field.token = None;
                    field.error = Some(reason_text(&error));
                    field.focus_pending = true;
                }
            }
            Err(error) => {
                let is_rename = matches!(
                    self.inline.as_ref().map(|field| &field.kind),
                    Some(InlineKind::Rename { .. })
                );
                self.inline = None;
                self.restore_tree_focus = true;
                let name = sanitize_display(name, 80);
                let folder = display_name(folder);
                self.notice = Some(if is_rename {
                    format!("Could not rename to \"{name}\": {}.", reason_text(&error))
                } else {
                    format!(
                        "Could not create \"{name}\" in \"{folder}\": {}.",
                        reason_text(&error)
                    )
                });
            }
        }
    }

    fn effect_of(&mut self, done: FileOpDone) {
        match done {
            FileOpDone::Created { path, kind } => {
                self.effects.push_back(TreeEffect::Created { path, kind });
            }
            FileOpDone::Moved { from, to, .. } => {
                self.remap_marks(&from, &to);
                self.effects.push_back(TreeEffect::Moved { from, to });
            }
            FileOpDone::Trashed { .. } | FileOpDone::NoChange => {}
        }
    }

    /// The delete dialog, when `token` is the job it waits for.
    fn live_dialog(&mut self, token: u64) -> Option<&mut DeleteDialog> {
        self.dialog
            .as_mut()
            .filter(|dialog| dialog.token == Some(token))
    }

    /// The answer to whether the Trash can take the entry: a usable Trash, or
    /// one that cannot be told apart from it, asks the Trash question first
    /// (and handles a Trash found unavailable after the confirmation); a
    /// location with no Trash goes straight to what git can restore.
    fn finish_usability(&mut self, env: &OpsEnv, token: u64, usability: TrashUsability) {
        let Some(dialog) = self.live_dialog(token) else {
            return;
        };
        dialog.token = None;
        dialog.probe_started = None;
        if usability != TrashUsability::Unavailable {
            // One that the Trash can take: one that it cannot is found after
            // the confirmation.
            dialog.cursor = 0;
            dialog.stage = DeleteStage::Trash;
        } else if dialog.cursor + 1 < dialog.entries.len() {
            dialog.cursor += 1;
            self.probe_current(env);
        } else {
            self.start_determination(Some(env));
        }
    }

    /// The confirmed delete whose job is `token`, its dialog open or dismissed.
    fn running_delete(&mut self, token: u64) -> Option<&mut DeleteDialog> {
        self.dialog
            .iter_mut()
            .chain(self.background.iter_mut())
            .find(|running| running.token == Some(token))
    }

    /// The current entry of a confirmed delete is done with: the next one is
    /// started, or the delete ends and says what went wrong.
    fn advance_delete(&mut self, env: Option<&OpsEnv>, token: u64) {
        let next = self.next_token();
        let Some(running) = self.running_delete(token) else {
            return;
        };
        running.cursor += 1;
        let batch = running.batch;
        if let Some(work) = running.work() {
            running.token = Some(next);
            if self.submit_as(env, next, work, batch) {
                return;
            }
            // The queue is busy, and the notice says so: the rest stays.
            self.end_delete(next);
            return;
        }
        if running.left.is_empty() {
            self.end_delete(token);
            return;
        }
        // Nothing was removed of what the Trash could not take: ask what can be
        // restored, then show the confirmation that matches a permanent
        // deletion.
        let left = std::mem::take(&mut running.left);
        if self.live_dialog(token).is_some() {
            let failures = self.dialog.as_mut().map(|dialog| {
                dialog.narrow_to(left);
                std::mem::take(&mut dialog.failures)
            });
            self.tell_failures(failures.unwrap_or_default());
            self.start_determination(env);
        } else {
            running_failures(self.running_delete(token), &left);
            self.end_delete(token);
        }
    }

    /// Ends a confirmed delete, with a notice when something went wrong.
    fn end_delete(&mut self, token: u64) {
        let ended = if self.live_dialog(token).is_some() {
            self.restore_tree_focus = true;
            self.dialog.take()
        } else {
            self.background
                .iter()
                .position(|running| running.token == Some(token))
                .map(|at| self.background.remove(at))
        };
        if let Some(ended) = ended {
            self.tell_failures(ended.failures);
        }
    }

    /// Records why the current entry of a confirmed delete was not removed.
    fn delete_failed(&mut self, token: u64, error: &FileOpError) {
        if let Some(running) = self.running_delete(token) {
            if let Some(entry) = running.current() {
                let text = format!(
                    "Could not delete \"{}\": {}.",
                    display_name(&entry.path),
                    reason_text(error)
                );
                running.failures.push(text);
            }
        }
    }

    fn finish_trash(
        &mut self,
        env: &OpsEnv,
        token: u64,
        result: Result<FileOpDone, FileOpError>,
        unavailable: bool,
    ) {
        let Some(running) = self.running_delete(token) else {
            return;
        };
        match result {
            Ok(FileOpDone::Trashed { path }) => {
                self.forget_marks(&path);
                self.effects.push_back(TreeEffect::Deleted { path });
            }
            Ok(_) => {}
            Err(FileOpError::Trash { .. }) if unavailable => {
                let entry = running.current().cloned();
                running.left.extend(entry);
            }
            Err(error) => self.delete_failed(token, &error),
        }
        self.advance_delete(Some(env), token);
    }

    fn finish_determination(
        &mut self,
        env: Option<&OpsEnv>,
        token: u64,
        recoverability: Recoverability,
    ) {
        let Some(dialog) = self.live_dialog(token) else {
            return;
        };
        dialog.token = None;
        if recoverability != Recoverability::Recoverable {
            // One that cannot be restored decides for all.
            dialog.cursor = 0;
            dialog.stage = DeleteStage::Permanent;
        } else if dialog.cursor + 1 < dialog.entries.len() {
            dialog.cursor += 1;
            self.determine_current(env);
        } else {
            dialog.cursor = 0;
            dialog.stage = DeleteStage::Ordinary;
        }
    }

    fn finish_permanent(
        &mut self,
        env: Option<&OpsEnv>,
        token: u64,
        result: Result<made_explorer::permanent_delete::Removed, PermanentDeleteError>,
    ) {
        let Some(running) = self.running_delete(token) else {
            return;
        };
        match result {
            Ok(removed) => {
                self.forget_marks(&removed.path);
                self.effects
                    .push_back(TreeEffect::Deleted { path: removed.path });
            }
            Err(PermanentDeleteError::Partial(partial)) => {
                running.failures.push(partial_text(&partial));
                self.effects
                    .push_back(TreeEffect::PartiallyDeleted { path: partial.path });
            }
            Err(PermanentDeleteError::Refused(error)) => self.delete_failed(token, &error),
        }
        self.advance_delete(env, token);
    }

    fn next_token(&mut self) -> u64 {
        self.next_token += 1;
        self.next_token
    }

    /// Hands `work` to the worker. Whether the Trash can take an entry is asked
    /// on a thread of its own: the platform may wait on a network volume, and
    /// file operations must not wait behind it. Returns `false`, with a
    /// notice, when the queue is full; the state of the caller is unchanged.
    fn submit(&mut self, env: Option<&OpsEnv>, token: u64, work: Work) -> bool {
        self.submit_as(env, token, work, false)
    }

    /// [`Self::submit`], saying whether `work` is one of several confirmed
    /// together.
    fn submit_as(&mut self, env: Option<&OpsEnv>, token: u64, work: Work, batch: bool) -> bool {
        if self.remote {
            return self.submit_remote(token, work, batch);
        }
        let Some(env) = env else {
            return false;
        };
        if env.is_remote() {
            // The placeholder of a remote explorer is never a local root.
            self.notice = Some("That file operation is not available here.".to_owned());
            return false;
        }
        let is_probe = matches!(work, Work::Probe { .. });
        let job = Job {
            token,
            env: env.clone(),
            rules: self.rules,
            work,
            probe: Arc::clone(&self.probe),
            trash: Arc::clone(&self.trash),
            usability: Arc::clone(&self.usability),
        };
        if is_probe {
            let results = self.worker.results_tx.clone();
            let spawned = thread::Builder::new()
                .name("made-trash-probe".to_owned())
                .spawn(move || {
                    let _ = results.send(run(job));
                });
            return spawned.is_ok();
        }
        if self.worker.jobs.try_send(job).is_err() {
            self.notice =
                Some("The file operation queue is busy; try again in a moment.".to_owned());
            return false;
        }
        true
    }

    /// Queues `work` for the server. There is no Trash and no item count on a
    /// remote workspace: those are not asked.
    fn submit_remote(&mut self, token: u64, work: Work, batch: bool) -> bool {
        let op = match &work {
            Work::Create { folder, name, kind } => RemoteOp::Create {
                folder: folder.clone(),
                name: name.clone(),
                directory: *kind == EntryKind::Directory,
            },
            Work::Rename { entry, name } => RemoteOp::Rename {
                entry: entry.clone(),
                name: name.clone(),
            },
            Work::Move { entry, destination } => RemoteOp::Move {
                entry: entry.clone(),
                destination: destination.clone(),
            },
            Work::Determine { entry } => RemoteOp::Determine {
                entry: entry.clone(),
            },
            Work::DeletePermanently { entry, recheck } => RemoteOp::Delete {
                entry: entry.clone(),
                recheck: *recheck,
            },
            Work::Count { .. } => return true,
            Work::Trash { .. } | Work::Probe { .. } => return false,
        };
        if self.remote_jobs.len() >= 32 {
            self.notice =
                Some("The file operation queue is busy; try again in a moment.".to_owned());
            return false;
        }
        self.remote_work.insert(token, work);
        self.remote_jobs.push(RemoteJob { token, op, batch });
        true
    }

    /// The server's answer to a create, a rename or a move.
    pub(crate) fn finish_remote_file(&mut self, token: u64, reply: FileOpReply) {
        let Some(work) = self.remote_work.remove(&token) else {
            return;
        };
        let hint = match &work {
            Work::Create { folder, .. } => folder.clone(),
            Work::Rename { entry, .. } | Work::Move { entry, .. } => entry.clone(),
            _ => return,
        };
        let name = match &work {
            Work::Create { name, .. } | Work::Rename { name, .. } => name.clone(),
            _ => file_name(&hint),
        };
        let result = match reply {
            FileOpReply::Done { done } => Ok(match done {
                FileOpWire::Created { path, directory } => FileOpDone::Created {
                    path: remote_display_path(&path),
                    kind: if directory {
                        EntryKind::Directory
                    } else {
                        EntryKind::File
                    },
                },
                FileOpWire::Moved {
                    from,
                    to,
                    directory,
                } => FileOpDone::Moved {
                    from: remote_display_path(&from),
                    to: remote_display_path(&to),
                    kind: if directory {
                        EntryKind::Directory
                    } else {
                        EntryKind::File
                    },
                },
                FileOpWire::NoChange => FileOpDone::NoChange,
            }),
            FileOpReply::Failed { reason } => Err(remote_failure(reason, &hint, &name)),
        };
        self.apply_file_result(token, work, result);
    }

    fn apply_file_result(
        &mut self,
        token: u64,
        work: Work,
        result: Result<FileOpDone, FileOpError>,
    ) {
        match work {
            Work::Create { folder, name, .. } => self.finish_inline(token, result, &name, &folder),
            Work::Rename { entry, name } => {
                let folder = entry.parent().map(Path::to_path_buf).unwrap_or_default();
                self.finish_inline(token, result, &name, &folder);
            }
            Work::Move { entry, destination } => {
                self.finish_move(None, token, &entry, &destination, result);
            }
            _ => {}
        }
    }

    /// The server's answer to the recoverability determination.
    pub(crate) fn finish_remote_check(&mut self, token: u64, recoverable: bool) {
        self.remote_work.remove(&token);
        self.finish_determination(
            None,
            token,
            if recoverable {
                Recoverability::Recoverable
            } else {
                Recoverability::NotRecoverable
            },
        );
    }

    /// The server's answer to a permanent delete.
    pub(crate) fn finish_remote_delete(&mut self, token: u64, outcome: DeleteWire) {
        let Some(Work::DeletePermanently { entry, .. }) = self.remote_work.remove(&token) else {
            return;
        };
        match outcome {
            DeleteWire::Removed { path, removed } => self.finish_permanent(
                None,
                token,
                Ok(made_explorer::permanent_delete::Removed {
                    path: remote_display_path(&path),
                    removed: usize::try_from(removed).unwrap_or(usize::MAX),
                }),
            ),
            DeleteWire::NoLongerRecoverable => self.finish_no_longer_recoverable(None, token),
            DeleteWire::Refused { reason } => self.finish_permanent(
                None,
                token,
                Err(PermanentDeleteError::Refused(remote_failure(
                    reason,
                    &entry,
                    &file_name(&entry),
                ))),
            ),
            DeleteWire::Partial { removed, failures } => self.finish_permanent(
                None,
                token,
                Err(PermanentDeleteError::Partial(
                    made_explorer::permanent_delete::PartialDelete {
                        path: entry,
                        removed: usize::try_from(removed).unwrap_or(usize::MAX),
                        failures: Vec::new(),
                        more_failures: usize::try_from(failures).unwrap_or(usize::MAX),
                    },
                )),
            ),
        }
    }

    /// An operation ended without an answer: the connection was lost, the
    /// server did not answer in time, or it refused. Nothing is sent again.
    /// A determination that fails is the cautious answer: not recoverable.
    pub(crate) fn finish_remote_failed(&mut self, token: u64, reason: &str) {
        let Some(work) = self.remote_work.remove(&token) else {
            return;
        };
        let failure = |entry: &Path| FileOpError::Io {
            path: entry.to_path_buf(),
            source: std::io::Error::other(reason.to_owned()),
        };
        match work {
            Work::Determine { .. } => {
                self.finish_determination(None, token, Recoverability::NotRecoverable);
            }
            Work::DeletePermanently { entry, .. } => {
                let error = PermanentDeleteError::Refused(failure(&entry));
                self.finish_permanent(None, token, Err(error));
            }
            Work::Create { ref folder, .. } => {
                let error = failure(folder);
                self.apply_file_result(token, work, Err(error));
            }
            Work::Rename { ref entry, .. } | Work::Move { ref entry, .. } => {
                let error = failure(entry);
                self.apply_file_result(token, work, Err(error));
            }
            Work::Trash { .. } | Work::Probe { .. } | Work::Count { .. } => {}
        }
    }

    /// Asks what git can restore of the dialog's entries, one after the other.
    fn start_determination(&mut self, env: Option<&OpsEnv>) {
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.cursor = 0;
            dialog.stage = DeleteStage::Determining;
        }
        self.determine_current(env);
    }

    /// Asks what git can restore of the dialog's current entry; when the
    /// question cannot be queued the answer is the cautious one.
    fn determine_current(&mut self, env: Option<&OpsEnv>) {
        let token = self.next_token();
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        let Some(entry) = dialog.current().map(|entry| entry.path.clone()) else {
            return;
        };
        dialog.token = Some(token);
        if !self.submit(env, token, Work::Determine { entry }) {
            self.finish_determination(env, token, Recoverability::NotRecoverable);
        }
    }
}

/// Records that the Trash could not take the entries of a dismissed delete.
fn running_failures(running: Option<&mut DeleteDialog>, left: &[DeleteEntry]) {
    if let Some(running) = running {
        running.failures.extend(left.iter().map(|entry| {
            format!(
                "\"{}\" was not deleted: nothing was removed because there is no usable Trash here.",
                display_name(&entry.path)
            )
        }));
    }
}

/// What a deletion that failed partway says: part of the entry remains.
fn partial_text(partial: &made_explorer::permanent_delete::PartialDelete) -> String {
    format!(
        "Part of \"{}\" remains: {}.",
        display_name(&partial.path),
        partial.failures.first().map_or_else(
            || "some of it could not be removed".to_owned(),
            |failure| io_reason(&failure.source),
        )
    )
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// What the server refused, as the local error the dialogs already word.
fn remote_failure(reason: FileFailure, path: &Path, name: &str) -> FileOpError {
    let io = |kind: std::io::ErrorKind, text: &str| FileOpError::Io {
        path: path.to_path_buf(),
        source: std::io::Error::new(kind, text.to_owned()),
    };
    match reason {
        FileFailure::InvalidName => io(std::io::ErrorKind::InvalidInput, "that name is not valid"),
        FileFailure::OutsideRoot => FileOpError::OutsideRoot {
            path: path.to_path_buf(),
        },
        FileFailure::RootNotOperable => FileOpError::RootNotOperable,
        FileFailure::SourceMissing => FileOpError::SourceMissing {
            path: path.to_path_buf(),
        },
        FileFailure::NotAFolder => FileOpError::NotAFolder {
            path: path.to_path_buf(),
        },
        FileFailure::NameTaken => FileOpError::NameTaken {
            name: name.to_owned(),
        },
        FileFailure::MoveIntoSelf => FileOpError::MoveIntoSelf,
        FileFailure::CrossesFilesystem => FileOpError::CrossesFilesystem,
        FileFailure::PermissionDenied => io(std::io::ErrorKind::PermissionDenied, "denied"),
        FileFailure::ReadOnlyFilesystem => io(std::io::ErrorKind::ReadOnlyFilesystem, "read-only"),
        FileFailure::Io => io(
            std::io::ErrorKind::Other,
            "the server could not complete the operation",
        ),
    }
}

fn display_name(path: &Path) -> String {
    sanitize_display(&file_name(path), 80)
}

// ── Painting ────────────────────────────────────────────────────────────────

/// Stable id of the inline name field.
#[must_use]
pub fn inline_field_id(scope: egui::Id) -> egui::Id {
    scope.with("file-op-inline-field")
}

/// Stable id of a context menu item.
#[must_use]
pub fn menu_item_id(scope: egui::Id, item: MenuItem) -> egui::Id {
    scope.with(("file-op-menu-item", item.label()))
}

/// Stable id of a control of the delete dialog: `confirm` or `cancel`.
#[must_use]
pub fn dialog_action_id(scope: egui::Id, action: &str) -> egui::Id {
    scope.with(("file-op-dialog", action))
}

/// Stable id of the failure notice's dismiss control.
#[must_use]
pub fn notice_dismiss_id(scope: egui::Id) -> egui::Id {
    scope.with("file-op-notice-dismiss")
}

/// What the inline field asked for this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlineAction {
    None,
    Submit,
    Cancel,
}

/// What the tree needs from file operations while it paints one frame.
pub(crate) struct OpsFrame<'a> {
    pub(crate) ops: &'a mut ExplorerFileOps,
    /// The current root, or `None` while the tree has none.
    pub(crate) env: Option<&'a OpsEnv>,
    /// The visible rows, in the order the tree paints them.
    pub(crate) rows: &'a [TreeRow],
    pub(crate) root: &'a Path,
    /// Path of the open document while it has unsaved edits.
    /// Whether deleting a path would throw away unsaved edits.
    pub(crate) loses_unsaved: &'a dyn Fn(&Path) -> bool,
    /// The tree's selection, even while its row is not listed yet.
    pub(crate) selection: Option<&'a Path>,
    pub(crate) scope: egui::Id,
}

impl OpsFrame<'_> {
    /// Where the inline row for a new file or folder sits among the rows, and
    /// its depth: the first child of the target folder, once that folder is
    /// expanded, or the first row for the root.
    pub(crate) fn inline_create_slot(&self) -> Option<(usize, usize)> {
        let folder = match self.ops.inline.as_ref().map(InlineField::kind)? {
            InlineKind::NewFile { folder } | InlineKind::NewFolder { folder } => folder,
            InlineKind::Rename { .. } => return None,
        };
        if folder == self.root {
            return Some((0, 0));
        }
        let index = self
            .rows
            .iter()
            .position(|row| &row.path == folder && row.kind == EntryKind::Directory)?;
        let row = &self.rows[index];
        row.expanded.then_some((index + 1, row.depth + 1))
    }

    /// Whether the row at `index` is being renamed.
    pub(crate) fn is_renaming(&self, index: usize) -> bool {
        matches!(
            (self.ops.inline.as_ref().map(InlineField::kind), self.rows.get(index)),
            (Some(InlineKind::Rename { path, .. }), Some(row)) if path == &row.path
        )
    }

    /// The target of the row at `index`, when it can be acted on.
    fn row_target(&self, index: usize) -> Option<OpsTarget> {
        let row = self.rows.get(index)?;
        matches!(
            row.kind,
            EntryKind::File | EntryKind::Directory | EntryKind::Symlink
        )
        .then(|| OpsTarget::Row {
            path: row.path.clone(),
            kind: row.kind,
        })
    }

    /// F2 on the row at `index`.
    pub(crate) fn start_rename(&mut self, index: usize) {
        if let Some(OpsTarget::Row { path, kind }) = self.row_target(index) {
            self.ops.begin_rename(path, kind);
        }
    }

    /// The rows selected together, in tree order, when the row at `index` is
    /// one of them.
    fn marked_rows(&self, index: usize) -> Option<Vec<(PathBuf, EntryKind)>> {
        if !self.is_marked(index) {
            return None;
        }
        Some(
            self.rows
                .iter()
                .filter(|row| self.ops.is_marked(&row.path))
                .map(|row| (row.path.clone(), row.kind))
                .collect(),
        )
    }

    /// Whether the row at `index` is one of several selected rows.
    pub(crate) fn is_marked(&self, index: usize) -> bool {
        self.rows
            .get(index)
            .is_some_and(|row| self.ops.is_marked(&row.path))
    }

    /// Ends the selection of several rows once the tree's own selection is not
    /// one of them. A row that is not listed, as one whose new folder is still
    /// being read, stays selected but nothing acts on it.
    pub(crate) fn sync_marks(&mut self) {
        if self.ops.marks.is_empty() {
            return;
        }
        let led = self
            .selection
            .is_some_and(|selected| self.ops.is_marked(selected));
        if !led || self.ops.marks.len() < 2 {
            self.ops.clear_marks();
        }
    }

    /// Adds the row at `index` to the selected rows, or takes it out of them.
    /// Returns the row that is the tree's own selection then.
    pub(crate) fn toggle_mark(&mut self, index: usize) -> Option<usize> {
        let Some(OpsTarget::Row { path, .. }) = self.row_target(index) else {
            return None;
        };
        if self.ops.marks.is_empty() {
            // The single selection becomes the first of the several.
            let selected = self
                .rows
                .iter()
                .position(|row| Some(row.path.as_path()) == self.selection);
            if let Some(OpsTarget::Row { path, .. }) =
                selected.and_then(|selected| self.row_target(selected))
            {
                self.ops.marks.insert(path);
            }
        }
        let led = if self.ops.marks.remove(&path) {
            if self.ops.marks.is_empty() {
                // The only selected row stays selected.
                index
            } else {
                // The nearest row above that is still selected, else below.
                let marked = |at: &usize| self.is_marked(*at);
                (0..index)
                    .rev()
                    .find(marked)
                    .or_else(|| (index + 1..self.rows.len()).find(marked))?
            }
        } else {
            self.ops.marks.insert(path.clone());
            index
        };
        if self.ops.marks.len() < 2 {
            self.ops.marks.clear();
        }
        self.ops.mark_anchor = Some(path);
        Some(led)
    }

    /// Selects every row from where the range starts to the row at `index`,
    /// which is the tree's own selection then.
    pub(crate) fn mark_range(&mut self, index: usize) {
        let anchor = if self.ops.marks.is_empty() {
            self.selection
        } else {
            self.ops.mark_anchor.as_deref().or(self.selection)
        };
        let from = anchor
            .and_then(|anchor| self.rows.iter().position(|row| row.path == anchor))
            .unwrap_or(index);
        let marks: BTreeSet<PathBuf> = (from.min(index)..=from.max(index))
            .filter_map(|at| match self.row_target(at) {
                Some(OpsTarget::Row { path, .. }) => Some(path),
                _ => None,
            })
            .collect();
        self.ops.mark_anchor = self.rows.get(from).map(|row| row.path.clone());
        self.ops.marks = marks;
    }

    /// Delete on the row at `index`, or on every selected row when it is one of
    /// several.
    pub(crate) fn start_delete(&mut self, index: usize) {
        if let Some(rows) = self.marked_rows(index) {
            self.delete_rows(rows);
        } else if let Some(OpsTarget::Row { path, kind }) = self.row_target(index) {
            self.delete_rows(vec![(path, kind)]);
        }
    }

    fn delete_rows(&mut self, rows: Vec<(PathBuf, EntryKind)>) {
        let Some(env) = self.env else {
            return;
        };
        let loses = rows.iter().any(|(path, _)| (self.loses_unsaved)(path));
        self.ops.begin_delete_all(env, rows, loses);
    }

    /// The context menu key or Shift+F10 on the row at `index`: the menu opens
    /// under the row once it has been painted.
    pub(crate) fn start_keyboard_menu(&mut self, index: usize) {
        self.ops.keyboard_menu_row = Some(index);
    }

    /// The pointer's secondary button on the row at `index`, or on the empty
    /// area when `index` is `None`.
    pub(crate) fn open_context_menu(&mut self, index: Option<usize>, at: Pos2) {
        let target = match index {
            Some(index) => match self.marked_rows(index) {
                Some(rows) => Some(OpsTarget::Rows(rows)),
                None => {
                    self.ops.clear_marks();
                    self.row_target(index)
                }
            },
            None => Some(OpsTarget::Empty),
        };
        if let Some(target) = target {
            self.ops.open_menu(target, at);
        }
    }

    /// Follows the drag for one frame: Escape cancels it, the pointer decides
    /// what a drop would do, a pointer held at the top or bottom edge scrolls
    /// the tree, and releasing the button ends it.
    pub(crate) fn drag_frame(&mut self, ui: &Ui, tree_rect: Rect, visible: &[(usize, Rect)]) {
        self.ops.painted = true;
        let Some(drag) = self.ops.drag.as_ref() else {
            return;
        };
        let source = drag.source.clone();
        let sources = drag.sources.clone();
        if !self.rows.iter().any(|row| row.path == source) {
            // The entry is gone from the tree: nothing is being dragged.
            self.ops.drag = None;
            self.ops.autoscroll = 0.0;
            return;
        }
        let last_pointer = drag.pointer;
        let ctx = ui.ctx();
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.ops.cancel_drag();
        }
        // A pointer that left the window is outside the tree: releasing then
        // cancels.
        let latest = ctx.input(|input| input.pointer.latest_pos());
        let pointer = latest.unwrap_or(last_pointer);
        let inside = latest.is_some_and(|at| tree_rect.contains(at));
        if !self.ops.drag.as_ref().is_some_and(DragState::is_cancelled) {
            let verdict = inside.then(|| {
                let hovered = visible
                    .iter()
                    .find(|(_, rect)| rect.contains(pointer))
                    .and_then(|(index, _)| self.rows.get(*index))
                    .map(|row| (row.path.as_path(), row.kind));
                group_drop_verdict(&sources, hovered, self.root)
            });
            self.ops.update_drag(pointer, verdict);
            let dt = ctx.input(|input| input.stable_dt);
            self.ops.set_autoscroll(if inside {
                autoscroll_delta(pointer.y, tree_rect.top(), tree_rect.bottom(), dt)
            } else {
                0.0
            });
        }
        if ctx.input(|input| input.pointer.primary_down()) {
            ctx.request_repaint();
        } else if let Some(env) = self.env {
            self.ops.finish_drag(env, inside);
        } else {
            self.ops.drag = None;
        }
    }

    /// Starts a drag when the row at `index` is dragged beyond the threshold.
    ///
    /// Only the primary button drags, and only once the pointer has moved: a
    /// press held still is a click, however long it lasts.
    pub(crate) fn start_drag(&mut self, ui: &Ui, index: usize, pointer: Pos2) {
        if self.ops.blocks_tree() || self.ops.inline.is_some() || self.ops.drag.is_some() {
            return;
        }
        let moved = ui.input(|input| {
            input.pointer.primary_down()
                && input
                    .pointer
                    .press_origin()
                    .is_some_and(|origin| origin.distance(pointer) >= DRAG_THRESHOLD)
        });
        if !moved {
            return;
        }
        if let Some(OpsTarget::Row { path, kind }) = self.row_target(index) {
            match self.marked_rows(index) {
                Some(rows) => {
                    self.ops
                        .begin_drag_all(path, kind, outermost(&rows), pointer);
                }
                None => {
                    self.ops.clear_marks();
                    self.ops.begin_drag(path, kind, pointer);
                }
            }
        }
    }

    /// Opens the keyboard-requested menu under `rect`, the painted row.
    pub(crate) fn anchor_keyboard_menu(&mut self, index: usize, rect: Rect) {
        if self.ops.keyboard_menu_row == Some(index) {
            self.ops.keyboard_menu_row = None;
            self.open_context_menu(Some(index), Pos2::new(rect.left() + 28.0, rect.bottom()));
        }
    }

    /// Paints what floats over the tree: the context menu, whose chosen item is
    /// run, the delete dialog, and the name of the entry being dragged.
    pub(crate) fn overlays_ui(&mut self, ctx: &egui::Context) {
        if let Some((item, target)) = self.ops.menu_ui(ctx, self.scope) {
            self.run_menu_item(ctx, item, target);
        }
        self.ops.dialog_ui(ctx, self.scope, self.env);
        self.ops.drag_overlay_ui(ctx, self.scope);
    }

    /// Carries out the menu item the user chose.
    fn run_menu_item(&mut self, ctx: &egui::Context, item: MenuItem, target: OpsTarget) {
        match item {
            MenuItem::NewFile => {
                self.ops
                    .begin_new(target_folder(&target, self.root), EntryKind::File);
            }
            MenuItem::NewFolder => {
                self.ops
                    .begin_new(target_folder(&target, self.root), EntryKind::Directory);
            }
            MenuItem::Rename => {
                if let OpsTarget::Row { path, kind } = target {
                    self.ops.begin_rename(path, kind);
                }
            }
            MenuItem::Delete => {
                self.delete_rows(target.into_rows());
            }
            MenuItem::CopyPath => {
                if let OpsTarget::Row { path, .. } = target {
                    ctx.copy_text(self.ops.path_text(&path));
                    self.ops.restore_tree_focus = true;
                }
            }
            MenuItem::SetTerminalFolder => {
                if let OpsTarget::Row { path, .. } = target {
                    self.ops.terminal_folder = Some(path);
                }
            }
        }
    }

    /// Paints the name field in `rect`, the row of a new entry or the row being
    /// renamed, and carries out what it asked for.
    pub(crate) fn inline_row_ui(&mut self, ui: &mut Ui, rect: Rect, depth: usize) {
        let action = paint_inline_field(ui, rect, depth, self.ops, self.scope);
        match action {
            InlineAction::None => {}
            InlineAction::Cancel => self.ops.cancel_inline(),
            InlineAction::Submit => {
                if let Some(env) = self.env {
                    self.ops.submit_inline(env);
                }
            }
        }
    }
}

impl ExplorerFileOps {
    /// The path of a row as text for the clipboard: on a server, the server's
    /// own path rather than its display path.
    fn path_text(&self, path: &Path) -> String {
        let remote = self.remote.then(|| remote_from_display(path)).flatten();
        let text = remote.map_or_else(
            || path.display().to_string(),
            |path| remote_marked_text(&path),
        );
        sanitize_display(&text, 4096)
    }

    /// Paints the context menu and returns the item chosen from it, with what
    /// it was opened on.
    pub(crate) fn menu_ui(
        &mut self,
        ctx: &egui::Context,
        scope: egui::Id,
    ) -> Option<(MenuItem, OpsTarget)> {
        let menu = self.menu.as_mut()?;
        let items = menu.items();
        let count = items.len();
        let mut chosen = None;
        let mut close = false;
        // The arrows move between the items here, in order and wrapping, not
        // by the position of the nearest widget.
        for item in items {
            ctx.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    menu_item_id(scope, *item),
                    egui::EventFilter {
                        tab: false,
                        horizontal_arrows: false,
                        vertical_arrows: true,
                        escape: false,
                    },
                );
            });
        }
        if let Some(index) = items
            .iter()
            .position(|item| ctx.memory(|memory| memory.has_focus(menu_item_id(scope, *item))))
        {
            menu.focus = index;
        }
        ctx.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                close = true;
            }
            for (key, step) in [
                (egui::Key::ArrowDown, 1_usize),
                (egui::Key::ArrowUp, count - 1),
            ] {
                if input.consume_key(egui::Modifiers::NONE, key) {
                    menu.focus = (menu.focus + step) % count;
                    menu.focus_pending = true;
                }
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Home) {
                menu.focus = 0;
                menu.focus_pending = true;
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::End) {
                menu.focus = count - 1;
                menu.focus_pending = true;
            }
        });
        // The pointer selects an item by moving over it, a key by stepping to
        // it: whichever was used last. A pointer that rests there does not.
        let pointed = ctx.input(|input| {
            input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::PointerMoved(_)))
                .then(|| input.pointer.latest_pos())
                .flatten()
        });
        if let Some(index) = pointed.and_then(|at| {
            items.iter().position(|item| {
                ctx.read_response(menu_item_id(scope, *item))
                    .is_some_and(|response| response.rect.contains(at))
            })
        }) {
            if menu.focus != index {
                menu.focus = index;
                menu.focus_pending = true;
            }
        }
        // The area may be laid out invisibly first and painted again in the same
        // frame, so the focus is asked for until it has landed.
        let focus_pending = menu.focus_pending;
        let focus = menu.focus;
        let unavailable = self.unavailable;
        let frame_nr = ctx.cumulative_frame_nr();
        let opened_frame = *menu.opened_frame.get_or_insert(frame_nr);
        let area = egui::Area::new(scope.with("file-op-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(menu.at)
            .constrain(true)
            .show(ctx, |ui| {
                theme::floating_frame()
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_width(176.0);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for (index, item) in items.iter().enumerate() {
                            let id = menu_item_id(scope, *item);
                            if focus_pending && index == focus {
                                ui.memory_mut(|memory| memory.request_focus(id));
                            }
                            let enabled = unavailable.is_none() || item.is_read_only();
                            if menu_item_ui(ui, id, *item, enabled, index == focus) {
                                chosen = Some(*item);
                            }
                        }
                        if let Some(reason) = unavailable {
                            ui.add_space(2.0);
                            ui.label(RichText::new(reason).size(11.0).color(theme::TEXT_TERTIARY));
                        }
                    });
            });
        if let Some(menu) = self.menu.as_mut() {
            if focus_pending
                && items.get(focus).is_some_and(|item| {
                    ctx.memory(|memory| memory.has_focus(menu_item_id(scope, *item)))
                })
            {
                menu.focus_pending = false;
            }
            // A press outside the menu, other than the one that opened it,
            // closes it and still reaches whatever is under the pointer.
            let outside = ctx.input(|input| {
                input.pointer.any_pressed()
                    && input
                        .pointer
                        .interact_pos()
                        .is_some_and(|pos| !area.response.rect.contains(pos))
            });
            if outside && frame_nr > opened_frame {
                close = true;
            }
        }
        if let Some(item) = chosen {
            return self.menu.take().map(|menu| (item, menu.target));
        }
        if close {
            self.close_menu();
        }
        None
    }

    /// Paints the delete confirmation and carries out the answer.
    pub(crate) fn dialog_ui(&mut self, ctx: &egui::Context, scope: egui::Id, env: Option<&OpsEnv>) {
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        let text = dialog.text();
        let stage = dialog.stage;
        let offered = text.confirm.is_some();
        let arming = &mut dialog.arming;
        // The focus is placed again whenever the dialog changes what it offers.
        let refocus = dialog.focused_for != Some(stage);
        let ids = [
            dialog_action_id(scope, "confirm"),
            dialog_action_id(scope, "cancel"),
        ];
        let mut confirm = false;
        let mut cancel = false;
        let modal = egui::Modal::new(scope.with("file-op-dialog-modal"))
            .frame(theme::floating_frame())
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(
                    RichText::new(&text.title)
                        .font(FontId::proportional(13.5))
                        .color(theme::TEXT_PRIMARY),
                );
                for line in &text.lines {
                    ui.add(egui::Label::new(theme::micro(line.clone())).wrap());
                }
                // The spinner's place is kept when it goes, so nothing below moves.
                let (spinner, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), Sense::hover());
                if matches!(
                    stage,
                    DeleteStage::Probing | DeleteStage::Determining | DeleteStage::Working
                ) {
                    ui.put(
                        spinner,
                        egui::Spinner::new().size(12.0).color(theme::ACCENT),
                    );
                }
                // The keyboard stays in the dialog. A permanent deletion starts on
                // Cancel; the others on the action they offer.
                let initial = match (stage, text.confirm) {
                    (DeleteStage::Permanent, _) | (_, None) => ids[1],
                    _ => ids[0],
                };
                if refocus
                    || !ids
                        .iter()
                        .any(|id| ctx.memory(|memory| memory.has_focus(*id)))
                {
                    ctx.memory_mut(|memory| memory.request_focus(initial));
                }
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |row| {
                    row.spacing_mut().item_spacing.x = 8.0;
                    // The delete action has one place, as wide as the widest
                    // of them and empty while none is offered, and fills it,
                    // so that `Cancel` sits right beside it, never moves, and
                    // nothing appears under a pointer that was on it.
                    let width = delete_action_width(row);
                    let (slot, _) =
                        row.allocate_exact_size(egui::vec2(width, 26.0), Sense::hover());
                    let acts = arming.paint(row, &(&text.title, &text.lines), slot, offered);
                    if let Some(label) = text.confirm {
                        let mut place = row.new_child(
                            UiBuilder::new()
                                .max_rect(slot)
                                .layout(egui::Layout::right_to_left(Align::Center)),
                        );
                        let action = if stage == DeleteStage::Permanent {
                            theme::secondary_action_sized(
                                &mut place,
                                ids[0],
                                label,
                                width,
                                26.0,
                                acts,
                                theme::BG_CARD,
                            )
                        } else {
                            theme::primary_action_sized(
                                &mut place,
                                ids[0],
                                label,
                                width,
                                26.0,
                                acts,
                                theme::BG_CARD,
                            )
                        };
                        confirm = arming.confirms(&action.response);
                    }
                    // While a delete runs the dialog can still be closed; the
                    // delete goes on and its result is a notice.
                    let label = if stage == DeleteStage::Working {
                        "Close"
                    } else {
                        "Cancel"
                    };
                    let action =
                        theme::secondary_action(row, ids[1], label, 26.0, true, theme::BG_CARD);
                    cancel = fresh_press(&action.response).is_some();
                });
            });
        if modal.should_close() {
            cancel = true;
        }
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.focused_for = Some(stage);
        }
        if confirm {
            if let Some(env) = env {
                self.confirm_delete(env);
            }
        } else if cancel {
            self.cancel_delete();
        }
    }

    /// Paints the failure notice at the top of the explorer card body. Returns
    /// `true` when the user dismissed it.
    pub(crate) fn notice_ui(&mut self, ui: &mut Ui, scope: egui::Id) -> bool {
        let Some(text) = self.notice.clone() else {
            return false;
        };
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
        let mut dismissed = false;
        let mut right = ui.new_child(
            UiBuilder::new()
                .max_rect(rect.shrink2(egui::vec2(4.0, 0.0)))
                .layout(egui::Layout::right_to_left(Align::Center)),
        );
        let action = theme::ghost_action(
            &mut right,
            notice_dismiss_id(scope),
            "Dismiss",
            false,
            ROW_HEIGHT,
            theme::ERROR_TINT,
        );
        action.response.on_hover_text("Dismiss this notice");
        if action.activated {
            dismissed = true;
        }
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
            &text,
            FontId::proportional(10.5),
            theme::ERROR,
            left.width(),
        );
        ui.interact(left, scope.with("file-op-notice"), Sense::hover())
            .on_hover_text(text);
        ui.add_space(4.0);
        if dismissed {
            self.dismiss_notice();
        }
        dismissed
    }

    /// The name of the entry being dragged, near the pointer, and the cursor
    /// that says whether a drop here is allowed.
    pub(crate) fn drag_overlay_ui(&self, ctx: &egui::Context, scope: egui::Id) {
        let Some(drag) = self.drag.as_ref().filter(|drag| !drag.cancelled) else {
            return;
        };
        match drag.verdict {
            Some(DropVerdict::NotAllowed | DropVerdict::OntoItself) => {
                ctx.set_cursor_icon(egui::CursorIcon::NotAllowed);
            }
            Some(DropVerdict::Target(_)) => ctx.set_cursor_icon(egui::CursorIcon::Grabbing),
            Some(DropVerdict::NoOp) | None => {}
        }
        egui::Area::new(scope.with("file-op-drag-name"))
            .order(egui::Order::Tooltip)
            .fixed_pos(drag.pointer + egui::vec2(14.0, 14.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::BG_ELEVATED)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(sanitize_display(&drag.name, 80))
                                    .font(FontId::proportional(12.0))
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .wrap_mode(egui::TextWrapMode::Extend),
                        );
                    });
            });
    }

    /// Records the tree's scroll offset and returns the offset the tree should
    /// scroll to while a drag is held at its edge.
    pub(crate) fn scroll_target(&mut self, current: f32) -> Option<f32> {
        self.scroll_offset = current;
        (self.drag.is_some() && self.autoscroll != 0.0)
            .then(|| (current + self.autoscroll).max(0.0))
    }

    /// Asks for the scroll the held drag needs on the next frame.
    pub(crate) fn set_autoscroll(&mut self, delta: f32) {
        self.autoscroll = delta;
    }
}

/// How far a held drag scrolls the tree this frame: up near the top edge, down
/// near the bottom edge, nothing elsewhere.
pub(crate) fn autoscroll_delta(pointer_y: f32, top: f32, bottom: f32, dt: f32) -> f32 {
    if pointer_y < top + AUTOSCROLL_EDGE {
        -AUTOSCROLL_SPEED * dt
    } else if pointer_y > bottom - AUTOSCROLL_EDGE {
        AUTOSCROLL_SPEED * dt
    } else {
        0.0
    }
}

/// One context menu row: a full-width target with the label and its shortcut
/// hint. The selected item, by pointer or by keyboard, has the hover fill of the
/// tree rows.
fn menu_item_ui(ui: &mut Ui, id: egui::Id, item: MenuItem, enabled: bool, selected: bool) -> bool {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
    let response = ui.interact(rect, id, Sense::click());
    if selected {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), theme::BG_HOVER);
    }
    if response.hovered() && enabled {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let color = if !enabled {
        theme::TEXT_TERTIARY
    } else if selected {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    ui.painter().text(
        egui::pos2(rect.left() + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        item.label(),
        FontId::proportional(12.5),
        color,
    );
    if !item.hint().is_empty() {
        ui.painter().text(
            egui::pos2(rect.right() - 8.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            item.hint(),
            FontId::proportional(11.0),
            theme::TEXT_TERTIARY,
        );
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MenuItem, enabled, item.label()));
    let keyboard = response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    enabled && (response.clicked() || keyboard)
}

/// Paints the inline name field in the row at `rect` and reads what the user
/// did with it.
fn paint_inline_field(
    ui: &mut Ui,
    rect: Rect,
    depth: usize,
    ops: &mut ExplorerFileOps,
    scope: egui::Id,
) -> InlineAction {
    let Some(field) = ops.inline.as_mut() else {
        return InlineAction::None;
    };
    let id = inline_field_id(scope);
    let ctx = ui.ctx().clone();
    let row_rect = rect.shrink2(egui::vec2(4.0, 0.0));
    ui.painter()
        .rect_filled(row_rect, CornerRadius::same(6), theme::BG_SELECTED);

    // The icon slot is the one of the other rows, and shows the icon the typed
    // name resolves to.
    let slot_center = egui::pos2(
        rect.left() + 8.0 + depth as f32 * 14.0 + 8.0,
        rect.center().y,
    );
    if let Some(icon) = field.icon() {
        crate::explorer_view::paint_entry_icon(ui, slot_center, icon);
    }

    let text_left = rect.left() + 28.0 + depth as f32 * 14.0;
    let field_rect = Rect::from_min_max(
        egui::pos2(text_left, rect.center().y - 10.0),
        egui::pos2(
            (rect.right() - 8.0).max(text_left + 24.0),
            rect.center().y + 10.0,
        ),
    );
    let stroke = if field.error.is_some() {
        Stroke::new(1.0, theme::ERROR)
    } else {
        Stroke::new(1.0, theme::BORDER_CONTROL)
    };
    ui.painter().rect(
        field_rect.expand2(egui::vec2(3.0, 0.0)),
        CornerRadius::same(4),
        theme::BG_DEEP,
        stroke,
        StrokeKind::Inside,
    );

    if field.focus_pending {
        ui.memory_mut(|memory| memory.request_focus(id));
    }
    if let Some(selected) = field.preselect.take() {
        let mut state = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(selected),
            )));
        state.store(&ctx, id);
    }
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(field_rect)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    // The field is the row's height, not a button's.
    child.spacing_mut().interact_size = egui::vec2(10.0, 18.0);
    let mut text = field.text.clone();
    let response = child.add(
        egui::TextEdit::singleline(&mut text)
            .id(id)
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::ZERO)
            .font(FontId::proportional(12.5))
            .text_color(theme::TEXT_PRIMARY)
            .desired_width(field_rect.width()),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Name"));
    if text != field.text {
        field.text = text;
        field.error = None;
    }
    if response.has_focus() {
        field.had_focus = true;
        field.focus_pending = false;
    }

    let enter = ctx.input(|input| input.key_pressed(egui::Key::Enter));
    let escape = response.has_focus()
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let action = if escape {
        InlineAction::Cancel
    } else if response.lost_focus() && enter {
        InlineAction::Submit
    } else if response.lost_focus() && field.had_focus && field.token.is_none() {
        // Focus moved away without Enter: cancel, writing nothing.
        InlineAction::Cancel
    } else {
        InlineAction::None
    };
    if let Some(error) = field.error.clone() {
        egui::Area::new(scope.with("file-op-inline-error"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(text_left, rect.bottom() + 2.0))
            .interactable(false)
            .show(&ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::ERROR_TINT)
                    .stroke(Stroke::new(1.0, theme::ERROR))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(sanitize_display(&error, 200))
                                    .font(FontId::proportional(11.0))
                                    .color(theme::ERROR),
                            )
                            .wrap_mode(egui::TextWrapMode::Extend),
                        );
                    });
            });
    }
    action
}

// ── The remote executor ─────────────────────────────────────────────────────

/// Hands the jobs of a remote [`ExplorerFileOps`] to the remote workspace and
/// the server's answers back, in order. One per remote tab.
///
/// Create, rename and move are answered in the order they were sent, so the
/// oldest unanswered one is the one an answer or a failure belongs to. A
/// delete is one at a time and follows the workspace's own delete flow: the
/// determination, then the confirmation, which repeats the determination when
/// the dialog said the entry was recoverable.
#[derive(Debug, Default)]
pub struct RemoteFileOpsPump {
    files: std::collections::VecDeque<u64>,
    delete: Option<u64>,
}

/// What the user is told when the server's success for an operation arrived
/// together with a change of folder: it happened, in the folder just left.
pub const ROOT_CHANGED_FINISHED: &str =
    "That operation finished before the folder changed. It was done in the folder you left.";

/// What the user is told when the folder changed before the server answered.
pub const ROOT_CHANGED_UNANSWERED: &str =
    "The folder changed before the server answered; that operation was not applied.";

impl RemoteFileOpsPump {
    /// The folder changed while answers may be waiting in `results`. A success
    /// among them is told as finished before the change and never applied to
    /// the new tree; whatever was not answered is told as unanswered.
    pub fn root_changed_after(
        &mut self,
        ops: &mut ExplorerFileOps,
        results: &mut Vec<RemoteResult>,
    ) {
        let mut finished = false;
        let mut rest = Vec::new();
        for result in results.drain(..) {
            match result {
                RemoteResult::FileOp(FileOpReply::Done { .. }) => {
                    if let Some(token) = self.files.pop_front() {
                        ops.finish_remote_failed(token, ROOT_CHANGED_FINISHED);
                        finished = true;
                    }
                }
                RemoteResult::Deleted(DeleteWire::Removed { .. }) => {
                    if let Some(token) = self.delete.take() {
                        ops.finish_remote_failed(token, ROOT_CHANGED_FINISHED);
                        finished = true;
                    }
                }
                other => rest.push(other),
            }
        }
        *results = rest;
        let unanswered = !self.files.is_empty() || self.delete.is_some();
        self.root_changed(
            ops,
            if finished && !unanswered {
                ROOT_CHANGED_FINISHED
            } else {
                ROOT_CHANGED_UNANSWERED
            },
        );
        if finished && !unanswered {
            ops.set_remote_notice(ROOT_CHANGED_FINISHED);
        }
    }

    /// The folder changed: nothing in flight is answered for the new one.
    pub fn root_changed(&mut self, ops: &mut ExplorerFileOps, reason: &str) {
        self.files.clear();
        self.delete = None;
        ops.abandon_remote(reason);
    }

    /// Fail everything in flight, as when answers were dropped.
    pub fn fail_all(&mut self, ops: &mut ExplorerFileOps, reason: &str) {
        self.root_changed(ops, reason);
    }

    /// Whether nothing is waiting for the server.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.files.is_empty() && self.delete.is_none()
    }

    /// Send the new jobs, apply the answers in `results` that belong to file
    /// operations (the others stay), and settle what `lost` and the
    /// workspace's own delete flow say about operations that cannot finish.
    pub fn run(
        &mut self,
        ops: &mut ExplorerFileOps,
        workspace: &mut RemoteWorkspace,
        results: &mut Vec<RemoteResult>,
        lost: &[ActionFailure],
        remote_path: &dyn Fn(&Path) -> Option<RemotePath>,
    ) {
        if !ops.remote {
            return;
        }
        for job in ops.take_remote_jobs() {
            self.send(ops, workspace, job, remote_path);
        }
        let mut rest = Vec::new();
        for result in results.drain(..) {
            match result {
                RemoteResult::FileOp(reply) => {
                    if let Some(token) = self.files.pop_front() {
                        ops.finish_remote_file(token, reply);
                    }
                }
                RemoteResult::DeleteChecked { recoverable, .. } => {
                    if let Some(token) = self.delete.take() {
                        ops.finish_remote_check(token, recoverable);
                    }
                }
                RemoteResult::Deleted(outcome) => {
                    if let Some(token) = self.delete.take() {
                        ops.finish_remote_delete(token, outcome);
                    }
                }
                // Only the failures of this pump's own operations are its to
                // take; the others (a save, a kept root, a diff) belong to
                // whoever asked for them.
                RemoteResult::Failed(failure)
                    if matches!(
                        failure.kind,
                        ActionKind::FileOp | ActionKind::DeleteCheck | ActionKind::Delete
                    ) =>
                {
                    self.fail(ops, &failure);
                }
                other => rest.push(other),
            }
        }
        *results = rest;
        for failure in lost {
            self.fail(ops, failure);
        }
        // A determination the workspace gave up on (it timed out, the
        // connection dropped, the root changed) is the permanent confirmation.
        let waiting = ops
            .dialog()
            .is_some_and(|dialog| dialog.stage() == DeleteStage::Determining);
        let flow = workspace
            .projection()
            .delete
            .as_ref()
            .map(|flow| flow.stage);
        if waiting && flow != Some(DeleteStageOfWorkspace::Determining) {
            if let Some(token) = self.delete.take() {
                ops.finish_remote_check(token, false);
            }
        }
        // A dismissed dialog drops the workspace's flow with it.
        if ops.dialog().is_none() && flow.is_some() && self.delete.is_none() {
            workspace.cancel_delete();
        }
    }

    fn send(
        &mut self,
        ops: &mut ExplorerFileOps,
        workspace: &mut RemoteWorkspace,
        job: RemoteJob,
        remote_path: &dyn Fn(&Path) -> Option<RemotePath>,
    ) {
        let RemoteJob { token, op, batch } = job;
        let exact = |entry: &Path| {
            remote_path(entry).or_else(|| batch.then(|| remote_from_display(entry)).flatten())
        };
        let missing = || "That entry is no longer listed.";
        let sent = match &op {
            RemoteOp::Create {
                folder,
                name,
                directory,
            } => remote_path(folder)
                .ok_or(missing())
                .and_then(|folder| {
                    workspace
                        .create_entry(&folder, name, *directory)
                        .map_err(|error| error.reason())
                })
                .map(|_| self.files.push_back(token)),
            RemoteOp::Rename { entry, name } => remote_path(entry)
                .ok_or(missing())
                .and_then(|entry| {
                    workspace
                        .rename_entry(&entry, name)
                        .map_err(|error| error.reason())
                })
                .map(|_| self.files.push_back(token)),
            RemoteOp::Move { entry, destination } => exact(entry)
                .zip(exact(destination))
                .ok_or(missing())
                .and_then(|(entry, destination)| {
                    workspace
                        .move_entry(&entry, &destination)
                        .map_err(|error| error.reason())
                })
                .map(|_| self.files.push_back(token)),
            RemoteOp::Determine { entry } => remote_path(entry)
                .ok_or(missing())
                .and_then(|entry| {
                    workspace
                        .begin_delete(entry)
                        .map_err(|error| error.reason())
                })
                .map(|()| self.delete = Some(token)),
            RemoteOp::Delete { entry, recheck } if batch => exact(entry)
                .ok_or(missing())
                .and_then(|entry| {
                    workspace
                        .delete_confirmed(entry, *recheck)
                        .map_err(|error| error.reason())
                })
                .map(|_| self.delete = Some(token)),
            RemoteOp::Delete { .. } => workspace
                .confirm_delete()
                .map_err(|error| error.reason())
                .map(|_| self.delete = Some(token)),
        };
        if let Err(reason) = sent {
            ops.finish_remote_failed(token, reason);
        }
    }

    /// An action ended without an answer of its own.
    fn fail(&mut self, ops: &mut ExplorerFileOps, failure: &ActionFailure) {
        let reason = match failure.code {
            ErrorCode::SessionLost => REASON_CONNECTION_LOST,
            ErrorCode::Timeout => "The server did not answer in time.",
            _ => "The server could not complete the operation.",
        };
        match failure.kind {
            ActionKind::FileOp => {
                // A lost connection ends every operation in flight.
                let tokens: Vec<u64> = if failure.code == ErrorCode::SessionLost {
                    self.files.drain(..).collect()
                } else {
                    self.files.pop_front().into_iter().collect()
                };
                for token in tokens {
                    ops.finish_remote_failed(token, reason);
                }
            }
            ActionKind::DeleteCheck | ActionKind::Delete => {
                if let Some(token) = self.delete.take() {
                    ops.finish_remote_failed(token, reason);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Error, ErrorKind};

    use super::*;

    /// How often an operation that fails with `error` the first `failures`
    /// times runs under `rules`, and whether it ends well.
    fn tries(rules: NameRules, error: impl Fn() -> Error, failures: usize) -> (usize, bool) {
        let mut tries = 0;
        let outcome = past_a_passing_reader(rules, || {
            tries += 1;
            FileOpOutcome {
                generation: RootGeneration::INITIAL,
                result: if tries <= failures {
                    Err(FileOpError::Io {
                        path: PathBuf::from("a"),
                        source: error(),
                    })
                } else {
                    Ok(FileOpDone::NoChange)
                },
            }
        });
        (tries, outcome.result.is_ok())
    }

    fn denied() -> Error {
        ErrorKind::PermissionDenied.into()
    }

    #[test]
    fn a_denied_operation_on_a_windows_root_is_tried_again_a_bounded_number_of_times() {
        let most = DENIED_WAITS.len() + 1;
        assert_eq!(tries(NameRules::Windows, denied, 0), (1, true));
        assert_eq!(tries(NameRules::Windows, denied, 2), (3, true));
        assert_eq!(tries(NameRules::Windows, denied, most), (most, false));
    }

    #[test]
    fn a_denied_operation_on_a_posix_root_is_not_tried_again() {
        assert_eq!(tries(NameRules::Posix, denied, 1), (1, false));
    }

    #[test]
    fn another_failure_is_not_tried_again() {
        for kind in [
            ErrorKind::ReadOnlyFilesystem,
            ErrorKind::StorageFull,
            ErrorKind::InvalidFilename,
            ErrorKind::Other,
        ] {
            let error = || Error::from(kind);
            assert_eq!(tries(NameRules::Windows, error, 1), (1, false), "{kind:?}");
        }
    }

    /// Windows says it as error 32, which is no "permission denied" to `std`.
    #[test]
    fn a_file_shared_with_nobody_is_tried_again_where_the_error_means_that() {
        let shared_with_nobody = || Error::from_raw_os_error(32);
        assert_ne!(shared_with_nobody().kind(), ErrorKind::PermissionDenied);
        let expected = if cfg!(windows) { (2, true) } else { (1, false) };
        assert_eq!(tries(NameRules::Windows, shared_with_nobody, 1), expected);
    }
}
