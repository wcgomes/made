//! Undo in the git view: the model and the painting of the discard actions of
//! "Changes", "Staged Changes" and "Untracked" rows.
//!
//! Three things live here. The row model says which rows offer Undo, what the
//! button and the question say, and drives the inline confirmation of one row
//! or the Undo all dialog through the states in which a check must not act: the
//! state of the working file is still being recorded, the trash is still being
//! probed, the checks of the discard core have not answered. The step machine
//! ([`Discards::next_step`]) turns what was confirmed into the ordered steps of
//! the discard core (restore, then unstage, then delete), stops at a failure,
//! keeps the staged change of a path whose restore was skipped, and reads each
//! outcome back into a result that says what was done, skipped, not attempted
//! or unknown. The painting is a row's right side, the header action and the
//! dialog.
//!
//! Nothing here starts git or touches the disk or a trash: the workbench runs
//! the [`Effect`]s and [`Step`]s off the UI thread and hands the answers back.
//! A discard that runs is never cancelled; its row, or the Undo all button,
//! shows it as running until the answer arrives.
//!
//! A row is identified by its section and the exact bytes of its path
//! ([`ExactPath`]), never by a path of this machine: on a Windows client the
//! names `a\\b` and `a/b` of a server are two files. The rows of a server
//! ([`Discards::for_server`]) ask [`RemoteEffect`]s and [`RemoteStep`]s instead
//! of the local ones, so nothing of this machine is asked about them.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Rect, RichText, ScrollArea, Sense, Ui, UiBuilder,
};

use made_remote::git::COPY_LETTER;
use made_remote::protocol::{
    DiscardItem, DiscardItems, DiscardRecord, DiscardVerb, GitPath, ProtocolError, RemotePath,
};

use crate::remote_discard::{git_path, DiscardPlace};
use crate::remote_workspace::RemoteGitGroup;
use crate::sanitize::sanitize_display;
use crate::theme;
use crate::worktree::{
    DiscardKind, DiscardOutcome, DiscardReport, DiscardRequest, DiscardTarget, GitStatusRow,
    GitStatusSnapshot, PathOutcome, RecordedState, SkipReason, UntrackedRequest, UntrackedTarget,
    DISCARD_FILE_FILTERS_MESSAGE, GROUP_CHANGES, GROUP_MERGE, GROUP_STAGED, GROUP_UNTRACKED,
};

/// Label of the cancelling button.
pub const CANCEL_LABEL: &str = "Cancel";
/// What a `Confirm` tooltip adds when the action cannot be taken back.
pub const CANNOT_UNDO: &str = "This cannot be undone.";
/// The name of the check button.
pub const CONFIRM_LABEL: &str = "Confirm";
/// What a `Confirm` tooltip adds for a file open with unsaved edits.
pub const KEEPS_EDITS: &str = "The open document keeps its unsaved edits.";
/// What a `Confirm` tooltip adds when the staged content is only in the index.
pub const STAGED_LOST: &str = "The staged content will be lost.";
/// The confirming button of the Undo all dialog.
pub const UNDO_ALL_CONFIRM: &str = "Undo All";
/// Tooltip and accessible name of the header action.
pub const UNDO_ALL_LABEL: &str = "Undo all changes";
/// Title of the Undo all dialog.
pub const UNDO_ALL_TITLE: &str = "Undo all changes?";
/// What a row says after its question when its file is open with edits.
pub const UNSAVED_NOTE: &str = "unsaved edits";
/// What a disabled Undo says while another write of the tab runs.
pub const BUSY_MESSAGE: &str = "Another change is still running.";
/// What the busy state of a row or of the header action says.
pub const WORKING: &str = "Working…";
/// What it says once the write has run past its soft deadline.
pub const STILL_RUNNING: &str = "Still running…";
/// What the dialog says while it waits for what it must check first.
pub const CHECKING: &str = "Checking what can be undone…";
/// Why an Undo all over SSH is refused as a whole.
pub const TOO_MANY_FOR_SERVER: &str = "There are too many files here for one Undo all over SSH, so nothing is discarded. You can undo them one by one or in the terminal.";
/// The sentence of the dialog and its warnings about what is lost.
pub const UNRECOVERABLE: &str = "Discarded changes cannot be recovered.";

/// How long a confirming action that changed is seen before it acts, so that a
/// click or a key meant for what was there before never confirms.
pub const ARMING_DELAY: Duration = Duration::from_millis(500);

/// Longest name a question shows before the name is cut, in characters.
const NAME_CHARS: usize = 60;
/// Longest name of a tooltip.
const TOOLTIP_NAME_CHARS: usize = 240;
/// Longest name of a result line.
const RESULT_NAME_CHARS: usize = 120;
/// Longest message of git shown in a result.
const MESSAGE_CHARS: usize = 400;
/// Most messages of git a result keeps.
const MAX_MESSAGES: usize = 8;
/// Most names a result lists per section; the rest is a count.
const NAMED_PER_SECTION: usize = 5;
/// Side of an icon button.
const BUTTON: f32 = 24.0;
/// Space between the buttons of a row.
const BUTTON_GAP: f32 = 2.0;
/// Space between the text and the buttons of a row.
const TEXT_GAP: f32 = 4.0;
const SCRIM: Color32 = Color32::from_black_alpha(120);
const DIALOG_MARGIN: f32 = 16.0;
const DIALOG_PADDING: f32 = 14.0;
const DIALOG_MAX_WIDTH: f32 = 460.0;
const DIALOG_GAP: f32 = 8.0;
/// What a filled action adds to the width of its label.
pub(crate) const BUTTON_PADDING: f32 = 20.0;

// --- arming -----------------------------------------------------------------------

/// Most time one frame adds to what a question was seen for: a stall is not
/// time in which anyone saw it.
const MAX_FRAME_SECONDS: f64 = 0.1;

/// Whether a confirming action may act: only once the same question, offered
/// the same way in the same place, has been seen for [`ARMING_DELAY`], and only
/// for a press that began after that. A press that a held key repeats never
/// counts.
#[derive(Debug, Clone, Default)]
pub(crate) struct Arming {
    /// What is shown.
    shown: Option<u64>,
    /// How long it has been seen, in seconds, up to `at`.
    seen: f64,
    /// The time and the frame it was last painted.
    at: f64,
    painted: u64,
    /// The frame it was first painted as acting.
    armed: Option<u64>,
    /// The pointer press in progress, or the last one, began on an action that
    /// acts.
    press_counts: bool,
    /// Every release of this frame ended such a press.
    release_counts: bool,
}

impl Arming {
    /// Record that `shown`, with its confirming action at `rect`, is painted in
    /// `ui` now; `offered` says that it may act once it is armed. Returns
    /// whether it is painted as acting.
    pub(crate) fn paint(&mut self, ui: &Ui, shown: &impl Hash, rect: Rect, offered: bool) -> bool {
        let ctx = ui.ctx();
        let frame = ctx.cumulative_frame_nr();
        let now = ctx.input(|input| input.time);
        let mut hasher = DefaultHasher::new();
        shown.hash(&mut hasher);
        offered.hash(&mut hasher);
        for edge in [rect.left(), rect.top(), rect.right(), rect.bottom()] {
            (edge.round() as i64).hash(&mut hasher);
        }
        let key = Some(hasher.finish());
        let hidden = frame.saturating_sub(self.painted) > 1;
        // A dialog over it is all that is seen.
        let covered = !ctx.memory(|memory| memory.allows_interaction(ui.layer_id()));
        if self.shown != key || hidden || covered {
            *self = Self {
                shown: key,
                at: now,
                ..Self::default()
            };
        }
        if self.painted != frame {
            self.painted = frame;
            self.seen += (now - self.at).clamp(0.0, MAX_FRAME_SECONDS);
            self.at = now;
            self.follow_presses(ctx, frame);
        }
        if offered && self.armed.is_none() && !covered {
            let left = ARMING_DELAY.as_secs_f64() - self.seen;
            if left <= 0.0 {
                self.armed = Some(frame);
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64(
                    left.min(MAX_FRAME_SECONDS / 2.0),
                ));
            }
        }
        self.armed.is_some()
    }

    /// Follow the pointer presses of this frame in their order: a release
    /// confirms by the press that it ends, not by one that follows it.
    fn follow_presses(&mut self, ctx: &egui::Context, frame: u64) {
        let acts = self.armed.is_some_and(|armed| armed < frame);
        self.release_counts = true;
        let mut press_counts = self.press_counts;
        ctx.input(|input| {
            for event in &input.events {
                if let egui::Event::PointerButton {
                    button: egui::PointerButton::Primary,
                    pressed,
                    ..
                } = event
                {
                    if *pressed {
                        press_counts = acts;
                    } else {
                        self.release_counts &= press_counts;
                    }
                }
            }
        });
        self.press_counts = press_counts;
    }

    /// Whether the painted action acts.
    pub(crate) const fn is_armed(&self) -> bool {
        self.armed.is_some()
    }

    /// Whether `response`, the action's, confirms in this frame.
    pub(crate) fn confirms(&self, response: &egui::Response) -> bool {
        let frame = response.ctx.cumulative_frame_nr();
        self.armed.is_some_and(|armed| armed < frame)
            && match fresh_press(response) {
                Some(Press::Pointer) => self.release_counts,
                Some(Press::Keyboard) => true,
                None => false,
            }
    }
}

/// How a control was activated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Press {
    /// A click.
    Pointer,
    /// Enter or Space on the focused control, or assistive technology.
    Keyboard,
}

/// The activation of `response` in this frame, unless only a key that is held
/// down repeated.
pub(crate) fn fresh_press(response: &egui::Response) -> Option<Press> {
    if response.clicked_by(egui::PointerButton::Primary) {
        return Some(Press::Pointer);
    }
    let (fresh, any) = response.ctx.input(|input| {
        let mut keys = (false, false);
        for event in &input.events {
            if let egui::Event::Key {
                key: egui::Key::Enter | egui::Key::Space,
                pressed: true,
                repeat,
                ..
            } = event
            {
                keys.0 |= !repeat;
                keys.1 = true;
            }
        }
        keys
    });
    // Without a key it is a request of assistive technology.
    let activated = (response.has_focus() && fresh) || (response.clicked() && !any);
    activated.then_some(Press::Keyboard)
}

// --- rows -------------------------------------------------------------------------

/// A section of the git view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Section {
    /// "Merge Changes": never undone here.
    Merge,
    /// "Staged Changes": Undo unstages.
    Staged,
    /// "Changes": Undo restores the working-tree file.
    Changes,
    /// "Untracked": Undo deletes the file.
    Untracked,
}

impl Section {
    /// The section titled `title` by the git view.
    pub fn from_title(title: &str) -> Option<Self> {
        match title {
            GROUP_MERGE => Some(Self::Merge),
            GROUP_STAGED => Some(Self::Staged),
            GROUP_CHANGES => Some(Self::Changes),
            GROUP_UNTRACKED => Some(Self::Untracked),
            _ => None,
        }
    }

    /// The title of the section.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Merge => GROUP_MERGE,
            Self::Staged => GROUP_STAGED,
            Self::Changes => GROUP_CHANGES,
            Self::Untracked => GROUP_UNTRACKED,
        }
    }
}

/// The exact bytes of a path, which tell two files apart on every client: no
/// byte of it is a separator but `/`, and nothing in it is text.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExactPath(Vec<u8>);

impl ExactPath {
    /// A path of this machine: equal for two paths exactly when they are.
    pub fn local(path: &Path) -> Self {
        let mut bytes = Vec::with_capacity(path.as_os_str().len());
        for component in path.components() {
            match component {
                Component::RootDir => bytes.push(b'/'),
                // Names of drives and hosts differ by letter case only as text.
                Component::Prefix(prefix) => bytes
                    .extend_from_slice(prefix.as_os_str().to_ascii_uppercase().as_encoded_bytes()),
                named => {
                    if bytes.last().is_some_and(|byte| *byte != b'/') {
                        bytes.push(b'/');
                    }
                    bytes.extend_from_slice(named.as_os_str().as_encoded_bytes());
                }
            }
        }
        Self(bytes)
    }

    /// A path of a server.
    pub fn remote(path: &RemotePath) -> Self {
        Self(path.as_bytes().to_vec())
    }

    fn git(path: &GitPath) -> Self {
        Self(path.as_bytes().to_vec())
    }
}

/// The identity of a row: its section and the exact path git reported. A
/// partially staged file has two rows that differ in the section.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RowRef {
    /// The section of the row.
    pub section: Section,
    /// The exact absolute path of the row.
    pub path: ExactPath,
}

/// The paths of a server's row, relative to the top level, in git's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ServerPaths {
    path: GitPath,
    original: Option<GitPath>,
}

/// What this module needs to know of one row of the git view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowView {
    /// The section of the row.
    pub section: Section,
    /// The absolute path of a local row, with the exact name git reported,
    /// for the local effects. Empty for a row of a server, like the next two.
    pub path: PathBuf,
    /// The path relative to the explorer root, with the same exact name.
    pub relative: PathBuf,
    /// The previous path of a staged rename or copy, relative to the root.
    pub original: Option<PathBuf>,
    /// The identity of the file.
    file: ExactPath,
    /// The path relative to the explorer root as shown, not sanitized yet.
    name: String,
    /// What a row of a server is asked about by.
    server: Option<ServerPaths>,
    /// The row letter: `M`, `A`, `D`, `R`, the copy letter or `U`.
    pub letter: char,
    /// A directory row.
    pub is_directory: bool,
    /// The path is a submodule.
    pub submodule: bool,
    /// A staged row whose working-tree file is gone: its staged content exists
    /// only in the index.
    pub working_missing: bool,
    /// The exact name can be carried to where the discard runs.
    exact: bool,
}

impl RowView {
    fn new(section: Section, row: &GitStatusRow, submodule: bool) -> Self {
        let exact = row.exact_relative().is_some()
            && (row.original_relative.is_none() || row.exact_original().is_some());
        Self {
            section,
            path: row.path.clone(),
            relative: row.relative.clone(),
            original: row.original_relative.clone(),
            file: ExactPath::local(&row.path),
            name: row.relative.to_string_lossy().into_owned(),
            server: None,
            letter: row.letter,
            is_directory: row.is_directory,
            submodule,
            working_missing: false,
            exact,
        }
    }

