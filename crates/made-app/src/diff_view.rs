//! The git change diff view: the left surface of a changed file of the git
//! view.
//!
//! One file's change, read by [`crate::worktree::GitDiffReads`] off the UI
//! thread, is shown read-only as a unified, line-by-line diff or side by side.
//! Every added or removed line carries a `+` or `-` marker as well as its
//! semantic color, so a change never relies on color alone. The view offers no
//! stage, unstage, discard or revert of a file, a hunk or a line.
//!
//! This module holds the model (what the rows are, which states have which
//! words) and the painting. The pane that owns the view decides when to read
//! and what Open file and Close do.

use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, UiBuilder,
};

use crate::editor_view::ROW_HEIGHT;
use crate::explorer_view::{paint_card_header, tone_strip};
use crate::sanitize::{sanitize_display, sanitize_text};
use crate::theme;
use crate::worktree::{
    DiffContent, DiffHunk, DiffLineKind, DiffRequest, DiffSide, DiffStatus, GitDiff, GitDiffRead,
    MAX_DIFF_BYTES,
};

/// Longest line text kept for display, in characters. A longer line is cut
/// with an ellipsis; the diff stays bounded however long a line is.
const MAX_LINE_CHARS: usize = 4096;

/// Width of one line-number column of the gutter.
const NUMBER_WIDTH: f32 = 44.0;

/// Width of the marker column of the gutter.
const MARKER_WIDTH: f32 = 18.0;

/// Left padding of the text of a row.
const TEXT_PADDING: f32 = 8.0;

/// Spaces a tab is shown as.
const TAB_WIDTH: usize = 4;

/// How the diff is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffLayout {
    /// One column of line-by-line changes with old and new numbers.
    #[default]
    Unified,
    /// The previous version on the left and the new one on the right.
    SideBySide,
}

impl DiffLayout {
    /// The label of the toggle state.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unified => "Unified",
            Self::SideBySide => "Side by side",
        }
    }
}

fn layout_key() -> egui::Id {
    egui::Id::unique("made-diff-layout")
}

/// The layout chosen for every diff while the application runs. It is kept in
/// the egui context's temporary data, which is never saved: a restart opens
/// the diff unified.
pub fn diff_layout(ctx: &egui::Context) -> DiffLayout {
    ctx.data(|data| data.get_temp::<DiffLayout>(layout_key()))
        .unwrap_or_default()
}

/// Choose the layout of every diff from now on, until the application quits.
pub fn set_diff_layout(ctx: &egui::Context, layout: DiffLayout) {
    ctx.data_mut(|data| data.insert_temp(layout_key(), layout));
}

/// One header action of the diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffAction {
    /// The `Unified` toggle state.
    Unified,
    /// The `Side by side` toggle state.
    SideBySide,
    /// Open the working-tree file in the file view.
    OpenFile,
    /// Copy the file's path.
    CopyPath,
    /// Return to the terminal.
    Close,
}

impl DiffAction {
    /// The visible label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unified => "Unified",
            Self::SideBySide => "Side by side",
            Self::OpenFile => "Open file",
            Self::CopyPath => "Copy path",
            Self::Close => "Close",
        }
    }
}

/// Which change of which file the diff shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffTarget {
    /// What to read: the side, the path relative to the explorer root and the
    /// previous path of a rename.
    pub request: DiffRequest,
    /// Absolute path of the working-tree file.
    pub path: PathBuf,
    /// The path is deleted: there is no file to open.
    pub deleted: bool,
}

impl DiffTarget {
    /// The compared side as the header names it.
    pub const fn side_label(&self) -> &'static str {
        match self.request.side {
            DiffSide::Staged => "Staged",
            DiffSide::WorkingTree | DiffSide::Untracked => "Working tree",
        }
    }
}

/// What the diff holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffBody {
    /// The read is running.
    Loading,
    /// Git answered.
    Ready(GitDiff),
    /// The diff is larger than the bound.
    TooLarge,
    /// The read failed or was refused.
    Unavailable(String),
}

/// Kind of one cell of a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellKind {
    /// Unchanged line.
    Context,
    /// Line only in the new version.
    Added,
    /// Line only in the previous version.
    Removed,
    /// The `@@` line that opens a hunk.
    Hunk,
    /// Blank space opposite a line the other side lacks.
    Filler,
}

impl CellKind {
    /// The marker that stands for the change in addition to its color.
    pub const fn marker(self) -> &'static str {
        match self {
            Self::Added => "+",
            Self::Removed => "-",
            Self::Context | Self::Hunk | Self::Filler => "",
        }
    }
}

/// One row of one column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffCell {
    /// What the row is.
    pub kind: CellKind,
    /// Line numbers: previous and new in the unified column, the side's own in
    /// the first slot of a side-by-side column.
    pub numbers: [Option<u32>; 2],
    /// The text, sanitized and bounded; never contains a control character.
    pub text: String,
}

