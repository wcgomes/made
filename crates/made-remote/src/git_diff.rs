//! Hardened change diff read.
//!
//! One file's change as bounded, structured hunks. The read reuses the
//! closed read allowlist and the hardened runner of [`crate::git`]; it adds no
//! git write and no argument entry point: the diff templates are fixed and
//! only full commit ids, for a file of a commit, and a relative file path (and
//! the previous path of a rename) follow them, the paths after `--`, as
//! literal paths.
use std::{
    ffi::OsString,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{
    git::{reports_error, GitCommand, GitRunError, GitRunner, Run},
    git_history::CommitId,
    sanitize::sanitize_display,
};

/// Largest diff output read, in bytes. A larger diff is
/// [`GitDiffRead::TooLarge`].
pub const MAX_DIFF_BYTES: u64 = 2 * 1024 * 1024;

/// Wall-clock bound for a diff read on a runner that sets no deadline.
const DEFAULT_DIFF_DEADLINE: Duration = Duration::from_secs(30);

/// Longest failure reason kept, in characters.
const MAX_REASON_CHARS: usize = 512;

/// Which versions a diff compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffSide {
    /// A row of `Staged Changes`: the staged version against the last commit.
    Staged,
    /// A row of `Changes`: the working-tree file against the staged version.
    WorkingTree,
    /// A row of `Untracked`: the whole file as added.
    Untracked,
    /// A file of a commit: what the commit changed against its first parent.
    CommitChange {
        /// The commit.
        commit: CommitId,
        /// Its first parent; without one the whole file is added.
        parent: Option<CommitId>,
    },
    /// A file of a commit: its whole content there, read as entirely added.
    CommitContent {
        /// The commit.
        commit: CommitId,
    },
    /// A file of a commit: the working-tree file against its content there.
    CommitToWorkingTree {
        /// The commit.
        commit: CommitId,
    },
}

impl DiffSide {
    /// The commit whose file is shown, for the sides of the commit list.
    pub const fn commit(&self) -> Option<CommitId> {
        match self {
            Self::CommitChange { commit, .. }
            | Self::CommitContent { commit }
            | Self::CommitToWorkingTree { commit } => Some(*commit),
            Self::Staged | Self::WorkingTree | Self::Untracked => None,
        }
    }

    /// Whether both compared versions are committed, so the diff never
    /// changes.
    pub const fn is_fixed(&self) -> bool {
        matches!(self, Self::CommitChange { .. } | Self::CommitContent { .. })
    }
}

/// One file's diff request. Paths are relative to the explorer root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRequest {
    /// Versions to compare.
    pub side: DiffSide,
    /// The changed path.
    pub path: PathBuf,
    /// The previous path of a staged or committed rename or copy, when inside
    /// the root.
    pub original: Option<PathBuf>,
}

/// How the path changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffStatus {
    /// Content or mode changed.
    Modified,
    /// The path is new.
    Added,
    /// The path is gone.
    Deleted,
    /// The content moved from one path to another.
    Renamed {
        /// Previous path.
        from: String,
        /// New path.
        to: String,
    },
}

/// Kind of one hunk line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    /// Unchanged line shown for context.
    Context,
    /// Line only in the new version.
    Added,
    /// Line only in the previous version.
    Removed,
}

/// One line of a hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// Context, added or removed.
    pub kind: DiffLineKind,
    /// Line number in the previous version, for context and removed lines.
    pub old_number: Option<u32>,
    /// Line number in the new version, for context and added lines.
    pub new_number: Option<u32>,
    /// The line without its marker and line ending.
    pub text: String,
    /// Git reported no newline at the end of the file after this line.
    pub no_newline: bool,
}

/// One hunk with its context lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    /// First line of the hunk in the previous version.
    pub old_start: u32,
    /// Lines of the hunk in the previous version.
    pub old_lines: u32,
    /// First line of the hunk in the new version.
    pub new_start: u32,
    /// Lines of the hunk in the new version.
    pub new_lines: u32,
    /// The text git shows after the second `@@`, usually the enclosing
    /// function; may be empty.
    pub section: String,
    /// The hunk's lines.
    pub lines: Vec<DiffLine>,
}