    /// Every row of a server's git view at `place`, in the order of its
    /// sections. `submodule` says which paths are, or may be, submodules. A row
    /// whose name cannot be asked about by its exact bytes offers no Undo.
    pub fn rows_of_server(
        groups: &[RemoteGitGroup],
        place: &DiscardPlace,
        submodule: &dyn Fn(&GitPath) -> bool,
    ) -> Vec<Self> {
        let root = crate::explorer_file_ops::remote_marked_text(&place.root);
        let mut rows = Vec::new();
        for group in groups {
            let Some(section) = Section::from_title(group.title) else {
                continue;
            };
            for row in &group.rows {
                let path = git_path(&place.toplevel, &row.path);
                let original = row
                    .original
                    .as_ref()
                    .map(|original| git_path(&place.toplevel, original));
                // A previous path that is there but cannot be named is not one
                // that is absent.
                let exact = path.is_some() && original.as_ref().is_none_or(Option::is_some);
                let shown = crate::explorer_file_ops::remote_marked_text(&row.path);
                rows.push(Self {
                    section,
                    path: PathBuf::new(),
                    relative: PathBuf::new(),
                    original: None,
                    file: ExactPath::remote(&row.path),
                    name: shown
                        .strip_prefix(&root)
                        .map(|name| name.trim_start_matches('/').to_owned())
                        .unwrap_or(shown),
                    submodule: section == Section::Changes && path.as_ref().is_some_and(submodule),
                    server: path.map(|path| ServerPaths {
                        path,
                        original: original.flatten(),
                    }),
                    letter: row.letter,
                    is_directory: row.directory,
                    working_missing: false,
                    exact,
                });
            }
        }
        Self::mark_missing(&mut rows);
        rows
    }

    /// Whether this is the row of `path` in the section titled `title` of a
    /// server's git view.
    pub fn is_server_row(&self, title: &str, path: &RemotePath) -> bool {
        self.section.title() == title && self.file.0 == path.as_bytes()
    }

    /// Every row of `snapshot`, in the order of its sections. `submodules`
    /// holds the absolute paths known to be submodules.
    pub fn rows_of(snapshot: &GitStatusSnapshot, submodules: &BTreeSet<PathBuf>) -> Vec<Self> {
        let submodules: BTreeSet<ExactPath> = submodules
            .iter()
            .map(|path| ExactPath::local(path))
            .collect();
        let mut rows = Vec::new();
        for group in &snapshot.groups {
            let Some(section) = Section::from_title(group.title) else {
                continue;
            };
            for row in &group.rows {
                let submodule = submodules.contains(&ExactPath::local(&row.path));
                rows.push(Self::new(section, row, submodule));
            }
        }
        Self::mark_missing(&mut rows);
        rows
    }

    /// Mark the staged rows whose working-tree file was deleted: a "Changes"
    /// row of the same path says it is gone. A staged deletion has no staged
    /// content to lose.
    pub fn mark_missing(rows: &mut [Self]) {
        let deleted: HashSet<ExactPath> = rows
            .iter()
            .filter(|row| row.section == Section::Changes && row.letter == 'D')
            .map(|row| row.file.clone())
            .collect();
        for row in rows {
            if row.section == Section::Staged {
                row.working_missing = row.letter != 'D' && deleted.contains(&row.file);
            }
        }
    }

    /// Whether any of `rows` offers Undo.
    pub fn any_undo(rows: &[Self]) -> bool {
        rows.iter().any(Self::offers_undo)
    }

    /// The identity of the row.
    pub fn row_ref(&self) -> RowRef {
        RowRef {
            section: self.section,
            path: self.file.clone(),
        }
    }

    /// The previous path is known.
    const fn has_original(&self) -> bool {
        match &self.server {
            Some(server) => server.original.is_some(),
            None => self.original.is_some(),
        }
    }

    /// Tell whether the exact name of the row can be carried; a row whose name
    /// cannot offers no Undo.
    pub fn set_exact(&mut self, exact: bool) {
        self.exact = exact;
    }

    /// Whether the row offers Undo. Not "Merge Changes", not a directory, not
    /// a "Changes" row of a submodule or of a path only intended to be added
    /// (its letter is `A`), and not a row whose exact name cannot be carried.
    pub fn offers_undo(&self) -> bool {
        if self.section == Section::Merge || self.is_directory || !self.exact {
            return false;
        }
        match self.section {
            Section::Changes => !self.submodule && self.letter != 'A',
            // A rename or copy is unstaged by both its paths, or the new one
            // for a copy: without the previous path no valid request exists.
            Section::Staged => !matches!(self.letter, 'R' | COPY_LETTER) || self.has_original(),
            Section::Untracked => true,
            Section::Merge => false,
        }
    }

    /// The name of the row's text shown to the user: sanitized.
    pub fn display_path(&self) -> String {
        sanitize_display(&self.name, TOOLTIP_NAME_CHARS)
    }

    /// The tooltip and accessible name of the Undo button.
    pub fn undo_label(&self) -> Option<String> {
        if !self.offers_undo() {
            return None;
        }
        let name = self.display_path();
        Some(match self.section {
            Section::Changes => format!("Discard changes to {name}"),
            Section::Staged => format!("Unstage {name}"),
            Section::Untracked => format!("Delete {name}"),
            Section::Merge => return None,
        })
    }
}

// --- questions --------------------------------------------------------------------

/// What an inline question asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// `Discard changes to {name}?`
    Discard,
    /// `Unstage {name}?`
    Unstage,
    /// `Move {name} to Trash?`, or `Recycle Bin` on Windows.
    Trash {
        /// The trash is the Recycle Bin.
        windows: bool,
    },
    /// `Delete {name} permanently?`
    Permanent,
    /// `Delete {name}?`, while it is not known how it would be removed.
    Delete,
}

impl Ask {
    /// The question for `name`, whose action words stay whole.
    pub fn question(self, name: &str) -> Question {
        let name = sanitize_display(name, NAME_CHARS);
        let (lead, tail) = match self {
            Self::Discard => ("Discard changes to ", "?"),
            Self::Unstage => ("Unstage ", "?"),
            Self::Trash { windows: false } => ("Move ", " to Trash?"),
            Self::Trash { windows: true } => ("Move ", " to Recycle Bin?"),
            Self::Permanent => ("Delete ", " permanently?"),
            Self::Delete => ("Delete ", "?"),
        };
        Question {
            lead: lead.to_owned(),
            name,
            tail: tail.to_owned(),
        }
    }
}

/// A question as its three parts, so that the name is cut first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    lead: String,
    name: String,
    tail: String,
}

impl Question {
    /// The words before the name.
    pub fn lead(&self) -> &str {
        &self.lead
    }

    /// The name, already bounded.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The words after the name.
    pub fn tail(&self) -> &str {
        &self.tail
    }

    /// The whole question.
    pub fn text(&self) -> String {
        format!("{}{}{}", self.lead, self.name, self.tail)
    }
}

// --- the state --------------------------------------------------------------------

/// Where the workspace is, which decides what an untracked deletion is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// A local workspace: a file may go to the trash.
    Local,
    /// An SSH workspace: files are deleted permanently on the server.
    Ssh,
}

/// How one untracked file is removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Moved to the trash.
    Trash,
    /// Deleted permanently.
    Permanent,
}

/// A question the workbench answers for this module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ticket(u64);

/// Something the workbench is asked to do for an open question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Record the state of these working files, relative to the top level, and
    /// answer with [`Discards::recorded`], one state per path in order.
    Record {
        /// The question the states are for.
        ticket: Ticket,
        /// The files, relative to the top level.
        paths: Vec<PathBuf>,
    },
    /// Find out whether the trash can take these files (absolute paths) and
    /// answer with [`Discards::trash_known`], one answer per path in order.
    ProbeTrash {
        /// The question the answer is for.
        ticket: Ticket,
        /// The files.
        paths: Vec<PathBuf>,
    },
    /// Run the checks of the discard core for the dialog and answer with
    /// [`Discards::checks_done`].
    Checks {
        /// The dialog's question.
        ticket: Ticket,
    },
    /// The question is over: drop what was recorded for it.
    Close {
        /// The question that closed.
        ticket: Ticket,
    },
}

/// What the server is asked for an open question about its files: nothing of
/// this machine is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteEffect {
    /// Record the state of these working files and answer with
    /// [`Discards::remote_recorded`].
    Record {
        /// The question the states are for.
        ticket: Ticket,
        /// The files, each once.
        paths: Vec<GitPath>,
    },
    /// Check whether a restore is allowed and answer with
    /// [`Discards::checks_done`].
    Checks {
        /// The dialog's question.
        ticket: Ticket,
    },
    /// The question is over: drop what is asked for it.
    Close {
        /// The question that closed.
        ticket: Ticket,
    },
}

/// One step of a confirmed discard on a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteStep {
    /// The write: a restore, an unstage or a deletion.
    pub verb: DiscardVerb,
    /// The paths and what was recorded of them.
    pub items: DiscardItems,
    /// Where it was confirmed.
    pub place: DiscardPlace,
}

/// One step of a confirmed discard, to run on the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Restore working-tree files; answer with [`Discards::restored`].
    Restore(DiscardRequest),
    /// Unstage index entries; answer with [`Discards::unstaged`].
    Unstage(DiscardRequest),
    /// Remove untracked files one at a time, each checked right before it is
    /// removed; answer with [`Discards::deleted`], one outcome per target in
    /// order.
    Delete {
        /// The files and the states recorded when the question opened.
        request: UntrackedRequest,
        /// How each file is removed, in the order of the targets.
        modes: Vec<Mode>,
        /// The confirmation these files belong to. The guard that checks them
        /// is made for it, after the unstage, and never reused for another.
        confirmation: Ticket,
    },
}

/// What became of one untracked file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UntrackedOutcome {
    /// Moved to the trash.
    Trashed,
    /// Deleted permanently.
    Deleted,
    /// Left alone, for this reason.
    Skipped(SkipReason),
    /// The trash could not take it; nothing was removed.
    TrashUnavailable,
    /// Nothing was removed, for this reason.
    Refused(String),
    /// The removal failed, with a message.
    Failed(String),
    /// The removal stopped before it.
    NotAttempted,
    /// What happened could not be established.
    Unknown,
}

/// The answer of the checks of the discard core for the Undo all dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checks {
    /// Nothing stands in the way.
    Passed,
    /// A working-tree restore is refused, for this reason.
    RestoreRefused(String),
}

/// What the dialog was answered with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogChoice {
    /// `Undo All`.
    UndoAll,
    /// `Cancel` or Escape.
    Cancel,
}

/// What was recorded of the file of a row when its question opened.
#[derive(Debug, Clone)]
enum Recorded {
    Local(RecordedState),
    Server(DiscardRecord),
}

/// One confirmed row.
#[derive(Debug, Clone)]
struct Item {
    section: Section,
    row: RowRef,
    /// The exact path relative to the top level of the working tree.
    key: ExactPath,
    original_key: Option<ExactPath>,
    /// The same path of a local row, byte for byte, for the local effects.
    path: PathBuf,
    original: Option<PathBuf>,
    /// The same path of a row of a server.
    server: Option<ServerPaths>,
    letter: char,
    state: Option<Recorded>,
    /// Sanitized, relative to the explorer root.
    name: String,
    /// The file is open with unsaved edits and the action changes it.
    unsaved: bool,
    /// How an untracked file is removed, once known.
    mode: Option<Mode>,
}

impl Item {
    fn new(row: &RowView, root: &Path, unsaved: &BTreeSet<ExactPath>, place: Place) -> Self {
        let changes_file = matches!(row.section, Section::Changes | Section::Untracked);
        let path = root.join(&row.relative);
        let original = row.original.as_ref().map(|original| root.join(original));
        let (key, original_key) = match &row.server {
            Some(server) => (
                ExactPath::git(&server.path),
                server.original.as_ref().map(ExactPath::git),
            ),
            None => (
                ExactPath::local(&path),
                original.as_deref().map(ExactPath::local),
            ),
        };
        Self {
            section: row.section,
            row: row.row_ref(),
            key,
            original_key,
            path,
            original,
            server: row.server.clone(),
            letter: row.letter,
            state: None,
            name: sanitize_display(&row.name, RESULT_NAME_CHARS),
            unsaved: changes_file && unsaved.contains(&row.file),
            mode: (row.section == Section::Untracked && place == Place::Ssh)
                .then_some(Mode::Permanent),
        }
    }

    const fn needs_record(&self) -> bool {
        matches!(self.section, Section::Changes | Section::Untracked)
    }

    fn local_state(&self) -> Option<RecordedState> {
        match &self.state {
            Some(Recorded::Local(state)) => Some(state.clone()),
            _ => None,
        }
    }

    fn target(&self) -> DiscardTarget {
        DiscardTarget {
            path: self.path.clone(),
            original: self.original.clone(),
            letter: self.letter,
            state: if self.section == Section::Changes {
                self.local_state()
            } else {
                None
            },
        }
    }

    /// What the server is asked to do to this item. An item that was not
    /// recorded there has no record, and a request with it is not sent.
    fn server_item(&self) -> Option<DiscardItem> {
        let server = self.server.as_ref()?;
        let record = match &self.state {
            Some(Recorded::Server(record)) if self.needs_record() => Some(record.clone()),
            _ => None,
        };
        Some(DiscardItem {
            path: server.path.clone(),
            original: server
                .original
                .clone()
                .filter(|_| self.section == Section::Staged),
            letter: (self.section != Section::Untracked).then_some(self.letter),
            record,
        })
    }
}

/// The request for `items`, in their order. Empty, which no write may be, when
/// one of them is not of a server.
fn server_request<'a>(items: impl Iterator<Item = &'a Item>) -> DiscardItems {
    DiscardItems(
        items
            .map(Item::server_item)
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default(),
    )
}

/// The write that undoes the rows of `section` on a server.
const fn server_verb(section: Section) -> DiscardVerb {
    match section {
        Section::Staged => DiscardVerb::Unstage,
        Section::Untracked => DiscardVerb::Delete,
        Section::Changes | Section::Merge => DiscardVerb::Restore,
    }
}