/// One scrolling column of rows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiffColumn {
    /// The rows, top to bottom.
    pub rows: Vec<DiffCell>,
}

/// The rows of a diff in one layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffTable {
    /// The layout the rows are built for.
    pub layout: DiffLayout,
    /// One column for the unified layout, two for side by side; the columns
    /// have the same number of rows, aligned by index.
    pub columns: Vec<DiffColumn>,
    /// Characters of the longest row, which sizes horizontal scrolling.
    pub max_chars: usize,
}

fn display_text(text: &str) -> String {
    let expanded = text.replace('\t', &" ".repeat(TAB_WIDTH));
    sanitize_display(&expanded, MAX_LINE_CHARS)
}

fn hunk_header(hunk: &DiffHunk) -> String {
    let range = |start: u32, lines: u32| {
        if lines == 1 {
            start.to_string()
        } else {
            format!("{start},{lines}")
        }
    };
    let mut header = format!(
        "@@ -{} +{} @@",
        range(hunk.old_start, hunk.old_lines),
        range(hunk.new_start, hunk.new_lines)
    );
    let section = sanitize_text(&hunk.section);
    let section = section.trim();
    if !section.is_empty() {
        header.push(' ');
        header.push_str(&sanitize_display(section, 200));
    }
    header
}

fn line_text(line: &crate::worktree::DiffLine) -> String {
    let mut text = display_text(&line.text);
    if line.no_newline {
        text.push_str("  [no newline at end of file]");
    }
    text
}

impl DiffTable {
    /// The rows of `hunks` in `layout`.
    pub fn build(hunks: &[DiffHunk], layout: DiffLayout) -> Self {
        Self::build_unless(hunks, layout, &|| false).expect("a build nobody cancelled")
    }