/// What the diff shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffContent {
    /// Git reported no difference.
    NoChanges,
    /// Text hunks. Empty for an empty added or deleted file and for a rename
    /// without content change.
    Text(Vec<DiffHunk>),
    /// A binary change; no content is kept.
    Binary,
    /// Only the file mode changed; see [`GitDiff::old_mode`] and
    /// [`GitDiff::new_mode`].
    ModeOnly,
    /// A submodule's recorded commit changed.
    Submodule {
        /// Previous commit id, absent for a new submodule.
        old: Option<String>,
        /// New commit id, absent for a removed submodule.
        new: Option<String>,
    },
}

/// One file's parsed diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitDiff {
    /// How the path changed.
    pub status: DiffStatus,
    /// Previous file mode, when git reported one.
    pub old_mode: Option<String>,
    /// New file mode, when git reported one.
    pub new_mode: Option<String>,
    /// The content.
    pub content: DiffContent,
}

/// Outcome of a diff read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitDiffRead {
    /// Git answered.
    Ready(GitDiff),
    /// The diff is larger than [`MAX_DIFF_BYTES`].
    TooLarge,
    /// The read failed, was refused (including the fail-closed filter-driver
    /// rule) or git could not run.
    Unavailable {
        /// Why.
        reason: String,
    },
}

impl GitRunner {
    /// Read the diff of `request` for the explorer root `directory`.
    ///
    /// The read is one of the fixed diff templates of the read
    /// allowlist, run with the hardened configuration and environment of
    /// every read: no external diff program, no textconv, no color, no
    /// submodule worktree entered and literal file names. A diff that
    /// compares working-tree files (`WorkingTree`, `Untracked` and
    /// `CommitToWorkingTree`) first reads the filter-driver scopes and neutralizes repository-controlled
    /// drivers; when that cannot be done safely the diff does not run and the
    /// result is [`GitDiffRead::Unavailable`]. Output beyond
    /// [`MAX_DIFF_BYTES`] is [`GitDiffRead::TooLarge`].
    ///
    /// `directory` is the explorer root; request paths are relative to it.
    pub fn read_diff(&self, directory: &Path, request: &DiffRequest) -> GitDiffRead {
        match self.read_diff_text(directory, request) {
            DiffText::Text(text) => {
                GitDiffRead::Ready(parse_diff(&text, request.original.is_some()))
            }
            DiffText::TooLarge => GitDiffRead::TooLarge,
            DiffText::Unavailable { reason } => GitDiffRead::Unavailable { reason },
        }
    }