/// The inline question of one row.
#[derive(Debug, Clone)]
struct Inline {
    ticket: Ticket,
    item: Item,
    staged_lost: bool,
    focus_pending: bool,
    /// It came by itself, after the user had gone on: what happens elsewhere
    /// leaves it open until the keyboard has been in the row.
    late: bool,
    arming: Arming,
}

impl Inline {
    const fn can_confirm(&self) -> bool {
        (!self.item.needs_record() || self.item.state.is_some())
            && (!matches!(self.item.section, Section::Untracked) || self.item.mode.is_some())
    }

    const fn ask(&self, windows: bool) -> Ask {
        match self.item.section {
            Section::Changes => Ask::Discard,
            Section::Untracked => match self.item.mode {
                Some(Mode::Permanent) => Ask::Permanent,
                Some(Mode::Trash) => Ask::Trash { windows },
                None => Ask::Delete,
            },
            Section::Staged | Section::Merge => Ask::Unstage,
        }
    }

    fn confirm_tooltip(&self, windows: bool) -> String {
        let mut notes = Vec::new();
        if matches!(self.ask(windows), Ask::Discard | Ask::Permanent) {
            notes.push(CANNOT_UNDO);
        }
        if self.staged_lost {
            notes.push(STAGED_LOST);
        }
        if self.item.unsaved {
            notes.push(KEEPS_EDITS);
        }
        if notes.is_empty() {
            CONFIRM_LABEL.to_owned()
        } else {
            format!("{CONFIRM_LABEL}. {}", notes.join(" "))
        }
    }
}

/// What the inline question of a row shows and waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineView {
    /// The row that asks.
    pub row: RowRef,
    /// What it asks.
    pub question: Question,
    /// The tooltip and accessible name of the check.
    pub confirm_tooltip: String,
    /// The row's file is open with unsaved edits the action would meet.
    pub unsaved: bool,
    /// The state of the file or the trash is still being found out.
    pub probing: bool,
    /// Nothing stands in the way of the check; painted, it acts once it has
    /// been seen for [`ARMING_DELAY`].
    pub can_confirm: bool,
}

#[derive(Debug, Clone)]
enum Checking {
    Pending,
    Passed,
    Refused(String),
}

/// Counts of what the Undo all dialog lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// "Changes" rows, restored.
    pub changes: usize,
    /// "Staged Changes" rows, unstaged.
    pub staged: usize,
    /// "Untracked" rows of which it is not known yet how they are removed.
    pub undecided: usize,
    /// "Untracked" rows moved to the trash.
    pub trashed: usize,
    /// "Untracked" rows deleted permanently.
    pub deleted: usize,
    /// Rows left unchanged.
    pub unchanged: usize,
}

/// What the Undo all dialog says and offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogState {
    /// `Undo all changes?`
    pub title: String,
    /// What will happen, per section.
    pub lines: Vec<String>,
    /// What is lost.
    pub warnings: Vec<String>,
    /// The names of the affected files open with unsaved edits.
    pub unsaved: Vec<String>,
    /// What is said of them.
    pub unsaved_note: String,
    /// The counts of the lines.
    pub counts: Counts,
    /// Nothing stands in the way of `Undo All`; painted, it acts once it has
    /// been seen for [`ARMING_DELAY`].
    pub can_confirm: bool,
    /// Another write of the tab runs, so `Undo All` waits.
    pub busy: bool,
    /// The recording, the trash or the checks are still pending.
    pub pending: bool,
    /// A refusal leaves only Cancel.
    pub cancel_only: bool,
    /// Why a working-tree restore is refused.
    pub refusal: Option<String>,
}

struct Dialog {
    ticket: Ticket,
    items: Vec<Item>,
    unchanged: usize,
    record_pending: bool,
    trash_pending: bool,
    checks: Checking,
    /// Why nothing of it can be asked for or recorded.
    blocked: Option<String>,
    windows: bool,
    place: Place,
    busy: bool,
    view: DialogState,
    /// The frame it was first painted in: what opened it chooses nothing.
    opened_frame: Option<u64>,
    /// Where the card ends, for the body it was painted in: `Cancel` keeps
    /// its place whatever the dialog says.
    anchor: Option<(Rect, f32)>,
    arming: Arming,
}

impl Dialog {
    /// Refuse what is too large to be sent to the server: the files to record
    /// first, and, once they are recorded, each write.
    fn bound_requests(&mut self) {
        let section = |section| {
            self.items
                .iter()
                .filter(move |item| item.section == section)
        };
        let mut requests = vec![(
            DiscardVerb::Unstage,
            server_request(section(Section::Staged)),
        )];
        if self.record_pending {
            let mut known = HashSet::new();
            let recorded = self
                .items
                .iter()
                .filter(|item| item.needs_record())
                .filter_map(|item| item.server.as_ref())
                .filter(|server| known.insert(&server.path))
                .map(|server| DiscardItem::path(server.path.clone()));
            requests.push((DiscardVerb::Record, DiscardItems(recorded.collect())));
        } else {
            for section_of in [Section::Changes, Section::Untracked] {
                requests.push((server_verb(section_of), server_request(section(section_of))));
            }
        }
        if requests
            .iter()
            .any(|(verb, items)| items.encode(*verb) == Err(ProtocolError::Limit))
        {
            self.blocked = Some(TOO_MANY_FOR_SERVER.to_owned());
        }
    }

    fn refresh(&mut self) {
        let mut counts = Counts {
            unchanged: self.unchanged,
            ..Counts::default()
        };
        let mut unsaved = Vec::new();
        for item in &self.items {
            match item.section {
                Section::Changes => counts.changes += 1,
                Section::Staged => counts.staged += 1,
                Section::Untracked => match item.mode {
                    Some(Mode::Permanent) => counts.deleted += 1,
                    Some(Mode::Trash) => counts.trashed += 1,
                    None => counts.undecided += 1,
                },
                Section::Merge => {}
            }
            if item.unsaved {
                unsaved.push(item.name.clone());
            }
        }
        let bin = if self.windows { "Recycle Bin" } else { "Trash" };
        let mut lines = Vec::new();
        if counts.changes > 0 {
            lines.push(format!(
                "Changes: {} restored to their staged content",
                files(counts.changes)
            ));
        }
        if counts.staged > 0 {
            lines.push(format!(
                "Staged Changes: {} unstaged, their content kept in the working tree",
                files(counts.staged)
            ));
        }
        let mut parts = Vec::new();
        if counts.undecided > 0 {
            parts.push(format!("{} deleted", files(counts.undecided)));
        }
        if counts.trashed > 0 {
            parts.push(format!("{} moved to the {bin}", files(counts.trashed)));
        }
        if counts.deleted > 0 {
            let server = if self.place == Place::Ssh {
                " on the server"
            } else {
                ""
            };
            if counts.trashed > 0 {
                parts.push(format!("{} deleted permanently", counts.deleted));
            } else {
                parts.push(format!(
                    "{} deleted permanently{server}",
                    files(counts.deleted)
                ));
            }
        }
        if !parts.is_empty() {
            lines.push(format!("Untracked: {}", parts.join(", ")));
        }
        if counts.unchanged > 0 {
            lines.push(format!(
                "{} left unchanged (Merge Changes, folders and rows without Undo)",
                rows(counts.unchanged)
            ));
        }
        let mut warnings = Vec::new();
        if counts.changes > 0 || counts.deleted > 0 {
            warnings.push(UNRECOVERABLE.to_owned());
        }
        let refusal = match (&self.blocked, &self.checks) {
            (Some(reason), _) => Some(reason.clone()),
            (None, Checking::Refused(message)) if counts.changes > 0 => Some(message.clone()),
            _ => None,
        };
        let pending =
            self.record_pending || self.trash_pending || matches!(self.checks, Checking::Pending);
        let cancel_only = refusal.is_some();
        self.view = DialogState {
            title: UNDO_ALL_TITLE.to_owned(),
            lines,
            warnings,
            unsaved_note: if unsaved.is_empty() {
                String::new()
            } else {
                "These files are open with unsaved edits; the editor keeps them:".to_owned()
            },
            unsaved,
            counts,
            can_confirm: !pending && !cancel_only && !self.busy,
            busy: self.busy,
            pending: pending && !cancel_only,
            cancel_only,
            refusal,
        };
    }
}

fn files(count: usize) -> String {
    if count == 1 {
        "1 file".to_owned()
    } else {
        format!("{count} files")
    }
}

fn rows(count: usize) -> String {
    if count == 1 {
        "1 row".to_owned()
    } else {
        format!("{count} rows")
    }
}

// --- the steps and the results ----------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Restore,
    Unstage,
    Delete,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Core(PathOutcome),
    /// The step was refused or could not run, before anything was written.
    Stopped,
    /// What happened could not be established.
    Unknown,
    HeldSkipped,
    HeldStillChanged,
    NowTracked,
    /// A staged row of the same path was not unstaged.
    StillStaged,
    Trashed,
    Deleted,
    Kept,
    UntrackedSkipped(SkipReason),
    /// Nothing was removed; why, bounded.
    UntrackedRefused(String),
    /// Why, bounded.
    UntrackedFailed(String),
    UntrackedUnknown,
    NotAttempted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    Done,
    Skipped,
    NotDone,
    NotAttempted,
    Unknown,
}

impl Outcome {
    const fn category(&self) -> Category {
        match self {
            Self::Core(PathOutcome::Done) | Self::Trashed | Self::Deleted => Category::Done,
            Self::Core(PathOutcome::Skipped(_))
            | Self::HeldSkipped
            | Self::HeldStillChanged
            | Self::NowTracked
            | Self::StillStaged
            | Self::Kept
            | Self::UntrackedSkipped(_) => Category::Skipped,
            Self::Core(
                PathOutcome::StillChanged | PathOutcome::NotDone | PathOutcome::Incomplete { .. },
            )
            | Self::Stopped
            | Self::UntrackedRefused(_)
            | Self::UntrackedFailed(_) => Category::NotDone,
            Self::Core(PathOutcome::NotAttempted) | Self::NotAttempted => Category::NotAttempted,
            Self::Core(PathOutcome::Unknown) | Self::Unknown | Self::UntrackedUnknown => {
                Category::Unknown
            }
        }
    }

    fn text(&self, section: Section) -> String {
        let kind = if section == Section::Staged {
            DiscardKind::Unstage
        } else {
            DiscardKind::Restore
        };
        match self {
            Self::Core(outcome) => outcome.message(kind).to_owned(),
            Self::Stopped => PathOutcome::NotDone.message(kind).to_owned(),
            Self::Unknown => PathOutcome::Unknown.message(kind).to_owned(),
            Self::HeldSkipped => {
                "Its unstage was skipped because its restore was skipped.".to_owned()
            }
            Self::HeldStillChanged => "Its unstage was skipped because git wrote it but it is still listed as changed."
                .to_owned(),
            Self::NowTracked => {
                "Not deleted: it is tracked again because it was unstaged.".to_owned()
            }
            Self::StillStaged => {
                "Not deleted: the staged change of the same path was not undone.".to_owned()
            }
            Self::Trashed => "Moved to the trash.".to_owned(),
            Self::Deleted => "Deleted permanently.".to_owned(),
            Self::Kept => "It was kept: the trash is not available and nothing is deleted permanently without asking."
                .to_owned(),
            Self::UntrackedSkipped(reason) => reason.message().to_owned(),
            Self::UntrackedRefused(reason) => format!("Not deleted: {reason}"),
            Self::UntrackedFailed(reason) => {
                format!("Not done; the file may still be there: {reason}")
            }
            Self::UntrackedUnknown => {
                "Made could not establish whether this file was deleted.".to_owned()
            }
            Self::NotAttempted => "Not attempted.".to_owned(),
        }
    }
}

enum Origin {
    Row(Box<Inline>),
    All,
}

/// A step to be taken, here or on a server.
enum Ready {
    Local(Step),
    Server(RemoteStep),
}

/// A confirmed discard, step by step.
struct Run {
    origin: Origin,
    root: PathBuf,
    /// The top level of the working tree the paths are relative to.
    toplevel: Option<PathBuf>,
    /// Where it was confirmed on a server.
    place: Option<DiscardPlace>,
    confirmation: Ticket,
    items: Vec<Item>,
    results: Vec<Option<Outcome>>,
    next: Stage,
    ready: Option<(Stage, Vec<usize>, Ready)>,
    flight: Option<(Stage, Vec<usize>)>,
    failed: bool,
    /// What git said, each message once, in the order of the steps.
    messages: Vec<String>,
    pending: bool,
    reread: bool,
}

impl Run {
    fn new(
        origin: Origin,
        root: PathBuf,
        toplevel: Option<PathBuf>,
        place: Option<DiscardPlace>,
        items: Vec<Item>,
        confirmation: Ticket,
    ) -> Self {
        let results = vec![None; items.len()];
        let mut run = Self {
            origin,
            root,
            toplevel,
            place,
            confirmation,
            items,
            results,
            next: Stage::Restore,
            ready: None,
            flight: None,
            failed: false,
            messages: Vec::new(),
            pending: false,
            reread: false,
        };
        run.advance();
        run
    }

    fn indices(&self, section: Section) -> Vec<usize> {
        (0..self.items.len())
            .filter(|at| self.items[*at].section == section && self.results[*at].is_none())
            .collect()
    }

    fn request(&self, kind: DiscardKind, at: &[usize]) -> DiscardRequest {
        DiscardRequest {
            kind,
            root: self.root.clone(),
            targets: at.iter().map(|at| self.items[*at].target()).collect(),
        }
    }

    fn step(&self, kind: DiscardKind, at: &[usize]) -> Ready {
        let section = match kind {
            DiscardKind::Restore => Section::Changes,
            DiscardKind::Unstage => Section::Staged,
        };
        self.server_step(section, at).unwrap_or_else(|| {
            let request = self.request(kind, at);
            Ready::Local(match kind {
                DiscardKind::Restore => Step::Restore(request),
                DiscardKind::Unstage => Step::Unstage(request),
            })
        })
    }