    /// The rows of `hunks` in `layout`, or `None` as soon as `cancelled`
    /// says the result is no longer wanted. It is asked before every hunk and
    /// every [`CANCEL_CHECK_LINES`] lines, so a stale build of a large diff
    /// stops early.
    pub fn build_unless(
        hunks: &[DiffHunk],
        layout: DiffLayout,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<Self> {
        let columns = match layout {
            DiffLayout::Unified => vec![unified_column(hunks, cancelled)?],
            DiffLayout::SideBySide => side_by_side_columns(hunks, cancelled)?,
        };
        let max_chars = columns
            .iter()
            .flat_map(|column| column.rows.iter())
            .map(|cell| cell.text.chars().count())
            .max()
            .unwrap_or(0);
        Some(Self {
            layout,
            columns,
            max_chars,
        })
    }

    /// Number of rows of each column.
    pub fn len(&self) -> usize {
        self.columns.first().map_or(0, |column| column.rows.len())
    }

    /// Whether there is no row.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Lines built between two questions whether a build is still wanted.
pub const CANCEL_CHECK_LINES: usize = 2048;

fn unified_column(hunks: &[DiffHunk], cancelled: &dyn Fn() -> bool) -> Option<DiffColumn> {
    let mut rows = Vec::new();
    for hunk in hunks {
        if cancelled() {
            return None;
        }
        rows.push(DiffCell {
            kind: CellKind::Hunk,
            numbers: [None, None],
            text: hunk_header(hunk),
        });
        for (index, line) in hunk.lines.iter().enumerate() {
            if index % CANCEL_CHECK_LINES == CANCEL_CHECK_LINES - 1 && cancelled() {
                return None;
            }
            let kind = match line.kind {
                DiffLineKind::Context => CellKind::Context,
                DiffLineKind::Added => CellKind::Added,
                DiffLineKind::Removed => CellKind::Removed,
            };
            rows.push(DiffCell {
                kind,
                numbers: [line.old_number, line.new_number],
                text: line_text(line),
            });
        }
    }
    Some(DiffColumn { rows })
}

fn side_by_side_columns(
    hunks: &[DiffHunk],
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<DiffColumn>> {
    let mut left = Vec::new();
    let mut right = Vec::new();
    let filler = || DiffCell {
        kind: CellKind::Filler,
        numbers: [None, None],
        text: String::new(),
    };
    for hunk in hunks {
        if cancelled() {
            return None;
        }
        let header = DiffCell {
            kind: CellKind::Hunk,
            numbers: [None, None],
            text: hunk_header(hunk),
        };
        left.push(header);
        right.push(filler());
        let mut removed: Vec<DiffCell> = Vec::new();
        let mut added: Vec<DiffCell> = Vec::new();
        let flush = |removed: &mut Vec<DiffCell>,
                     added: &mut Vec<DiffCell>,
                     left: &mut Vec<DiffCell>,
                     right: &mut Vec<DiffCell>| {
            let rows = removed.len().max(added.len());
            let mut removed = std::mem::take(removed).into_iter();
            let mut added = std::mem::take(added).into_iter();
            for _ in 0..rows {
                left.push(removed.next().unwrap_or_else(filler));
                right.push(added.next().unwrap_or_else(filler));
            }
        };
        for (index, line) in hunk.lines.iter().enumerate() {
            if index % CANCEL_CHECK_LINES == CANCEL_CHECK_LINES - 1 && cancelled() {
                return None;
            }
            match line.kind {
                DiffLineKind::Removed => {
                    // A removal after an addition starts a new change.
                    if !added.is_empty() {
                        flush(&mut removed, &mut added, &mut left, &mut right);
                    }
                    removed.push(DiffCell {
                        kind: CellKind::Removed,
                        numbers: [line.old_number, None],
                        text: line_text(line),
                    });
                }
                DiffLineKind::Added => added.push(DiffCell {
                    kind: CellKind::Added,
                    numbers: [line.new_number, None],
                    text: line_text(line),
                }),
                DiffLineKind::Context => {
                    flush(&mut removed, &mut added, &mut left, &mut right);
                    let text = line_text(line);
                    left.push(DiffCell {
                        kind: CellKind::Context,
                        numbers: [line.old_number, None],
                        text: text.clone(),
                    });
                    right.push(DiffCell {
                        kind: CellKind::Context,
                        numbers: [line.new_number, None],
                        text,
                    });
                }
            }
        }
        flush(&mut removed, &mut added, &mut left, &mut right);
    }
    Some(vec![DiffColumn { rows: left }, DiffColumn { rows: right }])
}

/// A short message and the lines that explain it, for the states that show no
/// rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffMessage {
    /// What the state is.
    pub heading: String,
    /// Details below it.
    pub details: Vec<String>,
    /// Whether the state is a failure rather than a plain fact.
    pub failure: bool,
}

impl DiffMessage {
    fn fact(heading: &str, details: Vec<String>) -> Self {
        Self {
            heading: heading.to_owned(),
            details,
            failure: false,
        }
    }
}

/// How many lines a diff adds and removes.
fn counts(hunks: &[DiffHunk]) -> (usize, usize) {
    let mut added = 0;
    let mut removed = 0;
    for line in hunks.iter().flat_map(|hunk| hunk.lines.iter()) {
        match line.kind {
            DiffLineKind::Added => added += 1,
            DiffLineKind::Removed => removed += 1,
            DiffLineKind::Context => {}
        }
    }
    (added, removed)
}

/// The change of one file, with its rows built for the layouts that were
/// asked for.
#[derive(Debug)]
pub struct DiffView {
    target: DiffTarget,
    body: DiffBody,
    /// A newer read is running while the content of an earlier one shows.
    refreshing: bool,
    /// The status no longer lists the change, so a read that is still
    /// running must not bring it back.
    gone: bool,
    tables: Vec<DiffTable>,
    /// Rows being built off the UI thread, by layout.
    building: Vec<(DiffLayout, Receiver<DiffTable>)>,
    /// The hunks the builders read, copied once per diff and shared.
    shared_hunks: Option<Arc<Vec<DiffHunk>>>,
    /// Counts the diffs shown; a builder stops once its count is not current.
    generation: Arc<AtomicU64>,
    /// What the shown diff hashes to, computed off the UI thread.
    fingerprint: Option<u64>,
}

impl DiffView {
    /// A diff waiting for its first read.
    pub fn new(target: DiffTarget) -> Self {
        Self {
            target,
            body: DiffBody::Loading,
            refreshing: false,
            gone: false,
            tables: Vec::new(),
            building: Vec::new(),
            shared_hunks: None,
            generation: Arc::new(AtomicU64::new(0)),
            fingerprint: None,
        }
    }

    /// What the diff shows.
    pub fn target(&self) -> &DiffTarget {
        &self.target
    }

    /// What the diff holds.
    pub fn body(&self) -> &DiffBody {
        &self.body
    }

    /// Whether an earlier read's content shows while a newer one runs.
    pub fn is_refreshing(&self) -> bool {
        self.refreshing
    }

    /// An earlier read is out of date and a newer one was asked for.
    pub fn begin_refresh(&mut self) {
        self.gone = false;
        self.refreshing = !matches!(self.body, DiffBody::Loading);
    }

    /// Show what git answered. An answer that arrives after the change was
    /// found gone is dropped. The answer is compared by [`diff_fingerprint`],
    /// computed here; callers that have it from a worker use
    /// [`Self::apply_fingerprinted`].
    pub fn apply(&mut self, read: GitDiffRead) {
        let fingerprint = diff_fingerprint(&read);
        self.apply_fingerprinted(read, fingerprint);
    }

    /// [`Self::apply`] with the fingerprint of `read` already known.
    pub fn apply_fingerprinted(&mut self, read: GitDiffRead, fingerprint: u64) {
        if self.gone {
            return;
        }
        self.show(read, Some(fingerprint));
    }

    fn show(&mut self, read: GitDiffRead, fingerprint: Option<u64>) {
        self.refreshing = false;
        // A read that found the same diff keeps the body and the rows built
        // for it, and compares nothing but the two fingerprints.
        if fingerprint.is_some() && fingerprint == self.fingerprint {
            return;
        }
        self.body = match read {
            GitDiffRead::Ready(diff) => DiffBody::Ready(diff),
            GitDiffRead::TooLarge => DiffBody::TooLarge,
            GitDiffRead::Unavailable { reason } => DiffBody::Unavailable(reason),
        };
        self.fingerprint = fingerprint;
        // Whatever is still being built belongs to the diff that was shown.
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.tables.clear();
        self.building.clear();
        self.shared_hunks = None;
    }

    /// The change no longer exists.
    pub fn show_no_changes(&mut self) {
        self.gone = true;
        self.show(
            GitDiffRead::Ready(GitDiff {
                status: DiffStatus::Modified,
                old_mode: None,
                new_mode: None,
                content: DiffContent::NoChanges,
            }),
            None,
        );
    }

    /// The hunks, when the diff is text.
    pub fn hunks(&self) -> Option<&[DiffHunk]> {
        match &self.body {
            DiffBody::Ready(GitDiff {
                content: DiffContent::Text(hunks),
                ..
            }) if !hunks.is_empty() => Some(hunks),
            _ => None,
        }
    }

    /// Whether the rows in `layout` are built, or there are none to build.
    pub fn rows_ready(&self, layout: DiffLayout) -> bool {
        self.hunks().is_none() || self.tables.iter().any(|table| table.layout == layout)
    }

    /// The rows in `layout`, if built. The first call for a layout starts
    /// building them on a worker, so a large diff never holds a frame; later
    /// calls pick the answer up. `None` until then, and for a diff with no
    /// hunks.
    fn ensure_table(&mut self, layout: DiffLayout) -> Option<usize> {
        if let Some(index) = self.tables.iter().position(|table| table.layout == layout) {
            return Some(index);
        }
        if let Some(position) = self.building.iter().position(|(built, _)| *built == layout) {
            match self.building[position].1.try_recv() {
                Ok(table) => {
                    self.building.remove(position);
                    self.tables.push(table);
                    return Some(self.tables.len() - 1);
                }
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    self.building.remove(position);
                }
            }
        }
        let hunks = match &self.shared_hunks {
            Some(hunks) => Arc::clone(hunks),
            None => {
                let hunks = Arc::new(self.hunks()?.to_vec());
                self.shared_hunks = Some(Arc::clone(&hunks));
                hunks
            }
        };
        let (sender, receiver) = mpsc::channel();
        let generation = Arc::clone(&self.generation);
        let wanted = generation.load(Ordering::SeqCst);
        let started = thread::Builder::new()
            .name("made-diff-rows".to_owned())
            .spawn(move || {
                let stale = || generation.load(Ordering::SeqCst) != wanted;
                if let Some(table) = DiffTable::build_unless(&hunks, layout, &stale) {
                    let _ = sender.send(table);
                }
            });
        match started {
            Ok(_) => {
                self.building.push((layout, receiver));
                None
            }
            Err(_) => {
                // No worker: build here rather than show nothing.
                let table = DiffTable::build(self.hunks()?, layout);
                self.tables.push(table);
                Some(self.tables.len() - 1)
            }
        }
    }

    /// Whether Open file applies: the working-tree file exists.
    pub fn can_open_file(&self) -> bool {
        if self.target.deleted {
            return false;
        }
        !matches!(
            &self.body,
            DiffBody::Ready(GitDiff {
                status: DiffStatus::Deleted,
                ..
            })
        )
    }

    /// Both paths of a rename, shown in the meta line.
    pub fn rename(&self) -> Option<(String, String)> {
        if let DiffBody::Ready(GitDiff {
            status: DiffStatus::Renamed { from, to },
            ..
        }) = &self.body
        {
            return Some((from.clone(), to.clone()));
        }
        self.target.request.original.as_ref().map(|from| {
            (
                from.display().to_string(),
                self.target.request.path.display().to_string(),
            )
        })
    }

    /// The words of a state that shows no rows, or `None` while rows show.
    pub fn message(&self) -> Option<DiffMessage> {
        match &self.body {
            DiffBody::Loading => Some(DiffMessage::fact("Loading diff…", Vec::new())),
            DiffBody::TooLarge => Some(DiffMessage::fact(
                "Diff too large",
                vec![format!(
                    "This change is larger than {}, so it is not shown. Read it in the terminal.",
                    theme::format_bytes(MAX_DIFF_BYTES)
                )],
            )),
            DiffBody::Unavailable(reason) => Some(DiffMessage {
                heading: "Diff unavailable".to_owned(),
                details: vec![sanitize_display(reason, 600)],
                failure: true,
            }),
            DiffBody::Ready(diff) => match &diff.content {
                DiffContent::NoChanges => Some(DiffMessage::fact("No changes", Vec::new())),
                DiffContent::Binary => Some(DiffMessage::fact("Binary file changed", Vec::new())),
                DiffContent::ModeOnly => Some(DiffMessage::fact(
                    "File mode changed",
                    vec![
                        format!("Old mode: {}", mode_text(diff.old_mode.as_deref())),
                        format!("New mode: {}", mode_text(diff.new_mode.as_deref())),
                    ],
                )),
                DiffContent::Submodule { old, new } => Some(DiffMessage::fact(
                    "Submodule changed",
                    vec![
                        format!("Previous commit: {}", commit_text(old.as_deref())),
                        format!("New commit: {}", commit_text(new.as_deref())),
                    ],
                )),
                DiffContent::Text(hunks) if hunks.is_empty() => Some(DiffMessage::fact(
                    match diff.status {
                        DiffStatus::Added => "Empty file added",
                        DiffStatus::Deleted => "Empty file deleted",
                        DiffStatus::Renamed { .. } => "Renamed without content changes",
                        DiffStatus::Modified => "No changes",
                    },
                    Vec::new(),
                )),
                DiffContent::Text(_) => None,
            },
        }
    }

    /// The meta line under the header: what moved, and how many lines changed.
    pub fn meta(&self) -> String {
        let mut parts = Vec::new();
        if let Some((from, to)) = self.rename() {
            parts.push(format!(
                "{} → {}",
                sanitize_display(&from, 200),
                sanitize_display(&to, 200)
            ));
        }
        if let Some(hunks) = self.hunks() {
            let (added, removed) = counts(hunks);
            parts.push(format!("+{added} -{removed}"));
        }
        parts.join(" · ")
    }
}

/// What one answer of git hashes to: its kind and everything it shows. Cheap to
/// compare, and meant to be computed on the worker that read the diff, so the
/// UI thread never walks two large diffs to learn they are the same.
pub fn diff_fingerprint(read: &GitDiffRead) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    match read {
        GitDiffRead::TooLarge => 1_u8.hash(&mut hasher),
        GitDiffRead::Unavailable { reason } => (2_u8, reason).hash(&mut hasher),
        GitDiffRead::Ready(diff) => {
            3_u8.hash(&mut hasher);
            match &diff.status {
                DiffStatus::Modified => 0_u8.hash(&mut hasher),
                DiffStatus::Added => 1_u8.hash(&mut hasher),
                DiffStatus::Deleted => 2_u8.hash(&mut hasher),
                DiffStatus::Renamed { from, to } => (3_u8, from, to).hash(&mut hasher),
            }
            (&diff.old_mode, &diff.new_mode).hash(&mut hasher);
            match &diff.content {
                DiffContent::NoChanges => 0_u8.hash(&mut hasher),
                DiffContent::Binary => 1_u8.hash(&mut hasher),
                DiffContent::ModeOnly => 2_u8.hash(&mut hasher),
                DiffContent::Submodule { old, new } => (3_u8, old, new).hash(&mut hasher),
                DiffContent::Text(hunks) => {
                    4_u8.hash(&mut hasher);
                    for hunk in hunks {
                        (
                            hunk.old_start,
                            hunk.old_lines,
                            hunk.new_start,
                            hunk.new_lines,
                        )
                            .hash(&mut hasher);
                        hunk.section.hash(&mut hasher);
                        for line in &hunk.lines {
                            (
                                line.kind as u8,
                                line.old_number,
                                line.new_number,
                                line.no_newline,
                            )
                                .hash(&mut hasher);
                            line.text.hash(&mut hasher);
                        }
                    }
                }
            }
        }
    }
    hasher.finish()
}