    /// The unparsed output of [`Self::read_diff`], for the remote companion to
    /// send as it is: the client parses it with [`parse_diff`], so a diff
    /// means the same on both sides and its wire size stays the size git
    /// printed.
    pub fn read_diff_text(&self, directory: &Path, request: &DiffRequest) -> DiffText {
        let Some(operands) = operands(request) else {
            return text_unavailable("the path is not a relative file path");
        };
        let command = match request.side {
            DiffSide::Staged => GitCommand::DiffStaged,
            DiffSide::WorkingTree => GitCommand::DiffWorkingTree,
            DiffSide::Untracked => GitCommand::DiffUntracked,
            DiffSide::CommitChange { .. } | DiffSide::CommitContent { .. } => {
                GitCommand::DiffCommits
            }
            DiffSide::CommitToWorkingTree { .. } => GitCommand::DiffCommitWorkingTree,
        };
        // A FIFO or a device would block git, and a folder is not a file: only
        // a regular file or a symlink (diffed as the link) is handed over.
        if request.side == DiffSide::Untracked {
            match std::fs::symlink_metadata(directory.join(&request.path)) {
                Ok(metadata) if metadata.is_file() || metadata.file_type().is_symlink() => {}
                // The file was removed since the row was listed: no change.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return DiffText::Text(String::new());
                }
                _ => return text_unavailable("the path is not a file"),
            }
        }
        let limits = self.limits();
        let deadline = Some(Instant::now() + limits.deadline.unwrap_or(DEFAULT_DIFF_DEADLINE));
        let overrides = if command.compares_working_tree() {
            match self.filter_overrides(directory, true, deadline) {
                Ok(overrides) => overrides,
                Err(error) => return text_unavailable(&error.to_string()),
            }
        } else {
            Vec::new()
        };
        let run = Run {
            max_output_bytes: Some(
                limits
                    .max_output_bytes
                    .map_or(MAX_DIFF_BYTES, |cap| cap.min(MAX_DIFF_BYTES)),
            ),
            exit_one_is_output: request.side == DiffSide::Untracked,
            literal_pathspecs: true,
            ..Run::read(command, &operands, None)
        };
        match self.spawn(&run, &overrides, directory, true, deadline) {
            // `diff --no-index` exits 1 for a difference and for a file it could
            // not read: an error on stderr is not a diff.
            Ok(output) if reports_error(&output.stderr) => text_unavailable(&output.stderr),
            Ok(output) => DiffText::Text(String::from_utf8_lossy(&output.stdout).into_owned()),
            Err(GitRunError::OutputLimit) => DiffText::TooLarge,
            Err(error) => text_unavailable(&error.to_string()),
        }
    }
}

/// Outcome of a diff read before parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffText {
    /// Git's diff output (lossy UTF-8), at most [`MAX_DIFF_BYTES`].
    Text(String),
    /// The diff is larger than [`MAX_DIFF_BYTES`].
    TooLarge,
    /// The read failed, was refused or git could not run.
    Unavailable {
        /// Why.
        reason: String,
    },
}

fn text_unavailable(reason: &str) -> DiffText {
    DiffText::Unavailable {
        reason: sanitize_display(reason, MAX_REASON_CHARS),
    }
}

/// The operands after the fixed template: the compared commits and `--` for a
/// commit's file, then the changed path, preceded by the previous path of a
/// staged or committed rename. `None` for a path that is not a plain
/// relative file path.
fn operands(request: &DiffRequest) -> Option<Vec<OsString>> {
    let plain = |path: &Path| {
        !path.as_os_str().is_empty()
            && path
                .components()
                .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
    };
    if !plain(&request.path) || request.original.as_deref().is_some_and(|path| !plain(path)) {
        return None;
    }
    let mut operands = Vec::new();
    match &request.side {
        DiffSide::CommitChange { commit, parent } => {
            let parent = parent
                .as_ref()
                .map_or(commit.empty_tree(), CommitId::as_str);
            operands.extend([parent, commit.as_str(), "--"].map(OsString::from));
        }
        DiffSide::CommitContent { commit } => {
            operands.extend([commit.empty_tree(), commit.as_str(), "--"].map(OsString::from));
        }
        DiffSide::CommitToWorkingTree { commit } => {
            operands.extend([commit.as_str(), "--"].map(OsString::from));
        }
        DiffSide::Staged | DiffSide::WorkingTree | DiffSide::Untracked => {}
    }
    if matches!(
        request.side,
        DiffSide::Staged | DiffSide::CommitChange { .. }
    ) {
        operands.extend(request.original.iter().map(|path| path.clone().into()));
    }
    operands.push(request.path.clone().into());
    Some(operands)
}