    /// The step for the rows at `at`, when they are a server's.
    fn server_step(&self, section: Section, at: &[usize]) -> Option<Ready> {
        self.place.clone().map(|place| {
            Ready::Server(RemoteStep {
                verb: server_verb(section),
                items: server_request(at.iter().map(|at| &self.items[*at])),
                place,
            })
        })
    }

    /// Prepare the next step, or finish. Never runs while a step is out.
    fn advance(&mut self) {
        if self.ready.is_some() || self.flight.is_some() {
            return;
        }
        if self.failed {
            for result in &mut self.results {
                result.get_or_insert(Outcome::NotAttempted);
            }
            self.next = Stage::Done;
            return;
        }
        loop {
            match self.next {
                Stage::Restore => {
                    self.next = Stage::Unstage;
                    let at = self.indices(Section::Changes);
                    if !at.is_empty() {
                        let step = self.step(DiscardKind::Restore, &at);
                        self.ready = Some((Stage::Restore, at, step));
                        return;
                    }
                }
                Stage::Unstage => {
                    self.next = Stage::Delete;
                    let at = self.unstage_indices();
                    if !at.is_empty() {
                        let step = self.step(DiscardKind::Unstage, &at);
                        self.ready = Some((Stage::Unstage, at, step));
                        return;
                    }
                }
                Stage::Delete => {
                    self.next = Stage::Done;
                    let at = self.delete_indices();
                    if !at.is_empty() {
                        let step = self
                            .server_step(Section::Untracked, &at)
                            .unwrap_or_else(|| Ready::Local(self.deletion(&at)));
                        self.ready = Some((Stage::Delete, at, step));
                        return;
                    }
                }
                Stage::Done => return,
            }
        }
    }

    /// The removal of the untracked rows at `at` on this machine.
    fn deletion(&self, at: &[usize]) -> Step {
        let request = UntrackedRequest {
            root: self.root.clone(),
            targets: at
                .iter()
                .map(|at| UntrackedTarget {
                    path: self.items[*at].path.clone(),
                    state: self.items[*at]
                        .local_state()
                        .unwrap_or_else(RecordedState::unreadable),
                })
                .collect(),
        };
        let modes = at
            .iter()
            .map(|at| self.items[*at].mode.unwrap_or(Mode::Permanent))
            .collect();
        Step::Delete {
            request,
            modes,
            confirmation: self.confirmation,
        }
    }

    /// The staged rows still to unstage. A path whose restore was skipped, or
    /// was written but is still changed, keeps its staged change, a rename
    /// with it as a pair.
    fn unstage_indices(&mut self) -> Vec<usize> {
        let mut held: HashMap<ExactPath, Outcome> = HashMap::new();
        for (item, result) in self.items.iter().zip(&self.results) {
            if item.section != Section::Changes {
                continue;
            }
            match result {
                Some(Outcome::Core(PathOutcome::Skipped(_))) => {
                    held.insert(item.key.clone(), Outcome::HeldSkipped);
                }
                Some(Outcome::Core(PathOutcome::StillChanged)) => {
                    held.insert(item.key.clone(), Outcome::HeldStillChanged);
                }
                _ => {}
            }
        }
        let mut at = Vec::new();
        for index in self.indices(Section::Staged) {
            let item = &self.items[index];
            let cause = held
                .get(&item.key)
                .or_else(|| item.original_key.as_ref().and_then(|path| held.get(path)));
            match cause {
                Some(outcome) => self.results[index] = Some(outcome.clone()),
                None => at.push(index),
            }
        }
        at
    }

    /// The untracked rows still to delete. A path that a staged row names, as
    /// its path or its previous path, is tracked again by the unstage and is
    /// left alone, as it is when that row was not unstaged.
    fn delete_indices(&mut self) -> Vec<usize> {
        let mut staged: HashMap<ExactPath, Outcome> = HashMap::new();
        for (item, result) in self.items.iter().zip(&self.results) {
            if item.section != Section::Staged {
                continue;
            }
            let outcome = if matches!(result, Some(Outcome::Core(PathOutcome::Done))) {
                Outcome::NowTracked
            } else {
                Outcome::StillStaged
            };
            for path in std::iter::once(&item.key).chain(&item.original_key) {
                staged.insert(path.clone(), outcome.clone());
            }
        }
        let mut at = Vec::new();
        for index in self.indices(Section::Untracked) {
            match staged.get(&self.items[index].key) {
                Some(outcome) => self.results[index] = Some(outcome.clone()),
                None => at.push(index),
            }
        }
        at
    }

    /// The next step, when it is one that `wanted` takes.
    fn take_step<T>(&mut self, wanted: impl Fn(Ready) -> Result<T, Ready>) -> Option<T> {
        if self.flight.is_some() {
            return None;
        }
        let (stage, at, step) = self.ready.take()?;
        match wanted(step) {
            Ok(step) => {
                self.flight = Some((stage, at));
                Some(step)
            }
            Err(other) => {
                self.ready = Some((stage, at, other));
                None
            }
        }
    }

    fn bounded(message: &str) -> String {
        sanitize_display(message, MESSAGE_CHARS)
    }

    /// Keep what git said beside what earlier steps were told.
    fn say(&mut self, message: &str) {
        let message = Self::bounded(message);
        if !message.is_empty()
            && self.messages.len() < MAX_MESSAGES
            && !self.messages.contains(&message)
        {
            self.messages.push(message);
        }
    }

    /// The step that is out was not started, for this reason: nothing of it
    /// was touched and no later step runs.
    fn not_started(&mut self, reason: &str) {
        let Some((_, at)) = self.flight.take() else {
            return;
        };
        self.stop(&at, reason, Outcome::NotAttempted);
        self.advance();
    }

    /// The rows of the step that is out, when it is `stage`.
    fn landed(&mut self, stage: Stage) -> Option<Vec<usize>> {
        self.flight
            .take_if(|(flying, _)| *flying == stage)
            .map(|(_, at)| at)
    }

    /// The server's outcome of the restore or unstage, one per target in order.
    fn report_in_order(&mut self, stage: Stage, outcomes: &[PathOutcome], message: Option<&str>) {
        let Some(at) = self.landed(stage) else {
            return;
        };
        if let Some(message) = message {
            self.say(message);
        }
        for (position, index) in at.into_iter().enumerate() {
            self.results[index] = Some(
                outcomes
                    .get(position)
                    .map_or(Outcome::Unknown, |outcome| Outcome::Core(*outcome)),
            );
        }
        self.failed = at_failed(&self.results);
        self.advance();
    }

    /// The connection was lost, or the server lost the step: what is not
    /// reported yet is unknown.
    fn lost(&mut self, reason: &str) {
        let Some((_, at)) = self.flight.take() else {
            return;
        };
        self.reread = true;
        self.stop(&at, reason, Outcome::Unknown);
        for result in &mut self.results {
            result.get_or_insert(Outcome::Unknown);
        }
        self.advance();
    }

    fn report(&mut self, stage: Stage, outcome: DiscardOutcome) {
        let Some(at) = self.landed(stage) else {
            return;
        };
        match outcome {
            DiscardOutcome::Finished(DiscardReport { paths, message }) => {
                if let Some(message) = &message {
                    self.say(message);
                }
                let found: HashMap<&Path, PathOutcome> = paths
                    .iter()
                    .map(|result| (result.path.as_path(), result.outcome))
                    .collect();
                for index in at {
                    let outcome = found.get(self.items[index].path.as_path());
                    self.results[index] =
                        Some(outcome.map_or(Outcome::Unknown, |outcome| Outcome::Core(*outcome)));
                }
                self.failed = at_failed(&self.results);
            }
            DiscardOutcome::Refused { message } => self.stop(&at, &message, Outcome::Stopped),
            DiscardOutcome::FileFilters => {
                self.stop(&at, DISCARD_FILE_FILTERS_MESSAGE, Outcome::Stopped);
            }
            DiscardOutcome::Invalid { reason } => self.stop(&at, &reason, Outcome::Stopped),
            DiscardOutcome::Unavailable { reason } => self.stop(&at, &reason, Outcome::Unknown),
            DiscardOutcome::Unknown { reason } => {
                self.reread = true;
                self.stop(&at, &reason, Outcome::Unknown);
            }
        }
        self.advance();
    }

    fn stop(&mut self, at: &[usize], message: &str, outcome: Outcome) {
        self.say(message);
        self.failed = true;
        for index in at {
            self.results[*index] = Some(outcome.clone());
        }
    }

    fn deleted(&mut self, outcomes: Vec<UntrackedOutcome>) {
        let Some(at) = self.landed(Stage::Delete) else {
            return;
        };
        for (position, index) in at.into_iter().enumerate() {
            let result = match outcomes.get(position) {
                Some(UntrackedOutcome::Trashed) => Outcome::Trashed,
                Some(UntrackedOutcome::Deleted) => Outcome::Deleted,
                Some(UntrackedOutcome::Skipped(reason)) => Outcome::UntrackedSkipped(*reason),
                Some(UntrackedOutcome::TrashUnavailable) => Outcome::Kept,
                Some(UntrackedOutcome::Refused(message)) => {
                    Outcome::UntrackedRefused(Self::bounded(message))
                }
                Some(UntrackedOutcome::Failed(message)) => {
                    Outcome::UntrackedFailed(Self::bounded(message))
                }
                Some(UntrackedOutcome::NotAttempted) => Outcome::NotAttempted,
                Some(UntrackedOutcome::Unknown) | None => {
                    self.reread = true;
                    Outcome::UntrackedUnknown
                }
            };
            self.results[index] = Some(result);
        }
        self.advance();
    }

    fn finished(&self) -> bool {
        self.ready.is_none() && self.flight.is_none() && self.next == Stage::Done
    }

    fn summary(&self) -> Summary {
        let mut sections = Vec::new();
        for section in [Section::Changes, Section::Staged, Section::Untracked] {
            let entries: Vec<Entry> = self
                .items
                .iter()
                .zip(&self.results)
                .filter(|(item, _)| item.section == section)
                .map(|(item, result)| Entry {
                    name: item.name.clone(),
                    outcome: result.clone().unwrap_or(Outcome::NotAttempted),
                })
                .collect();
            if !entries.is_empty() {
                sections.push(SectionResult { section, entries });
            }
        }
        Summary {
            sections,
            messages: self.messages.clone(),
            reread: self.reread,
        }
    }
}

fn at_failed(results: &[Option<Outcome>]) -> bool {
    results.iter().any(|result| {
        matches!(
            result,
            Some(
                Outcome::Core(
                    PathOutcome::NotDone
                        | PathOutcome::Incomplete { .. }
                        | PathOutcome::NotAttempted
                        | PathOutcome::Unknown
                ) | Outcome::Unknown
            )
        )
    })
}

#[derive(Debug, Clone)]
struct Entry {
    name: String,
    outcome: Outcome,
}

#[derive(Debug, Clone)]
struct SectionResult {
    section: Section,
    entries: Vec<Entry>,
}

/// What a discard did, path by path and section by section.
#[derive(Debug, Clone)]
pub struct Summary {
    sections: Vec<SectionResult>,
    messages: Vec<String>,
    reread: bool,
}

impl Summary {
    fn count(&self) -> usize {
        self.sections
            .iter()
            .map(|section| section.entries.len())
            .sum()
    }

    /// Everything that was confirmed was done.
    pub fn is_complete(&self) -> bool {
        self.sections
            .iter()
            .flat_map(|section| &section.entries)
            .all(|entry| entry.outcome.category() == Category::Done)
    }

    /// Something happened that status must be read again to know.
    pub const fn reread(&self) -> bool {
        self.reread
    }

    /// Everything was done and nothing was said about it.
    fn is_silent(&self) -> bool {
        self.is_complete() && self.messages.is_empty()
    }

    /// The text for the one row of a single discard, with what git said, or
    /// `None` when it is done and nothing was said.
    pub fn row_text(&self) -> Option<String> {
        if self.count() != 1 || self.is_silent() {
            return None;
        }
        let section = self.sections.first()?;
        let entry = section.entries.first()?;
        let mut text = entry.outcome.text(section.section);
        for message in &self.messages {
            text.push(' ');
            text.push_str(message);
        }
        Some(text)
    }

    /// The name of the one row of a single discard.
    fn single_name(&self) -> Option<&str> {
        (self.count() == 1)
            .then(|| self.sections.first())
            .flatten()
            .and_then(|section| section.entries.first())
            .map(|entry| entry.name.as_str())
    }

    /// The result as lines of text: per section what was done, skipped, not
    /// done, not attempted or unknown, the names with their reasons, and
    /// git's messages.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for section in &self.sections {
            let mut counts = [0_usize; 5];
            for entry in &section.entries {
                counts[entry.outcome.category() as usize] += 1;
            }
            let title = section.section.title();
            if counts[Category::NotAttempted as usize] == section.entries.len() {
                lines.push(format!("{title}: not attempted"));
            } else {
                let labels = ["done", "skipped", "not done", "not attempted", "unknown"];
                let parts: Vec<String> = counts
                    .iter()
                    .zip(labels)
                    .filter(|(count, _)| **count > 0)
                    .map(|(count, label)| format!("{count} {label}"))
                    .collect();
                lines.push(format!("{title}: {}", parts.join(", ")));
            }
            let listed: Vec<&Entry> = section
                .entries
                .iter()
                .filter(|entry| entry.outcome.category() != Category::Done)
                .collect();
            for entry in listed.iter().take(NAMED_PER_SECTION) {
                lines.push(format!(
                    "  {}: {}",
                    entry.name,
                    entry.outcome.text(section.section)
                ));
            }
            if listed.len() > NAMED_PER_SECTION {
                lines.push(format!("  and {} more", listed.len() - NAMED_PER_SECTION));
            }
        }
        lines.extend(self.messages.iter().cloned());
        lines
    }
}

// --- the surfaces -----------------------------------------------------------------

/// Where a result is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Surface {
    /// Texts for rows that are visible.
    pub rows: Vec<(RowRef, String)>,
    /// A dismissible notice for the explorer card, when no row can show it.
    pub notice: Option<String>,
}