fn mode_text(mode: Option<&str>) -> String {
    mode.map_or_else(|| "none".to_owned(), |mode| sanitize_display(mode, 16))
}

fn commit_text(commit: Option<&str>) -> String {
    commit.map_or_else(|| "none".to_owned(), |commit| sanitize_display(commit, 64))
}

// ── Painting ────────────────────────────────────────────────────────────────

/// The widget ids of one diff card.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DiffIds {
    /// The card's focus id.
    pub(crate) focus: egui::Id,
    /// Close.
    pub(crate) close: egui::Id,
    /// Copy path.
    pub(crate) copy: egui::Id,
    /// `Unified`.
    pub(crate) unified: egui::Id,
    /// `Side by side`.
    pub(crate) side_by_side: egui::Id,
    /// Open file.
    pub(crate) open_file: egui::Id,
}

/// What the user asked of the diff card in one frame.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct DiffCardResult {
    pub(crate) close: bool,
    pub(crate) open_file: bool,
    pub(crate) copy_path: bool,
}

/// Everything the diff card paints for one frame.
pub(crate) struct DiffCard<'a> {
    pub(crate) view: &'a mut DiffView,
    pub(crate) ids: DiffIds,
    pub(crate) focus_pending: bool,
    pub(crate) scope: egui::Id,
}