/// Parse the output of one diff read into the change of one file. Pure; the
/// text is untrusted and every malformed part is skipped, never trusted.
///
/// A staged rename that git does not detect as one is two sections (the
/// removed and the added path); with `previous_path` set the section that is
/// not a deletion is the change shown.
pub fn parse_diff(text: &str, previous_path: bool) -> GitDiff {
    let mut files = parse_files(text);
    if files.is_empty() {
        return GitDiff {
            status: DiffStatus::Modified,
            old_mode: None,
            new_mode: None,
            content: DiffContent::NoChanges,
        };
    }
    let index = if previous_path && files.len() > 1 {
        files
            .iter()
            .position(|file| file.status != DiffStatus::Deleted)
            .unwrap_or(0)
    } else {
        0
    };
    files.swap_remove(index)
}

/// Git's gitlink (submodule) file mode.
const GITLINK_MODE: &str = "160000";

fn parse_files(text: &str) -> Vec<GitDiff> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let mut files = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        if !lines[at].starts_with("diff --git ") {
            at += 1;
            continue;
        }
        at += 1;
        let mut header = Header::default();
        while at < lines.len()
            && !lines[at].starts_with("@@ ")
            && !lines[at].starts_with("diff --git ")
        {
            header.line(lines[at]);
            at += 1;
        }
        let mut hunks = Vec::new();
        while at < lines.len() {
            let Some(mut hunk) = parse_hunk_header(lines[at]) else {
                break;
            };
            at += 1;
            at = read_hunk_lines(&lines, at, &mut hunk);
            hunks.push(hunk);
        }
        files.push(header.finish(hunks));
    }
    files
}

#[derive(Default)]
struct Header {
    old_mode: Option<String>,
    new_mode: Option<String>,
    added: bool,
    deleted: bool,
    rename_from: Option<String>,
    rename_to: Option<String>,
    binary: bool,
    gitlink: bool,
}

impl Header {
    fn line(&mut self, line: &str) {
        if let Some(mode) = line.strip_prefix("old mode ") {
            self.old_mode = Some(mode.trim().to_owned());
        } else if let Some(mode) = line.strip_prefix("new mode ") {
            self.new_mode = Some(mode.trim().to_owned());
        } else if let Some(mode) = line.strip_prefix("new file mode ") {
            self.added = true;
            self.new_mode = Some(mode.trim().to_owned());
        } else if let Some(mode) = line.strip_prefix("deleted file mode ") {
            self.deleted = true;
            self.old_mode = Some(mode.trim().to_owned());
        } else if let Some(path) = line.strip_prefix("rename from ") {
            self.rename_from = Some(unquote(path));
        } else if let Some(path) = line.strip_prefix("rename to ") {
            self.rename_to = Some(unquote(path));
        } else if let Some(rest) = line.strip_prefix("index ") {
            // `index <old>..<new> <mode>` carries the mode when it is unchanged.
            if rest.split(' ').nth(1) == Some(GITLINK_MODE) {
                self.gitlink = true;
            }
        } else if (line.starts_with("Binary files ") && line.ends_with(" differ"))
            || line.starts_with("GIT binary patch")
        {
            self.binary = true;
        }
    }

    fn finish(self, hunks: Vec<DiffHunk>) -> GitDiff {
        let gitlink = self.gitlink
            || [&self.old_mode, &self.new_mode]
                .into_iter()
                .flatten()
                .any(|mode| mode == GITLINK_MODE);
        let status = match (self.rename_from, self.rename_to) {
            (Some(from), Some(to)) => DiffStatus::Renamed { from, to },
            _ if self.added => DiffStatus::Added,
            _ if self.deleted => DiffStatus::Deleted,
            _ => DiffStatus::Modified,
        };
        let content = if self.binary {
            DiffContent::Binary
        } else if gitlink {
            let commit = |kind| {
                hunks
                    .iter()
                    .flat_map(|hunk| &hunk.lines)
                    .find(|line| line.kind == kind)
                    .and_then(|line| line.text.strip_prefix("Subproject commit "))
                    .map(|id| id.trim().to_owned())
            };
            DiffContent::Submodule {
                old: commit(DiffLineKind::Removed),
                new: commit(DiffLineKind::Added),
            }
        } else if !hunks.is_empty() {
            DiffContent::Text(hunks)
        } else if status == DiffStatus::Modified
            && self.old_mode.is_some()
            && self.new_mode.is_some()
        {
            DiffContent::ModeOnly
        } else {
            DiffContent::Text(Vec::new())
        };
        GitDiff {
            status,
            old_mode: self.old_mode,
            new_mode: self.new_mode,
            content,
        }
    }
}