struct Finished {
    summary: Summary,
    rows: Vec<RowRef>,
}

// --- ids and geometry -------------------------------------------------------------

/// The widget ids of the discard controls of one explorer.
#[derive(Debug, Clone, Copy)]
pub struct DiscardIds {
    scope: egui::Id,
}

impl DiscardIds {
    /// Ids under `scope`, the explorer's widget scope.
    pub const fn new(scope: egui::Id) -> Self {
        Self { scope }
    }

    /// The Undo button of a row.
    pub fn undo(&self, row: &RowRef) -> egui::Id {
        self.scope.with(("discard-undo", row))
    }

    /// The check of a row that asks.
    pub fn confirm(&self, row: &RowRef) -> egui::Id {
        self.scope.with(("discard-confirm", row))
    }

    /// The x of a row that asks.
    pub fn cancel(&self, row: &RowRef) -> egui::Id {
        self.scope.with(("discard-cancel", row))
    }

    /// The dismiss action of the message of a row.
    pub fn dismiss(&self, row: &RowRef) -> egui::Id {
        self.scope.with(("discard-dismiss", row))
    }

    /// The `Undo all changes` action of the git view's first group line.
    pub fn undo_all(&self) -> egui::Id {
        self.scope.with("discard-undo-all")
    }

    /// The dismiss action of the notice in the explorer card.
    pub fn notice_dismiss(&self) -> egui::Id {
        self.scope.with("discard-notice-dismiss")
    }

    /// A control of the dialog: `scrim`, `card`, `confirm` or `cancel`.
    pub fn dialog(&self, action: &str) -> egui::Id {
        self.scope.with(("discard-dialog", action))
    }
}

/// Where the git view puts the right side of one row.
#[derive(Debug, Clone, Copy)]
pub struct Slot {
    /// The row's rectangle: at least [`BUTTON`] tall, which is also its clip.
    pub rect: Rect,
    /// Where the row's text starts.
    pub text_left: f32,
    /// The right edge of the controls: just before the status dot.
    pub controls_right: f32,
    /// The widget id of the row, whose keyboard focus reveals the button.
    pub row_id: egui::Id,
    /// Keyboard focus is in the row: on its widget or on one of its buttons,
    /// read by [`Discards::keyboard_in_row`] before the row's widget is
    /// registered, because Tab takes focus off the row there.
    pub keyboard: bool,
    /// Another write of the tab runs: every Undo is disabled.
    pub gate_busy: bool,
}

/// What painting a row's right side decided.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowPaint {
    /// Where the controls start; nothing of the row lies right of it.
    pub left: f32,
    /// How far the row's own text may reach.
    pub text_right: f32,
    /// The module painted the row's text (a question or a message): the git
    /// view paints no path text.
    pub replaced: bool,
}

/// What the dialog painted and was answered with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DialogOutput {
    /// The card, when the dialog was painted.
    pub rect: Option<Rect>,
    /// What the user chose this frame.
    pub choice: Option<DialogChoice>,
}

// --- the machine ------------------------------------------------------------------

/// The discard state of one tab's git view.
pub struct Discards {
    place: Place,
    windows: bool,
    /// The rows, and everything asked about them, are a server's.
    server: bool,
    root: PathBuf,
    toplevel: Option<PathBuf>,
    /// The same of a server.
    server_place: Option<DiscardPlace>,
    /// Why Undo is shown but cannot be used.
    unavailable: Option<&'static str>,
    /// It is not known yet which of the rows can be undone.
    listing: bool,
    /// Another write of the tab really runs: nothing is asked or confirmed.
    busy_elsewhere: bool,
    unsaved: BTreeSet<ExactPath>,
    rows: Vec<RowView>,
    next_ticket: u64,
    inline: Option<Inline>,
    dialog: Option<Dialog>,
    run: Option<Run>,
    finished: Option<Finished>,
    effects: VecDeque<Effect>,
    remote_effects: VecDeque<RemoteEffect>,
}

impl Discards {
    /// A state with nothing asked. `windows` words the trash as the Recycle
    /// Bin.
    pub fn new(place: Place, windows: bool) -> Self {
        Self {
            place,
            windows,
            server: false,
            root: PathBuf::new(),
            toplevel: None,
            server_place: None,
            unavailable: None,
            listing: false,
            busy_elsewhere: false,
            unsaved: BTreeSet::new(),
            rows: Vec::new(),
            next_ticket: 1,
            inline: None,
            dialog: None,
            run: None,
            finished: None,
            effects: VecDeque::new(),
            remote_effects: VecDeque::new(),
        }
    }

    /// A state whose rows are a server's: what it asks and what it does is the
    /// server's to answer, by the exact bytes of the paths, and its untracked
    /// files are deleted permanently there, so no trash is asked about.
    pub fn for_server() -> Self {
        Self {
            server: true,
            ..Self::new(Place::Ssh, false)
        }
    }

    /// Where the server's rows are. Questions about another place close; a
    /// discard that runs keeps the one it was confirmed for.
    pub fn set_server_place(&mut self, place: Option<DiscardPlace>) {
        if self.server_place != place {
            self.server_place = place;
            self.close_questions();
        }
    }

    /// Show Undo disabled with this reason, or let it be used.
    pub fn set_unavailable(&mut self, reason: Option<&'static str>) {
        if self.unavailable != reason {
            self.unavailable = reason;
            self.close_questions();
        }
    }

    /// It is not known yet which of the rows can be undone: an Undo all waits,
    /// so that it never leaves a row out that only was not known.
    pub fn set_listing(&mut self, listing: bool) {
        self.listing = listing;
    }

    /// Whether Undo can be used where it is shown.
    pub const fn is_available(&self) -> bool {
        self.unavailable.is_none()
    }

    /// Whether a question about `row` can be asked here.
    const fn can_ask(&self, row: &RowView) -> bool {
        row.server.is_some() == self.server
            && (!self.server || self.server_place.is_some())
            && self.unavailable.is_none()
    }

    /// Ask for what an open question needs.
    fn want(&mut self, effect: Effect) {
        self.effects.push_back(effect);
    }

    /// The question is over.
    fn close(&mut self, ticket: Ticket) {
        if self.server {
            self.remote_effects
                .push_back(RemoteEffect::Close { ticket });
        } else {
            self.want(Effect::Close { ticket });
        }
    }