fn tint_for(kind: CellKind) -> Option<Color32> {
    match kind {
        CellKind::Added => Some(theme::SUCCESS_TINT),
        CellKind::Removed => Some(theme::ERROR_TINT),
        CellKind::Hunk => Some(theme::BG_ELEVATED),
        CellKind::Filler => Some(theme::BG_DEEP),
        CellKind::Context => None,
    }
}

fn marker_color(kind: CellKind) -> Color32 {
    match kind {
        CellKind::Added => theme::SUCCESS,
        CellKind::Removed => theme::ERROR,
        _ => theme::TEXT_TERTIARY,
    }
}

fn text_color(kind: CellKind) -> Color32 {
    match kind {
        CellKind::Added | CellKind::Removed => theme::TEXT_PRIMARY,
        CellKind::Hunk => theme::TEXT_TERTIARY,
        CellKind::Context | CellKind::Filler => theme::TEXT_SECONDARY,
    }
}

/// Paint one column into `rect` and return its vertical scroll offset.
///
/// The line numbers and markers sit in a fixed gutter painted after the
/// scrolling text, so horizontal scrolling never moves them. `forced` puts
/// the column at a given offset first, which is how side-by-side columns
/// scroll together.
fn column_ui(
    ui: &mut Ui,
    rect: egui::Rect,
    column: &DiffColumn,
    numbers: usize,
    max_chars: usize,
    salt: egui::Id,
    forced: Option<f32>,
) -> f32 {
    let gutter_width = numbers as f32 * NUMBER_WIDTH + MARKER_WIDTH;
    if rect.width() <= gutter_width + 4.0 || rect.height() <= 0.0 {
        return forced.unwrap_or(0.0);
    }
    let gutter_rect = egui::Rect::from_min_max(
        rect.min,
        egui::pos2(rect.left() + gutter_width, rect.bottom()),
    );
    let code_rect = egui::Rect::from_min_max(egui::pos2(gutter_rect.right(), rect.top()), rect.max);
    let char_width = ui
        .painter()
        .layout_no_wrap("0".repeat(16), FontId::monospace(13.0), theme::TEXT_PRIMARY)
        .size()
        .x
        / 16.0;
    let content_width = max_chars as f32 * char_width + TEXT_PADDING * 2.0;
    let total = column.rows.len();
    let mut code_ui = ui.new_child(UiBuilder::new().max_rect(code_rect));
    let mut area = ScrollArea::both().id_salt(salt).auto_shrink([false, false]);
    if let Some(offset) = forced {
        area = area.vertical_scroll_offset(offset);
    }
    let output = area.show_viewport(&mut code_ui, |ui, viewport| {
        let width = content_width.max(code_rect.width());
        let (content, _) =
            ui.allocate_exact_size(egui::vec2(width, total as f32 * ROW_HEIGHT), Sense::hover());
        let painter = ui.painter_at(code_rect);
        let first = ((viewport.min.y / ROW_HEIGHT).floor().max(0.0) as usize).min(total);
        let last = (((viewport.max.y / ROW_HEIGHT).ceil().max(0.0) as usize) + 1).min(total);
        for (index, cell) in column.rows.iter().enumerate().take(last).skip(first) {
            let row = egui::Rect::from_min_size(
                egui::pos2(content.left(), content.top() + index as f32 * ROW_HEIGHT),
                egui::vec2(width, ROW_HEIGHT),
            );
            if let Some(tint) = tint_for(cell.kind) {
                painter.rect_filled(row, 0.0, tint);
            }
            if !cell.text.is_empty() {
                painter.text(
                    egui::pos2(row.left() + TEXT_PADDING, row.center().y),
                    Align2::LEFT_CENTER,
                    &cell.text,
                    FontId::monospace(13.0),
                    text_color(cell.kind),
                );
            }
        }
        viewport.min.y
    });

    // The offset the rows were painted at, which is the one the gutter must
    // use: the state's offset is a scroll step ahead of the painted rows.
    let offset = output.inner;
    let painter = ui.painter().with_clip_rect(gutter_rect);
    painter.rect_filled(gutter_rect, 0.0, theme::BG_DEEP);
    painter.line_segment(
        [
            egui::pos2(gutter_rect.right() - 0.5, gutter_rect.top()),
            egui::pos2(gutter_rect.right() - 0.5, gutter_rect.bottom()),
        ],
        Stroke::new(1.0, theme::BORDER_HEADER),
    );
    let first = ((offset / ROW_HEIGHT).floor() as isize - 1).max(0) as usize;
    let visible = (gutter_rect.height() / ROW_HEIGHT).ceil() as usize + 3;
    let last = (first + visible).min(total);
    for (index, cell) in column.rows.iter().enumerate().take(last).skip(first) {
        let top = output.inner_rect.top() + index as f32 * ROW_HEIGHT - offset;
        if top + ROW_HEIGHT < gutter_rect.top() || top > gutter_rect.bottom() {
            continue;
        }
        let row = egui::Rect::from_min_size(
            egui::pos2(gutter_rect.left(), top),
            egui::vec2(gutter_width, ROW_HEIGHT),
        );
        if let Some(tint) = tint_for(cell.kind) {
            painter.rect_filled(row, 0.0, tint);
        }
        for (slot, number) in cell.numbers.iter().take(numbers).enumerate() {
            if let Some(number) = number {
                painter.text(
                    egui::pos2(
                        gutter_rect.left() + (slot + 1) as f32 * NUMBER_WIDTH - 6.0,
                        row.center().y,
                    ),
                    Align2::RIGHT_CENTER,
                    number.to_string(),
                    FontId::monospace(10.5),
                    theme::TEXT_TERTIARY,
                );
            }
        }
        let marker = cell.kind.marker();
        if !marker.is_empty() {
            painter.text(
                egui::pos2(
                    gutter_rect.left() + numbers as f32 * NUMBER_WIDTH + MARKER_WIDTH * 0.5,
                    row.center().y,
                ),
                Align2::CENTER_CENTER,
                marker,
                FontId::monospace(13.0),
                marker_color(cell.kind),
            );
        }
    }
    offset
}