/// `@@ -a[,b] +c[,d] @@ section`; a missing length is one line.
fn parse_hunk_header(line: &str) -> Option<DiffHunk> {
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, section) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let range = |text: &str| -> Option<(u32, u32)> {
        match text.split_once(',') {
            Some((start, lines)) => Some((start.parse().ok()?, lines.parse().ok()?)),
            None => Some((text.parse().ok()?, 1)),
        }
    };
    let (old_start, old_lines) = range(old)?;
    let (new_start, new_lines) = range(new)?;
    Some(DiffHunk {
        old_start,
        old_lines,
        new_start,
        new_lines,
        section: section.strip_prefix(' ').unwrap_or(section).to_owned(),
        lines: Vec::new(),
    })
}

/// Consume the lines of `hunk` from `lines[at..]` by the lengths its header
/// declared, so a content line that looks like a header cannot end it early.
/// Returns the index after the hunk.
fn read_hunk_lines(lines: &[&str], mut at: usize, hunk: &mut DiffHunk) -> usize {
    let (mut old_left, mut new_left) = (hunk.old_lines, hunk.new_lines);
    let (mut old_number, mut new_number) = (hunk.old_start, hunk.new_start);
    while at < lines.len() {
        let line = lines[at];
        if line.starts_with('\\') {
            if let Some(previous) = hunk.lines.last_mut() {
                previous.no_newline = true;
            }
            at += 1;
            continue;
        }
        if old_left == 0 && new_left == 0 {
            break;
        }
        let (kind, text) = match line.as_bytes().first() {
            Some(b' ') => (DiffLineKind::Context, &line[1..]),
            None => (DiffLineKind::Context, ""),
            Some(b'-') => (DiffLineKind::Removed, &line[1..]),
            Some(b'+') => (DiffLineKind::Added, &line[1..]),
            Some(_) => break,
        };
        let (old, new) = match kind {
            DiffLineKind::Context => {
                old_left = old_left.saturating_sub(1);
                new_left = new_left.saturating_sub(1);
                (Some(old_number), Some(new_number))
            }
            DiffLineKind::Removed => {
                old_left = old_left.saturating_sub(1);
                (Some(old_number), None)
            }
            DiffLineKind::Added => {
                new_left = new_left.saturating_sub(1);
                (None, Some(new_number))
            }
        };
        if old.is_some() {
            old_number = old_number.saturating_add(1);
        }
        if new.is_some() {
            new_number = new_number.saturating_add(1);
        }
        hunk.lines.push(DiffLine {
            kind,
            old_number: old,
            new_number: new,
            text: text.to_owned(),
            no_newline: false,
        });
        at += 1;
    }
    at
}

/// A path as git prints it: plain, or C-quoted in double quotes with
/// backslash escapes and octal bytes.
fn unquote(path: &str) -> String {
    let Some(inner) = path
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return path.to_owned();
    };
    let bytes = inner.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'\\' || at + 1 >= bytes.len() {
            out.push(bytes[at]);
            at += 1;
            continue;
        }
        at += 1;
        match bytes[at] {
            b'a' => out.push(0x07),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(0x0b),
            digit @ b'0'..=b'7' => {
                let mut value = u32::from(digit - b'0');
                let mut taken = 1;
                while taken < 3 && at + 1 < bytes.len() && matches!(bytes[at + 1], b'0'..=b'7') {
                    at += 1;
                    value = value * 8 + u32::from(bytes[at] - b'0');
                    taken += 1;
                }
                out.push(u8::try_from(value & 0xff).unwrap_or(b'?'));
            }
            other => out.push(other),
        }
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