    /// Ask for the state of the files of `items`.
    fn record_states<'a>(&mut self, ticket: Ticket, items: impl Iterator<Item = &'a Item>) {
        let items = items.filter(|item| item.needs_record());
        if self.server {
            let mut known = HashSet::new();
            let paths: Vec<GitPath> = items
                .filter_map(|item| item.server.as_ref())
                .map(|server| &server.path)
                .filter(|path| known.insert(*path))
                .cloned()
                .collect();
            if !paths.is_empty() {
                self.remote_effects
                    .push_back(RemoteEffect::Record { ticket, paths });
            }
        } else {
            let paths: Vec<PathBuf> = items.map(|item| item.path.clone()).collect();
            if !paths.is_empty() {
                self.want(Effect::Record { ticket, paths });
            }
        }
    }

    /// The explorer root relative to the top level of the working tree; empty
    /// when it is the top level.
    pub fn set_root(&mut self, root: PathBuf) {
        if self.root != root {
            self.root = root;
            self.close_questions();
        }
    }

    /// The top level of the working tree that paths are relative to. Questions
    /// about another one close; a discard that runs keeps the one it was
    /// confirmed for ([`Self::run_toplevel`]).
    pub fn set_toplevel(&mut self, toplevel: &Path) {
        if self.toplevel.as_deref() != Some(toplevel) {
            self.toplevel = Some(toplevel.to_path_buf());
            self.close_questions();
        }
    }

    /// The top level the running discard was confirmed for.
    pub fn run_toplevel(&self) -> Option<&Path> {
        self.run.as_ref()?.toplevel.as_deref()
    }

    /// Close what is asked, with nothing changed.
    pub fn close_questions(&mut self) {
        self.cancel();
        self.cancel_undo_all();
    }

    /// Another write of the tab, a branch operation or a discard of a root that
    /// was replaced, runs or has ended: while it runs nothing is asked and
    /// nothing is confirmed.
    pub fn set_busy_elsewhere(&mut self, busy: bool) {
        if self.busy_elsewhere == busy {
            return;
        }
        self.busy_elsewhere = busy;
        if let Some(dialog) = &mut self.dialog {
            dialog.busy = busy;
            dialog.refresh();
        }
    }

    /// The absolute paths of the files open with unsaved edits.
    pub fn set_unsaved(&mut self, unsaved: BTreeSet<PathBuf>) {
        self.unsaved = unsaved.iter().map(|path| ExactPath::local(path)).collect();
    }

    /// The file of a server open with unsaved edits.
    pub fn set_unsaved_on_server(&mut self, unsaved: Option<&RemotePath>) {
        self.unsaved = unsaved.map(ExactPath::remote).into_iter().collect();
    }

    /// The rows the git view lists now, for the header action.
    pub fn set_rows(&mut self, rows: &[RowView]) {
        self.rows = rows.to_vec();
        // A question about a row the git view no longer lists asks nothing.
        if self
            .inline
            .as_ref()
            .is_some_and(|inline| !self.rows.iter().any(|row| row.row_ref() == inline.item.row))
        {
            self.cancel();
        }
    }

    /// Whether the Undo all action is shown: a row offers Undo, or an Undo all
    /// is running.
    pub fn undo_all_shown(&self) -> bool {
        RowView::any_undo(&self.rows) || self.undo_all_running()
    }

    /// Forget everything: the root changed, so a question, the dialog, the
    /// result and a run that waits for an answer belong to nothing now. What
    /// git is still writing is not stopped; its answer is dropped.
    pub fn abandon(&mut self) {
        self.close_questions();
        self.finished = None;
        self.run = None;
    }

    /// Where the running discard was confirmed on a server.
    pub fn run_place(&self) -> Option<&DiscardPlace> {
        self.run.as_ref()?.place.as_ref()
    }

    /// Whether the dialog is open.
    pub const fn dialog_open(&self) -> bool {
        self.dialog.is_some()
    }

    fn ticket(&mut self) -> Ticket {
        let ticket = Ticket(self.next_ticket);
        self.next_ticket += 1;
        ticket
    }

    /// The next thing the workbench is asked to do.
    pub fn take_effect(&mut self) -> Option<Effect> {
        self.effects.pop_front()
    }

    /// The next thing the server is asked for.
    pub fn take_remote_effect(&mut self) -> Option<RemoteEffect> {
        self.remote_effects.pop_front()
    }

    /// Whether a discard runs, whatever it was started from.
    pub const fn is_busy(&self) -> bool {
        self.run.is_some()
    }

    /// Whether the running discard is an Undo all.
    pub fn undo_all_running(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|run| matches!(run.origin, Origin::All))
    }

    /// The running discard has passed its soft deadline: show it as still
    /// running. It is never ended by a time limit.
    pub fn still_running(&mut self) {
        if let Some(run) = &mut self.run {
            run.pending = true;
        }
    }

    /// Whether the running discard is shown as still running.
    pub fn is_still_running(&self) -> bool {
        self.run.as_ref().is_some_and(|run| run.pending)
    }

    // --- the inline question ---

    /// Ask the inline question of `row`. Refused, starting nothing, for a row
    /// that offers no Undo, while a discard runs or while the dialog is open.
    pub fn ask(&mut self, row: &RowView) -> bool {
        if !row.offers_undo()
            || !self.can_ask(row)
            || self.run.is_some()
            || self.busy_elsewhere
            || self.dialog.is_some()
        {
            return false;
        }
        self.cancel();
        self.finished = None;
        let ticket = self.ticket();
        let item = Item::new(row, &self.root, &self.unsaved, self.place);
        self.record_states(ticket, std::iter::once(&item));
        if item.section == Section::Untracked && self.place == Place::Local {
            self.want(Effect::ProbeTrash {
                ticket,
                paths: vec![row.path.clone()],
            });
        }
        self.inline = Some(Inline {
            ticket,
            item,
            staged_lost: row.section == Section::Staged && row.working_missing,
            focus_pending: true,
            late: false,
            arming: Arming::default(),
        });
        true
    }

    /// What the inline question shows, when one is open.
    pub fn inline(&self) -> Option<InlineView> {
        let inline = self.inline.as_ref()?;
        Some(InlineView {
            row: inline.item.row.clone(),
            question: inline.ask(self.windows).question(&inline.item.name),
            confirm_tooltip: inline.confirm_tooltip(self.windows),
            unsaved: inline.item.unsaved,
            probing: !inline.can_confirm(),
            can_confirm: inline.can_confirm() && !self.busy_elsewhere,
        })
    }

    /// Whether the painted check, or `Undo All`, acts: it has been seen for
    /// [`ARMING_DELAY`].
    pub fn is_armed(&self) -> bool {
        match (&self.dialog, &self.inline) {
            (Some(dialog), _) => dialog.arming.is_armed(),
            (None, Some(inline)) => inline.arming.is_armed(),
            (None, None) => false,
        }
    }

    /// Close the inline question with nothing changed.
    pub fn cancel(&mut self) {
        if let Some(inline) = self.inline.take() {
            self.close(inline.ticket);
        }
    }

    /// The check: start the discard of the open question. Acts only when the
    /// state of the file and the trash are known.
    pub fn confirm(&mut self) -> bool {
        let Some(inline) = &self.inline else {
            return false;
        };
        if !inline.can_confirm() || self.run.is_some() || self.busy_elsewhere {
            return false;
        }
        let Some(inline) = self.inline.take() else {
            return false;
        };
        self.close(inline.ticket);
        let confirmation = self.ticket();
        let items = vec![inline.item.clone()];
        self.start(Origin::Row(Box::new(inline)), items, confirmation);
        true
    }

    fn start(&mut self, origin: Origin, items: Vec<Item>, confirmation: Ticket) {
        self.finished = None;
        self.run = Some(Run::new(
            origin,
            self.root.clone(),
            self.toplevel.clone(),
            self.server_place.clone(),
            items,
            confirmation,
        ));
        self.settle();
    }

    /// The states of the working files of question `ticket`, in the order they
    /// were asked for.
    pub fn recorded(&mut self, ticket: Ticket, states: Vec<RecordedState>) {
        if let Some(inline) = &mut self.inline {
            if inline.ticket == ticket {
                inline.item.state = states.into_iter().next().map(Recorded::Local);
            }
            return;
        }
        if let Some(dialog) = &mut self.dialog {
            if dialog.ticket == ticket && dialog.record_pending {
                let mut states = states.into_iter().map(Recorded::Local);
                for item in dialog.items.iter_mut().filter(|item| item.needs_record()) {
                    item.state = states.next();
                }
                dialog.record_pending = false;
                dialog.refresh();
            }
        }
    }

    /// What the server recorded of the files of question `ticket`.
    pub fn remote_recorded(
        &mut self,
        ticket: Ticket,
        records: impl IntoIterator<Item = (GitPath, DiscardRecord)>,
    ) {
        let records: HashMap<GitPath, DiscardRecord> = records.into_iter().collect();
        let state = |item: &Item| {
            let record = records.get(&item.server.as_ref()?.path)?;
            Some(Recorded::Server(record.clone()))
        };
        if let Some(inline) = self.inline.as_mut().filter(|i| i.ticket == ticket) {
            inline.item.state = state(&inline.item);
            return;
        }
        let Some(dialog) = self.dialog.as_mut().filter(|d| d.ticket == ticket) else {
            return;
        };
        if !dialog.record_pending {
            return;
        }
        for item in dialog.items.iter_mut().filter(|item| item.needs_record()) {
            item.state = state(item);
        }
        dialog.record_pending = false;
        dialog.bound_requests();
        dialog.refresh();
    }

    /// Nothing can be recorded or asked for question `ticket`, for this reason:
    /// the dialog offers only `Cancel`, and a row's question closes with it.
    pub fn remote_refused(&mut self, ticket: Ticket, reason: &str) {
        if let Some(dialog) = self.dialog.as_mut().filter(|d| d.ticket == ticket) {
            dialog.blocked = Some(sanitize_display(reason, MESSAGE_CHARS));
            dialog.refresh();
        }
        if self
            .inline
            .as_ref()
            .is_some_and(|inline| inline.ticket == ticket)
        {
            let Some(inline) = self.inline.take() else {
                return;
            };
            self.close(ticket);
            self.finished = Some(Finished {
                rows: vec![inline.item.row],
                summary: Summary {
                    sections: vec![SectionResult {
                        section: inline.item.section,
                        entries: vec![Entry {
                            name: inline.item.name,
                            outcome: Outcome::NotAttempted,
                        }],
                    }],
                    messages: vec![sanitize_display(reason, MESSAGE_CHARS)],
                    reread: false,
                },
            });
        }
    }

    /// Whether the trash can take each file of question `ticket`, in the order
    /// they were asked for.
    pub fn trash_known(&mut self, ticket: Ticket, usable: Vec<bool>) {
        let mode = |usable: bool| {
            if usable {
                Mode::Trash
            } else {
                Mode::Permanent
            }
        };
        if let Some(inline) = &mut self.inline {
            if inline.ticket == ticket {
                if let Some(usable) = usable.first() {
                    inline.item.mode = Some(mode(*usable));
                }
            }
            return;
        }
        if let Some(dialog) = &mut self.dialog {
            if dialog.ticket == ticket && dialog.trash_pending {
                let mut usable = usable.into_iter();
                for item in dialog
                    .items
                    .iter_mut()
                    .filter(|item| item.section == Section::Untracked && item.mode.is_none())
                {
                    item.mode = Some(mode(usable.next().unwrap_or(false)));
                }
                dialog.trash_pending = false;
                dialog.refresh();
            }
        }
    }

    // --- the dialog ---

    /// Open the Undo all dialog for `rows`. Refused while a discard runs or
    /// when no row offers Undo.
    pub fn open_undo_all(&mut self, rows: &[RowView]) -> bool {
        if self.run.is_some()
            || self.busy_elsewhere
            || self.listing
            || !RowView::any_undo(rows)
            || !rows
                .iter()
                .all(|row| !row.offers_undo() || self.can_ask(row))
        {
            return false;
        }
        self.cancel();
        self.cancel_undo_all();
        self.finished = None;
        let ticket = self.ticket();
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        let mut total = 0;
        for row in rows {
            if !seen.insert(row.row_ref()) {
                continue;
            }
            total += 1;
            if row.offers_undo() {
                items.push(Item::new(row, &self.root, &self.unsaved, self.place));
            }
        }
        let record_pending = items.iter().any(Item::needs_record);
        let probe: Vec<PathBuf> = rows
            .iter()
            .filter(|row| {
                row.section == Section::Untracked && row.offers_undo() && self.place == Place::Local
            })
            .map(|row| row.path.clone())
            .collect();
        let mut dialog = Dialog {
            ticket,
            unchanged: total - items.len(),
            record_pending,
            trash_pending: !probe.is_empty(),
            checks: Checking::Pending,
            blocked: None,
            windows: self.windows,
            place: self.place,
            busy: false,
            opened_frame: None,
            anchor: None,
            arming: Arming::default(),
            view: DialogState {
                title: UNDO_ALL_TITLE.to_owned(),
                lines: Vec::new(),
                warnings: Vec::new(),
                unsaved: Vec::new(),
                unsaved_note: String::new(),
                counts: Counts::default(),
                can_confirm: false,
                busy: false,
                pending: true,
                cancel_only: false,
                refusal: None,
            },
            items,
        };
        if self.server {
            dialog.bound_requests();
        }
        dialog.refresh();
        // What exceeds a bound is refused before anything is sent.
        if dialog.blocked.is_none() {
            self.record_states(ticket, dialog.items.iter());
            if !probe.is_empty() {
                self.want(Effect::ProbeTrash {
                    ticket,
                    paths: probe,
                });
            }
            if self.server {
                self.remote_effects
                    .push_back(RemoteEffect::Checks { ticket });
            } else {
                self.want(Effect::Checks { ticket });
            }
        }
        self.dialog = Some(dialog);
        true
    }

    /// What the dialog says and offers, when it is open.
    pub fn dialog(&self) -> Option<&DialogState> {
        self.dialog.as_ref().map(|dialog| &dialog.view)
    }

    /// The answer of the checks of the discard core for the dialog.
    pub fn checks_done(&mut self, ticket: Ticket, checks: Checks) {
        if let Some(dialog) = &mut self.dialog {
            if dialog.ticket == ticket {
                dialog.checks = match checks {
                    Checks::Passed => Checking::Passed,
                    Checks::RestoreRefused(message) => {
                        Checking::Refused(sanitize_display(&message, MESSAGE_CHARS))
                    }
                };
                dialog.refresh();
            }
        }
    }

    /// `Undo All`: start the discard. Acts only when nothing is pending and
    /// nothing is refused.
    pub fn confirm_undo_all(&mut self) -> bool {
        if self.run.is_some() || !self.dialog.as_ref().is_some_and(|d| d.view.can_confirm) {
            return false;
        }
        let Some(dialog) = self.dialog.take() else {
            return false;
        };
        self.close(dialog.ticket);
        let confirmation = self.ticket();
        self.start(Origin::All, dialog.items, confirmation);
        true
    }

    /// `Cancel` or Escape: close the dialog with nothing changed.
    pub fn cancel_undo_all(&mut self) {
        if let Some(dialog) = self.dialog.take() {
            self.close(dialog.ticket);
        }
    }

    // --- the steps ---

    /// The next step of the running discard, once the one before it answered.
    pub fn next_step(&mut self) -> Option<Step> {
        self.run.as_mut()?.take_step(|step| match step {
            Ready::Local(step) => Ok(step),
            Ready::Server(_) => Err(step),
        })
    }

    /// The next step of a discard on a server, once the one before it answered.
    pub fn next_remote_step(&mut self) -> Option<RemoteStep> {
        self.run.as_mut()?.take_step(|step| match step {
            Ready::Server(step) => Ok(step),
            Ready::Local(_) => Err(step),
        })
    }

    /// The server's outcomes of the restore or the unstage, one per target in
    /// order, and git's message.
    pub fn remote_written(
        &mut self,
        verb: DiscardVerb,
        outcomes: &[PathOutcome],
        message: Option<&str>,
    ) {
        let stage = match verb {
            DiscardVerb::Restore => Stage::Restore,
            DiscardVerb::Unstage => Stage::Unstage,
            _ => return,
        };
        if let Some(run) = &mut self.run {
            run.report_in_order(stage, outcomes, message);
        }
        self.settle();
    }

    /// The deletion on the server was refused as a whole, for this reason.
    pub fn deletion_refused(&mut self, reason: &str) {
        if let Some(run) = &mut self.run {
            let count = run.flight.as_ref().map_or(0, |(_, at)| at.len());
            run.deleted(vec![UntrackedOutcome::Refused(reason.to_owned()); count]);
        }
        self.settle();
    }

    /// What became of the step that is out, and of every later one, is not
    /// known: the connection was lost, or its answer.
    pub fn remote_lost(&mut self, reason: &str) {
        if let Some(run) = &mut self.run {
            run.lost(reason);
        }
        self.settle();
    }

    /// The outcome of the restore step.
    pub fn restored(&mut self, outcome: DiscardOutcome) {
        if let Some(run) = &mut self.run {
            run.report(Stage::Restore, outcome);
        }
        self.settle();
    }

    /// The outcome of the unstage step.
    pub fn unstaged(&mut self, outcome: DiscardOutcome) {
        if let Some(run) = &mut self.run {
            run.report(Stage::Unstage, outcome);
        }
        self.settle();
    }

    /// The outcomes of the deletion step, one per target in order.
    pub fn deleted(&mut self, outcomes: Vec<UntrackedOutcome>) {
        if let Some(run) = &mut self.run {
            run.deleted(outcomes);
        }
        self.settle();
    }

    /// The step that was taken could not be started, for this reason: the
    /// result says that it was not attempted.
    pub fn not_started(&mut self, reason: &str) {
        if let Some(run) = &mut self.run {
            run.not_started(reason);
        }
        self.settle();
    }

    /// Finish the run when it has no step left: report it, or, for a row whose
    /// move to the trash was found unavailable, ask again permanently.
    fn settle(&mut self) {
        if !self.run.as_ref().is_some_and(Run::finished) {
            return;
        }
        let Some(run) = self.run.take() else {
            return;
        };
        if let Origin::Row(inline) = &run.origin {
            let kept = matches!(run.results.first(), Some(Some(Outcome::Kept)));
            if kept && inline.item.mode == Some(Mode::Trash) {
                // A new question: what it would delete is recorded anew, and
                // it takes no focus from what the user went on with.
                let mut again = (**inline).clone();
                again.ticket = self.ticket();
                again.item.mode = Some(Mode::Permanent);
                again.item.state = None;
                again.focus_pending = false;
                again.late = true;
                again.arming = Arming::default();
                self.record_states(again.ticket, std::iter::once(&again.item));
                self.inline = Some(again);
                return;
            }
        }
        let rows = match &run.origin {
            Origin::Row(inline) => vec![inline.item.row.clone()],
            Origin::All => Vec::new(),
        };
        self.finished = Some(Finished {
            summary: run.summary(),
            rows,
        });
    }

    /// What the last discard did, until dismissed.
    pub fn result(&self) -> Option<&Summary> {
        self.finished.as_ref().map(|finished| &finished.summary)
    }

    /// Dismiss the result.
    pub fn dismiss_result(&mut self) {
        self.finished = None;
    }

    /// Where the result is shown: in its row while `visible` says the row is,
    /// otherwise as one notice for the explorer card.
    pub fn surface(&self, visible: &dyn Fn(&RowRef) -> bool) -> Surface {
        let none = Surface {
            rows: Vec::new(),
            notice: None,
        };
        let Some(finished) = &self.finished else {
            return none;
        };
        if finished.summary.is_silent() {
            return none;
        }
        if let (Some(row), Some(text)) = (finished.rows.first(), finished.summary.row_text()) {
            if visible(row) {
                return Surface {
                    rows: vec![(row.clone(), text)],
                    notice: None,
                };
            }
            let name = finished.summary.single_name().unwrap_or_default();
            return Surface {
                rows: Vec::new(),
                notice: Some(format!("{name}: {text}")),
            };
        }
        Surface {
            rows: Vec::new(),
            notice: Some(finished.summary.lines().join("\n")),
        }
    }

    fn row_message(&self, row: &RowRef) -> Option<String> {
        let finished = self.finished.as_ref()?;
        finished
            .rows
            .contains(row)
            .then(|| finished.summary.row_text())
            .flatten()
    }

    // --- painting ---

    /// Whether keyboard focus is on `row`'s widget or on one of its buttons.
    /// Call it before registering the row's widget, and pass the answer in
    /// [`Slot::keyboard`].
    pub fn keyboard_in_row(
        ctx: &egui::Context,
        ids: &DiscardIds,
        row: &RowRef,
        row_id: egui::Id,
    ) -> bool {
        ctx.memory(|memory| {
            [
                row_id,
                ids.undo(row),
                ids.confirm(row),
                ids.cancel(row),
                ids.dismiss(row),
            ]
            .iter()
            .any(|id| memory.has_focus(*id))
        })
    }

    /// Paint the right side of one row of the git view: the Undo button on
    /// hover or focus, the inline question with its check and cancel, the busy
    /// state, or the message of the last discard. The git view paints the
    /// rest of the row, its text only up to [`RowPaint::text_right`] and not at
    /// all when [`RowPaint::replaced`].
    pub fn row_ui(
        &mut self,
        ui: &mut Ui,
        ids: &DiscardIds,
        row: &RowView,
        slot: &Slot,
    ) -> RowPaint {
        let row_ref = row.row_ref();
        let mut paint = RowPaint {
            left: slot.controls_right,
            text_right: slot.controls_right,
            replaced: false,
        };
        let center = slot.rect.center().y;
        let running_here = self.run.as_ref().is_some_and(|run| match &run.origin {
            Origin::Row(inline) => inline.item.row == row_ref,
            Origin::All => false,
        });
        let asking_here = self.inline.as_ref().is_some_and(|i| i.item.row == row_ref);
        let has_message = self.row_message(&row_ref).is_some();
        let pointer = ui
            .ctx()
            .input(|input| input.pointer.hover_pos())
            .is_some_and(|position| slot.rect.contains(position));
        // The button must exist for Tab to reach it from the row.
        let show_undo = !running_here
            && !asking_here
            && !has_message
            && row.offers_undo()
            && (pointer || slot.keyboard);
        let cancel_rect = button_rect(slot.controls_right, center);
        let confirm_rect = cancel_rect.translate(egui::vec2(-(BUTTON + BUTTON_GAP), 0.0));
        let undo_reveal = row_button_reveal(ui, ids.undo(&row_ref), show_undo);
        let ask_reveal = row_button_reveal(ui, ids.confirm(&row_ref), asking_here);
        if !show_undo {
            fade_row_glyph(ui, cancel_rect, theme::IconGlyph::Undo, undo_reveal);
        }
        if !asking_here {
            fade_row_glyph(ui, confirm_rect, theme::IconGlyph::Check, ask_reveal);
            fade_row_glyph(ui, cancel_rect, theme::IconGlyph::Close, ask_reveal);
        }
        if running_here {
            let text = if self.is_still_running() {
                STILL_RUNNING
            } else {
                WORKING
            };
            let left = busy_ui(ui, slot.controls_right - TEXT_GAP, center, text);
            paint.left = left;
            paint.text_right = left;
            return paint;
        }
        if asking_here {
            return self.asking_ui(ui, ids, row, slot, ask_reveal);
        }
        if let Some(message) = self.row_message(&row_ref) {
            let dismiss = button_rect(slot.controls_right, center);
            if row_button(
                ui,
                RowButton {
                    id: ids.dismiss(&row_ref),
                    rect: dismiss,
                    glyph: theme::IconGlyph::Close,
                    name: "Dismiss",
                    tooltip: None,
                    tone: theme::ERROR,
                    enabled: true,
                    reveal: 1.0,
                },
            ) {
                self.dismiss_result();
            }
            let right = dismiss.left() - TEXT_GAP;
            let width = (right - slot.text_left).max(1.0);
            theme::paint_ellipsized_centered(
                ui.painter(),
                slot.text_left,
                center,
                message.clone(),
                FontId::proportional(12.5),
                theme::ERROR,
                width,
            );
            ui.interact(
                Rect::from_min_max(
                    egui::pos2(slot.text_left, slot.rect.top()),
                    egui::pos2(right, slot.rect.bottom()),
                ),
                ids.dismiss(&row_ref).with("text"),
                Sense::hover(),
            )
            .on_hover_text(message);
            paint.left = right;
            paint.text_right = right;
            paint.replaced = true;
            return paint;
        }
        if !show_undo {
            return paint;
        }
        let usable = self.unavailable.is_none();
        let enabled = usable && self.run.is_none() && !self.busy_elsewhere && !slot.gate_busy;
        let rect = cancel_rect;
        let label = self.named(row.undo_label().unwrap_or_default());
        let activated = row_button(
            ui,
            RowButton {
                id: ids.undo(&row_ref),
                rect,
                glyph: theme::IconGlyph::Undo,
                name: &label,
                tooltip: (!enabled && usable).then_some(BUSY_MESSAGE),
                tone: theme::TEXT_PRIMARY,
                enabled,
                reveal: undo_reveal,
            },
        );
        if activated {
            self.ask(row);
        }
        paint.left = rect.left() - TEXT_GAP;
        paint.text_right = paint.left;
        paint
    }

    /// The name of an Undo control: with the reason when it cannot be used.
    fn named(&self, label: String) -> String {
        match self.unavailable {
            Some(reason) => format!("{label}. {reason}"),
            None => label,
        }
    }

    fn asking_ui(
        &mut self,
        ui: &mut Ui,
        ids: &DiscardIds,
        row: &RowView,
        slot: &Slot,
        reveal: f32,
    ) -> RowPaint {
        let row_ref = row.row_ref();
        let ctx = ui.ctx().clone();
        let center = slot.rect.center().y;
        let focused = slot.keyboard;
        let Some(inline) = &mut self.inline else {
            return RowPaint {
                left: slot.controls_right,
                text_right: slot.controls_right,
                replaced: false,
            };
        };
        if inline.focus_pending {
            // The safe button takes the keyboard: a key held down after Undo
            // was activated cannot confirm.
            ctx.memory_mut(|memory| memory.request_focus(ids.cancel(&row_ref)));
            inline.focus_pending = false;
        } else if focused {
            inline.late = false;
        }
        // The user is elsewhere and was when the question came.
        let uninvolved = inline.late;
        // Focus moved out of the row: to another widget, or by a press outside
        // it. A press on the row's own controls that takes focus off them (a
        // disabled check) leaves the question open.
        let mine = [
            slot.row_id,
            ids.undo(&row_ref),
            ids.confirm(&row_ref),
            ids.cancel(&row_ref),
        ];
        let elsewhere = !uninvolved
            && ctx
                .memory(|memory| memory.focused())
                .is_some_and(|id| !mine.contains(&id));
        let pressed_outside = ctx.input(|input| {
            input.pointer.any_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|position| !slot.rect.contains(position))
        });
        if elsewhere || (pressed_outside && !uninvolved) {
            self.cancel();
            return RowPaint {
                left: slot.controls_right,
                text_right: slot.controls_right,
                replaced: false,
            };
        }
        if (focused || (!uninvolved && ctx.memory(|memory| memory.focused().is_none())))
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.cancel();
            return RowPaint {
                left: slot.controls_right,
                text_right: slot.controls_right,
                replaced: false,
            };
        }
        let Some(view) = self.inline() else {
            return RowPaint {
                left: slot.controls_right,
                text_right: slot.controls_right,
                replaced: false,
            };
        };
        let cancel_rect = button_rect(slot.controls_right, center);
        let confirm_rect = cancel_rect.translate(egui::vec2(-(BUTTON + BUTTON_GAP), 0.0));
        let confirm = RowButton {
            id: ids.confirm(&row_ref),
            rect: confirm_rect,
            glyph: theme::IconGlyph::Check,
            name: &view.confirm_tooltip,
            tooltip: None,
            tone: theme::ACCENT,
            enabled: view.can_confirm && !slot.gate_busy,
            reveal,
        };
        let asked = (&row_ref, view.question.text(), &view.confirm_tooltip);
        let Some(arming) = self.inline.as_mut().map(|inline| &mut inline.arming) else {
            return RowPaint {
                left: slot.controls_right,
                text_right: slot.controls_right,
                replaced: false,
            };
        };
        let confirmed = armed_row_button(ui, confirm, &asked, arming);
        // A press on the check before it acts does not cost the question the
        // keyboard.
        let kept = !uninvolved
            && ctx.memory(|memory| memory.focused().is_none())
            && ctx.input(|input| {
                input.pointer.any_pressed()
                    && input
                        .pointer
                        .interact_pos()
                        .is_some_and(|position| confirm_rect.contains(position))
            });
        if kept {
            ctx.memory_mut(|memory| memory.request_focus(ids.cancel(&row_ref)));
        }
        let cancelled = row_button(
            ui,
            RowButton {
                id: ids.cancel(&row_ref),
                rect: cancel_rect,
                glyph: theme::IconGlyph::Close,
                name: CANCEL_LABEL,
                tooltip: None,
                tone: theme::ERROR,
                enabled: true,
                reveal,
            },
        );
        let right = confirm_rect.left() - TEXT_GAP;
        paint_question(ui, slot.text_left, right, center, &view);
        let paint = RowPaint {
            left: right,
            text_right: right,
            replaced: true,
        };
        if cancelled {
            self.cancel();
        } else if confirmed {
            self.confirm();
        }
        paint
    }

    /// The `Undo all changes` action on the git view's first group line, shown
    /// only while a row offers Undo. Returns whether it opened the dialog.
    pub fn undo_all_ui(
        &mut self,
        ui: &mut Ui,
        ids: &DiscardIds,
        height: f32,
        gap: Color32,
        gate_busy: bool,
    ) -> bool {
        if !self.undo_all_shown() {
            return false;
        }
        let extent = theme::icon_action_extent(height);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(extent, extent), Sense::hover());
        let running = self.undo_all_running();
        if running {
            let status = if self.is_still_running() {
                STILL_RUNNING
            } else {
                WORKING
            };
            let label = format!("{UNDO_ALL_LABEL}: {status}");
            let response = ui.interact(rect, ids.undo_all(), Sense::click());
            ui.put(
                Rect::from_center_size(rect.center(), egui::vec2(14.0, 14.0)),
                egui::Spinner::new().size(12.0).color(theme::ACCENT),
            );
            let _ = response.on_hover_text(label.clone());
            ui.interact(rect, ids.undo_all().with("name"), Sense::hover())
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, false, &label));
            return false;
        }
        let usable = self.unavailable.is_none();
        let busy = self.run.is_some() || self.busy_elsewhere || gate_busy;
        let enabled = usable && !busy && !self.listing;
        let label = self.named(UNDO_ALL_LABEL.to_owned());
        let activated = icon_button(
            ui,
            IconButton {
                id: ids.undo_all(),
                rect,
                glyph: theme::IconGlyph::UndoAll,
                name: &label,
                tooltip: if enabled || !usable {
                    &label
                } else if busy {
                    BUSY_MESSAGE
                } else {
                    CHECKING
                },
                enabled,
                gap,
            },
        );
        if activated {
            let rows = std::mem::take(&mut self.rows);
            let opened = self.open_undo_all(&rows);
            self.rows = rows;
            return opened;
        }
        false
    }

    /// Paint the Undo all dialog over `body`, with a scrim that takes every
    /// pointer event, and return what the user chose. Focus stays on its
    /// buttons, starts on `Cancel`, and Escape is `Cancel`. The caller then
    /// calls [`Self::confirm_undo_all`] or [`Self::cancel_undo_all`].
    pub fn dialog_ui(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        layout: &theme::Layout,
        ids: &DiscardIds,
    ) -> DialogOutput {
        let Some(state) = self.dialog().cloned() else {
            return DialogOutput {
                rect: None,
                choice: None,
            };
        };
        ui.interact(body, ids.dialog("scrim"), Sense::click_and_drag());
        ui.painter()
            .rect_filled(body, CornerRadius::same(layout.card_radius), SCRIM);
        let frame = ui.ctx().cumulative_frame_nr();
        let Some(dialog) = &mut self.dialog else {
            return DialogOutput {
                rect: None,
                choice: None,
            };
        };
        // What opened the dialog in this very frame chooses nothing in it.
        let opening = *dialog.opened_frame.get_or_insert(frame) == frame;
        let width = (body.width() - 2.0 * DIALOG_MARGIN).clamp(120.0, DIALOG_MAX_WIDTH);
        let inner_width = width - 2.0 * DIALOG_PADDING;
        let button_height = layout.button_height.max(BUTTON);
        let blocks = dialog_blocks(&state);
        let title_height = measure(ui, &state.title, 13.0, inner_width);
        let content_height: f32 = blocks
            .iter()
            .map(|block| measure(ui, &block.text, block.size, inner_width) + DIALOG_GAP / 2.0)
            .sum();
        let wanted = 2.0 * DIALOG_PADDING
            + title_height
            + DIALOG_GAP
            + content_height
            + DIALOG_GAP
            + button_height;
        let room = (body.height() - 2.0 * DIALOG_MARGIN).max(button_height * 3.0);
        let bottom = match dialog.anchor {
            Some((same, bottom)) if same == body => bottom,
            _ => body.center().y + wanted.min(room) / 2.0,
        };
        dialog.anchor = Some((body, bottom));
        // The buttons stay where they are: what the dialog says grows upwards.
        let height = wanted.min((bottom - body.top() - DIALOG_MARGIN).max(button_height * 3.0));
        let card = Rect::from_min_size(
            egui::pos2(body.center().x - width / 2.0, bottom - height),
            egui::vec2(width, height),
        );
        ui.interact(card, ids.dialog("card"), Sense::click_and_drag());
        let radius = CornerRadius::same(10);
        let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(body));
        painter.add(theme::SHADOW_FLOAT.as_shape(card, radius));
        painter.rect(
            card,
            radius,
            theme::BG_CARD,
            egui::Stroke::new(1.0, theme::BORDER),
            egui::StrokeKind::Inside,
        );
        let inner = card.shrink(DIALOG_PADDING);
        let clip = card.intersect(body);
        let mut title = ui.new_child(
            UiBuilder::new()
                .id_salt("discard-dialog-title")
                .max_rect(Rect::from_min_size(
                    inner.min,
                    egui::vec2(inner.width(), title_height),
                ))
                .layout(egui::Layout::top_down(Align::Min)),
        );
        title.set_clip_rect(clip);
        title.add(
            egui::Label::new(
                RichText::new(&state.title)
                    .font(FontId::proportional(13.0))
                    .color(theme::TEXT_PRIMARY),
            )
            .wrap(),
        );
        let scroll = Rect::from_min_max(
            egui::pos2(inner.left(), inner.top() + title_height + DIALOG_GAP),
            egui::pos2(inner.right(), inner.bottom() - button_height - DIALOG_GAP),
        );
        let mut content = ui.new_child(
            UiBuilder::new()
                .id_salt("discard-dialog-content")
                .max_rect(scroll)
                .layout(egui::Layout::top_down(Align::Min)),
        );
        content
            .set_clip_rect(clip.intersect(scroll.expand2(egui::vec2(DIALOG_PADDING - 2.0, 0.0))));
        ScrollArea::vertical()
            .id_salt("discard-dialog-scroll")
            .auto_shrink([false, false])
            .show(&mut content, |ui| {
                ui.spacing_mut().item_spacing.y = DIALOG_GAP / 2.0;
                for block in &blocks {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&block.text)
                                .font(FontId::proportional(block.size))
                                .color(block.color),
                        )
                        .wrap(),
                    );
                }
            });
        let buttons = Rect::from_min_max(
            egui::pos2(inner.left(), inner.bottom() - button_height),
            inner.max,
        );
        let mut row = ui.new_child(
            UiBuilder::new()
                .id_salt("discard-dialog-buttons")
                .max_rect(buttons)
                .layout(egui::Layout::right_to_left(Align::Center)),
        );
        row.set_clip_rect(clip);
        let mut choice = None;
        let confirm_id = ids.dialog("confirm");
        let cancel_id = ids.dialog("cancel");
        let ctx = ui.ctx().clone();
        let acts = dialog.arming.is_armed();
        let focused = |id| ctx.memory(|memory| memory.has_focus(id));
        if !(focused(cancel_id) || (acts && focused(confirm_id))) {
            ctx.memory_mut(|memory| memory.request_focus(cancel_id));
        }
        // `Undo All` has its place from the first frame on, empty when it is
        // refused, so `Cancel` beside it never moves.
        let label_width = row
            .painter()
            .layout_no_wrap(
                UNDO_ALL_CONFIRM.to_owned(),
                FontId::proportional(theme::BUTTON_SIZE),
                Color32::WHITE,
            )
            .size()
            .x;
        let slot = Rect::from_min_size(
            egui::pos2(
                buttons.right() - label_width - BUTTON_PADDING,
                buttons.top(),
            ),
            egui::vec2(label_width + BUTTON_PADDING, button_height),
        );
        let said: Vec<&str> = blocks.iter().map(|block| block.text.as_str()).collect();
        let enabled = dialog
            .arming
            .paint(&row, &said, slot, state.can_confirm && !opening);
        if state.cancel_only {
            row.allocate_exact_size(slot.size(), Sense::hover());
        } else {
            let action = theme::secondary_action(
                &mut row,
                confirm_id,
                UNDO_ALL_CONFIRM,
                button_height,
                enabled,
                theme::BG_CARD,
            );
            if dialog.arming.confirms(&action.response) {
                choice = Some(DialogChoice::UndoAll);
            }
        }
        let cancel = theme::ghost_action(
            &mut row,
            cancel_id,
            CANCEL_LABEL,
            false,
            button_height,
            theme::BG_CARD,
        );
        if fresh_press(&cancel.response).is_some() && !opening {
            choice = Some(DialogChoice::Cancel);
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            choice = Some(DialogChoice::Cancel);
        }
        DialogOutput {
            rect: Some(card),
            choice,
        }
    }
}