fn message_ui(ui: &mut Ui, message: &DiffMessage) {
    let (fill, tone) = if message.failure {
        (theme::ERROR_TINT, theme::ERROR)
    } else {
        (theme::BG_DEEP, theme::TEXT_PRIMARY)
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(
            1.0,
            if message.failure { tone } else { theme::BORDER },
        ))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.label(
                RichText::new(&message.heading)
                    .font(FontId::proportional(13.0))
                    .color(tone),
            );
            for detail in &message.details {
                ui.label(theme::body(detail.clone()));
            }
        });
}

/// The layout toggle: two states, one of them selected.
fn toggle_ui(ui: &mut Ui, ids: &DiffIds, current: DiffLayout, height: f32) -> Option<DiffLayout> {
    let mut chosen = None;
    // Laid out right to left: the second state is added first.
    for (layout, id) in [
        (DiffLayout::SideBySide, ids.side_by_side),
        (DiffLayout::Unified, ids.unified),
    ] {
        let action = theme::ghost_action(
            ui,
            id,
            layout.label(),
            layout == current,
            height,
            theme::BG_HEADER,
        );
        action.response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::RadioButton,
                true,
                layout == current,
                layout.label(),
            )
        });
        if action.activated && layout != current {
            chosen = Some(layout);
        }
    }
    chosen
}