// --- painting helpers -------------------------------------------------------------

struct Block {
    text: String,
    size: f32,
    color: Color32,
}

fn dialog_blocks(state: &DialogState) -> Vec<Block> {
    let mut blocks = Vec::new();
    if state.pending {
        blocks.push(Block {
            text: CHECKING.to_owned(),
            size: 11.5,
            color: theme::TEXT_TERTIARY,
        });
    }
    if state.busy {
        blocks.push(Block {
            text: BUSY_MESSAGE.to_owned(),
            size: 11.5,
            color: theme::TEXT_TERTIARY,
        });
    }
    if let Some(refusal) = &state.refusal {
        blocks.push(Block {
            text: refusal.clone(),
            size: 12.0,
            color: theme::ERROR,
        });
    }
    for line in &state.lines {
        blocks.push(Block {
            text: line.clone(),
            size: 12.0,
            color: theme::TEXT_SECONDARY,
        });
    }
    for warning in &state.warnings {
        blocks.push(Block {
            text: warning.clone(),
            size: 12.0,
            color: theme::WARNING,
        });
    }
    if !state.unsaved.is_empty() {
        blocks.push(Block {
            text: state.unsaved_note.clone(),
            size: 11.5,
            color: theme::TEXT_TERTIARY,
        });
        for name in &state.unsaved {
            blocks.push(Block {
                text: name.clone(),
                size: 11.5,
                color: theme::TEXT_SECONDARY,
            });
        }
    }
    blocks
}

fn measure(ui: &Ui, text: &str, size: f32, width: f32) -> f32 {
    ui.painter()
        .layout(
            text.to_owned(),
            FontId::proportional(size),
            Color32::WHITE,
            width,
        )
        .size()
        .y
}

fn button_rect(right: f32, center_y: f32) -> Rect {
    Rect::from_min_size(
        egui::pos2(right - BUTTON, center_y - BUTTON / 2.0),
        egui::vec2(BUTTON, BUTTON),
    )
}

/// The busy state at the right of a row: a spinner and `text`. Returns the
/// left edge it used.
fn busy_ui(ui: &mut Ui, right: f32, center_y: f32, text: &str) -> f32 {
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        FontId::proportional(10.5),
        theme::TEXT_TERTIARY,
    );
    let left = right - galley.size().x;
    ui.painter().galley(
        egui::pos2(left, center_y - galley.size().y / 2.0),
        galley,
        theme::TEXT_TERTIARY,
    );
    let spinner = Rect::from_center_size(egui::pos2(left - 12.0, center_y), egui::vec2(14.0, 14.0));
    ui.put(
        spinner,
        egui::Spinner::new().size(12.0).color(theme::ACCENT),
    );
    spinner.left() - TEXT_GAP
}

/// Paint the question of a row between `left` and `right`: whole when it fits,
/// otherwise with the name cut first and the action words kept. The marker for
/// unsaved edits follows the question.
fn paint_question(ui: &mut Ui, left: f32, right: f32, center_y: f32, view: &InlineView) {
    let font = FontId::proportional(12.5);
    let marker_font = FontId::proportional(10.5);
    let painter = ui.painter().clone();
    let width = |text: &str, font: &FontId| {
        painter
            .layout_no_wrap(text.to_owned(), font.clone(), theme::TEXT_PRIMARY)
            .size()
            .x
    };
    let marker_width = if view.unsaved {
        width(UNSAVED_NOTE, &marker_font) + 8.0
    } else {
        0.0
    };
    let available = (right - left - marker_width).max(1.0);
    let question = &view.question;
    let whole = question.text();
    let mut used = available;
    if width(&whole, &font) <= available {
        used = theme::paint_ellipsized_centered(
            &painter,
            left,
            center_y,
            whole,
            font.clone(),
            theme::TEXT_PRIMARY,
            available,
        )
        .size()
        .x;
    } else {
        let lead = width(question.lead(), &font);
        let tail = width(question.tail(), &font);
        let name_width = available - lead - tail;
        if name_width >= 24.0 {
            theme::paint_ellipsized_centered(
                &painter,
                left,
                center_y,
                question.lead().to_owned(),
                font.clone(),
                theme::TEXT_PRIMARY,
                lead + 1.0,
            );
            let name = theme::paint_ellipsized_centered(
                &painter,
                left + lead,
                center_y,
                question.name().to_owned(),
                font.clone(),
                theme::TEXT_PRIMARY,
                name_width,
            );
            theme::paint_ellipsized_centered(
                &painter,
                left + lead + name.size().x,
                center_y,
                question.tail().to_owned(),
                font.clone(),
                theme::TEXT_PRIMARY,
                tail + 1.0,
            );
            used = lead + name.size().x + tail;
        } else {
            theme::paint_ellipsized_centered(
                &painter,
                left,
                center_y,
                whole,
                font.clone(),
                theme::TEXT_PRIMARY,
                available,
            );
        }
    }
    if view.unsaved {
        theme::paint_ellipsized_centered(
            &painter,
            left + used + 8.0,
            center_y,
            UNSAVED_NOTE.to_owned(),
            marker_font,
            theme::WARNING,
            (right - left - used - 8.0).max(1.0),
        );
    }
}

/// An icon button with a fixed rectangle, an enabled state and a focus ring
/// outside it, `gap` being the color of the surface beneath.
struct IconButton<'a> {
    id: egui::Id,
    rect: Rect,
    glyph: theme::IconGlyph,
    name: &'a str,
    tooltip: &'a str,
    enabled: bool,
    gap: Color32,
}

/// An [`IconButton`]. A disabled one still takes the click, so it never falls
/// through to what is beneath, but does nothing. Returns whether it was
/// activated.
fn icon_button(ui: &mut Ui, button: IconButton<'_>) -> bool {
    let enabled = button.enabled;
    let response = paint_icon_button(ui, button);
    enabled && fresh_press(&response).is_some()
}

/// How long a row button takes to slide in or fade out, in seconds.
const ROW_BUTTON_SECONDS: f32 = 0.16;

/// How far a row button slides in, in points.
const ROW_BUTTON_SLIDE: f32 = 12.0;

/// An icon button at the right end of a list row. It paints no fill and no
/// outline: the pointer on it, or the keyboard moved onto it, gives its glyph
/// `tone`.
pub(crate) struct RowButton<'a> {
    pub(crate) id: egui::Id,
    pub(crate) rect: Rect,
    pub(crate) glyph: theme::IconGlyph,
    pub(crate) name: &'a str,
    /// Its tooltip, when it says more than its name.
    pub(crate) tooltip: Option<&'a str>,
    pub(crate) tone: Color32,
    /// A disabled one still takes the click, so it never falls through to the
    /// row beneath, but does nothing.
    pub(crate) enabled: bool,
    /// How far it has slid in, from 0 to 1 ([`row_button_reveal`]). Only the
    /// glyph moves: the target is in its place from the first frame.
    pub(crate) reveal: f32,
}

/// How far the row buttons known as `id` are revealed. It must be called in
/// every frame that paints the row, shown or not.
pub(crate) fn row_button_reveal(ui: &Ui, id: egui::Id, shown: bool) -> f32 {
    ui.ctx().animate_bool_with_time_and_easing(
        id.with("reveal"),
        shown,
        ROW_BUTTON_SECONDS,
        egui::emath::easing::cubic_out,
    )
}

/// Paints the glyph of a row button that is gone, while it fades out.
pub(crate) fn fade_row_glyph(ui: &Ui, rect: Rect, glyph: theme::IconGlyph, reveal: f32) {
    if reveal > 0.0 {
        theme::paint_icon(
            ui.painter(),
            rect,
            glyph,
            theme::inactive_icon_color().gamma_multiply(reveal),
        );
    }
}

/// A [`RowButton`]. Returns whether it was activated.
pub(crate) fn row_button(ui: &mut Ui, button: RowButton<'_>) -> bool {
    let enabled = button.enabled;
    let response = paint_row_button(ui, button, enabled);
    enabled && fresh_press(&response).is_some()
}

/// A [`RowButton`] that confirms `shown` and is enabled only once `arming` says
/// that it acts.
pub(crate) fn armed_row_button(
    ui: &mut Ui,
    button: RowButton<'_>,
    shown: &impl Hash,
    arming: &mut Arming,
) -> bool {
    let acts = arming.paint(ui, shown, button.rect, button.enabled);
    let response = paint_row_button(ui, button, acts);
    arming.confirms(&response)
}

fn paint_row_button(ui: &mut Ui, button: RowButton<'_>, enabled: bool) -> egui::Response {
    let RowButton {
        id,
        rect,
        glyph,
        name,
        tooltip,
        tone,
        reveal,
        ..
    } = button;
    let response = ui.interact(rect, id, Sense::click());
    // Only the pointer on it, or the keyboard moved onto it, colors it: the
    // focus a confirmation places on its check by itself does not.
    let stepped_to = id.with("stepped-to");
    let moved = ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::Tab
                        | egui::Key::ArrowLeft
                        | egui::Key::ArrowRight
                        | egui::Key::ArrowUp
                        | egui::Key::ArrowDown,
                    pressed: true,
                    ..
                }
            )
        })
    });
    let stepped = response.has_focus()
        && ui.ctx().data_mut(|data| {
            let flag = data.get_temp_mut_or_default::<bool>(stepped_to);
            *flag |= moved;
            *flag
        });
    if !response.has_focus() {
        ui.ctx().data_mut(|data| data.remove::<bool>(stepped_to));
    }
    let active = enabled && (response.hovered() || stepped);
    let toned = ui
        .ctx()
        .animate_bool_with_time(id.with("tone"), active, 0.1);
    let rest = if enabled {
        theme::inactive_icon_color()
    } else {
        theme::TEXT_DISABLED
    };
    theme::paint_icon(
        ui.painter(),
        rect.translate(egui::vec2((1.0 - reveal) * ROW_BUTTON_SLIDE, 0.0)),
        glyph,
        rest.lerp_to_gamma(tone, toned).gamma_multiply(reveal),
    );
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    response.on_hover_text(tooltip.unwrap_or(name).to_owned())
}

fn paint_icon_button(ui: &mut Ui, button: IconButton<'_>) -> egui::Response {
    let IconButton {
        id,
        rect,
        glyph,
        name,
        tooltip,
        enabled,
        gap,
    } = button;
    let response = ui.interact(rect, id, Sense::click());
    let hovered = enabled && response.hovered();
    if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), theme::BG_HOVER);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let color = if !enabled {
        theme::TEXT_DISABLED
    } else if hovered {
        theme::TEXT_PRIMARY
    } else {
        theme::inactive_icon_color()
    };
    theme::paint_icon(ui.painter(), rect, glyph, color);
    if response.has_focus() {
        theme::paint_focus_ring(ui, rect, CornerRadius::same(6), gap);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    response.on_hover_text(tooltip.to_owned())
}

/// Paint the notice of a result whose row is not shown, at the top of the
/// explorer card: the lines of the result, wrapped, and `Dismiss`. Returns
/// whether it was dismissed.
pub fn notice_ui(ui: &mut Ui, ids: &DiscardIds, text: &str) -> bool {
    let mut dismissed = false;
    egui::Frame::new()
        .fill(theme::ERROR_TINT)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 64.0).max(40.0));
                    for line in text.lines().take(NOTICE_LINES) {
                        ui.add(
                            egui::Label::new(
                                RichText::new(line)
                                    .font(FontId::proportional(10.5))
                                    .color(theme::ERROR),
                            )
                            .wrap(),
                        );
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(Align::TOP), |ui| {
                    dismissed = theme::ghost_action(
                        ui,
                        ids.notice_dismiss(),
                        "Dismiss",
                        false,
                        BUTTON,
                        theme::ERROR_TINT,
                    )
                    .activated;
                });
            });
        });
    ui.add_space(4.0);
    dismissed
}

/// Most lines of a result the notice shows; the rest is in the dialog's
/// counts and the terminal.
const NOTICE_LINES: usize = 14;