/// Paint the diff card: header, meta line, and the diff or its state.
pub(crate) fn diff_card_ui(
    ui: &mut Ui,
    card: DiffCard<'_>,
    layout: &theme::Layout,
) -> DiffCardResult {
    let DiffCard {
        view,
        ids,
        focus_pending,
        scope,
    } = card;
    let mut result = DiffCardResult::default();
    let card_rect = ui.available_rect_before_wrap();
    theme::paint_card(ui.painter(), card_rect, layout, theme::BG_CARD);
    let focus_response = ui.interact(card_rect, ids.focus, Sense::click());
    let pressed_here = ui.ctx().input(|input| {
        input.pointer.any_pressed()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|pos| card_rect.contains(pos))
    });
    if focus_pending || pressed_here {
        focus_response.request_focus();
    }

    let header_rect = egui::Rect::from_min_size(
        card_rect.min,
        egui::vec2(card_rect.width(), layout.card_header_height),
    );
    paint_card_header(ui, header_rect, layout, theme::BG_HEADER);
    let content = header_rect.shrink2(egui::vec2(layout.header_padding_x, 0.0));
    let mut right = ui.new_child(
        UiBuilder::new()
            .max_rect(content)
            .layout(egui::Layout::right_to_left(Align::Center)),
    );
    let close = theme::ghost_action(
        &mut right,
        ids.close,
        DiffAction::Close.label(),
        false,
        layout.button_height,
        theme::BG_HEADER,
    );
    close
        .response
        .on_hover_text("Close the diff and return to the live terminal");
    result.close |= close.activated;
    if layout.compact {
        let more = theme::ghost_action(
            &mut right,
            ids.copy.with("menu"),
            "…",
            false,
            layout.button_height,
            theme::BG_HEADER,
        );
        let more_response = more.response;
        egui::Popup::menu(&more_response).show(|ui| {
            if ui.button(DiffAction::CopyPath.label()).clicked() {
                result.copy_path = true;
                ui.close();
            }
        });
        more_response.on_hover_text("Diff actions");
    } else {
        let copy = theme::ghost_action(
            &mut right,
            ids.copy,
            DiffAction::CopyPath.label(),
            false,
            layout.button_height,
            theme::BG_HEADER,
        );
        copy.response.on_hover_text("Copy the file path");
        result.copy_path |= copy.activated;
    }
    if view.can_open_file() {
        let open = theme::ghost_action(
            &mut right,
            ids.open_file,
            DiffAction::OpenFile.label(),
            false,
            layout.button_height,
            theme::BG_HEADER,
        );
        open.response
            .on_hover_text("Open the current file in the file view");
        result.open_file |= open.activated;
    }
    let current = diff_layout(ui.ctx());
    if let Some(chosen) = toggle_ui(&mut right, &ids, current, layout.button_height) {
        set_diff_layout(ui.ctx(), chosen);
    }
    let layout_now = diff_layout(ui.ctx());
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
    theme::section_label(&mut left, "DIFF");
    let full = view.target.path.display().to_string();
    let name = view
        .target
        .path
        .file_name()
        .map_or_else(|| full.clone(), |name| name.to_string_lossy().into_owned());
    let pill_room = 96.0;
    let remaining = (left_rect.right() - left.min_rect().right() - 6.0 - pill_room).max(0.0);
    let chars =
        ((remaining / 6.2).floor() as usize).min(if card_rect.width() < 480.0 { 10 } else { 24 });
    if chars >= 4 {
        left.label(
            RichText::new(theme::truncate_middle(&sanitize_display(&name, 160), chars))
                .font(FontId::proportional(12.5))
                .color(theme::TEXT_PRIMARY),
        )
        .on_hover_text(sanitize_display(&full, 900));
    }
    if left_rect.right() - left.min_rect().right() > 80.0 {
        theme::pill(
            &mut left,
            view.target.side_label(),
            theme::TEXT_SECONDARY,
            theme::BG_ELEVATED,
            18.0,
        );
    }
    theme::paint_card_border(ui, card_rect, layout);

    let mut top = header_rect.bottom();
    let meta = view.meta();
    if !layout.hide_preview_meta && !meta.is_empty() {
        let meta_rect = egui::Rect::from_min_size(
            egui::pos2(card_rect.left(), top),
            egui::vec2(card_rect.width(), 18.0),
        );
        let mut meta_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(meta_rect.shrink2(egui::vec2(layout.header_padding_x, 0.0)))
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        let tooltip = meta.clone();
        meta_ui
            .add(egui::Label::new(theme::mono(meta, 10.5, theme::TEXT_TERTIARY)).truncate())
            .on_hover_text(tooltip);
        top = meta_rect.bottom();
    }
    let body_rect = egui::Rect::from_min_max(egui::pos2(card_rect.left(), top), card_rect.max);
    let mut body =
        ui.new_child(UiBuilder::new().max_rect(body_rect.shrink2(egui::vec2(10.0, 6.0))));
    if view.is_refreshing() {
        tone_strip(
            &mut body,
            layout,
            26.0,
            theme::WARNING_TINT,
            theme::WARNING,
            "Out of date: the file changed, updating the diff…",
            "The file changed again; this diff shows the previous read until the new one arrives."
                .to_owned(),
        );
        body.add_space(4.0);
    }
    if let Some(message) = view.message() {
        message_ui(&mut body, &message);
        return result;
    }
    let rect = body.available_rect_before_wrap();
    let Some(index) = view.ensure_table(layout_now) else {
        if view.hunks().is_some() {
            body.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(12.0).color(theme::ACCENT));
                ui.label(theme::body("Preparing the diff…"));
            });
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(16));
        }
        return result;
    };
    let table = &view.tables[index];
    let max_chars = table.max_chars;
    match layout_now {
        DiffLayout::Unified => {
            column_ui(
                &mut body,
                rect,
                &table.columns[0],
                2,
                max_chars,
                scope.with("unified"),
                None,
            );
        }
        DiffLayout::SideBySide => {
            let half = ((rect.width() - 2.0) / 2.0).floor();
            let left_rect = egui::Rect::from_min_size(rect.min, egui::vec2(half, rect.height()));
            let right_rect = egui::Rect::from_min_size(
                egui::pos2(rect.left() + half + 2.0, rect.top()),
                egui::vec2(half, rect.height()),
            );
            let pointer_right = ui
                .ctx()
                .input(|input| input.pointer.hover_pos())
                .is_some_and(|pos| right_rect.contains(pos));
            // The column under the pointer scrolls; the other is put at the
            // offset it painted in the same frame, so the two never differ.
            let columns = [
                (left_rect, &table.columns[0], scope.with("left")),
                (right_rect, &table.columns[1], scope.with("right")),
            ];
            let order = if pointer_right { [1, 0] } else { [0, 1] };
            let (lead, follow) = (&columns[order[0]], &columns[order[1]]);
            let shared = column_ui(&mut body, lead.0, lead.1, 1, max_chars, lead.2, None);
            column_ui(
                &mut body,
                follow.0,
                follow.1,
                1,
                max_chars,
                follow.2,
                Some(shared),
            );
            body.painter().rect(
                egui::Rect::from_min_max(
                    egui::pos2(rect.left() + half, rect.top()),
                    egui::pos2(rect.left() + half + 2.0, rect.bottom()),
                ),
                CornerRadius::ZERO,
                theme::BORDER_HEADER,
                Stroke::NONE,
                StrokeKind::Inside,
            );
        }
    }
    result
}
