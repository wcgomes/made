//! The closed set of hardened discard writes: restoring working-tree files to
//! their staged content and unstaging index entries.
//!
//! The only git writes of a discard are the eight fixed templates of
//! [`DISCARD_WRITE_ARGUMENTS`], each followed by literal paths. They run on the
//! same hardened runner as the branch writes: configuration overrides and
//! scrubbed environment of the reads, git's normal locks, hooks (those of the
//! hooks directory and those defined in configuration), submodule recursion,
//! editors, credential prompts and lazy fetching disabled, a bounded output
//! and a soft deadline after which the write is reported as still running and
//! never killed ([`WriteControl`]).
//!
//! Restoring writes files through git's checkout conversions, so it is refused
//! when the repository defines a file filter, as a branch switch is. Unstaging
//! writes only index entries, so it runs with the repository's drivers
//! neutralized, as a status read does, and is refused only when the driver
//! scopes cannot be read.
//!
//! Paths are passed to git as literal paths: `GIT_LITERAL_PATHSPECS` is set,
//! and they follow the end-of-options separator or are read NUL-separated from
//! standard input with `--pathspec-from-file=- --pathspec-file-nul`, which has
//! no command-line length limit and keeps names with newlines or bytes that
//! are not UTF-8. A git whose usage text does not list those options is given
//! the same paths as operands in bounded batches. The list on standard input
//! is a complete private file, finished before git starts.
//!
//! Literal is not exact. Git also acts on everything beneath a literal path,
//! drops whatever index entries are in the way of one it unstages, and removes
//! whatever is in the way of a file it restores: folders with ignored files and
//! other repositories in them, files in the place of a parent folder, the one
//! file two names stand for on a filesystem that folds names. No option turns
//! that off, so a discard acts only on the ordinary case and skips everything
//! else with a reason ([`SkipReason`]):
//!
//! - status and the whole index are read again, whole or not at all, and a path
//!   is skipped when it is not in its confirmed state, is flagged, in conflict,
//!   a submodule or only intended to be added, crosses the explorer root, or
//!   has entries above or beneath it that are not undone with it;
//! - a path that folds to the same name as a different one is skipped, unless
//!   both exist on disk as separate things;
//! - a restore needs its staged content to be present as file content;
//! - a name that means something else on this system, or git's own folder under
//!   any name a filesystem may give it, is skipped, and git's protections for
//!   such names are on for every process;
//! - right before each git process that restores at most [`RESTORE_GROUP`]
//!   files what is on disk is checked: exact names, real parent folders on one
//!   device, a regular file or a link, no other name for it, and the state
//!   recorded when the question opened ([`record_states`]). The same holds
//!   right before each deletion of an untracked file
//!   ([`GitRunner::check_untracked`]), whose git reads and identities of other
//!   names are made once per group of as many files.
//!
//! What remains is the time from a check until git reaches that path: a process
//! that changes the file or puts something in its way in between is not seen.
//!
//! What was done is decided by reading status again after the last write, never
//! by git's exit status, and reported path by path ([`DiscardReport`]).
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ffi::OsString,
    fs,
    io::{self, Read},
    ops::Bound,
    path::{Component, Path, PathBuf},
    sync::{Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};

use icu_casemap::CaseMapper;
use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};
use made_platform::{EntryKind, EntryState};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    git::{
        is_unborn_head, reports_error, GitCommand, GitRunError, GitRunner, Run, Template,
        COPY_LETTER,
    },
    git_branch::{
        bounded, quitting, WriteControl, DEFAULT_READ_DEADLINE, DEFAULT_WRITE_DEADLINE,
        HOOKS_MESSAGE, WRITE_OUTPUT_LIMIT,
    },
};

/// The id of the empty tree in a repository whose object format is `sha1`.
pub const EMPTY_TREE_SHA1: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// The id of the empty tree in a repository whose object format is `sha256`.
pub const EMPTY_TREE_SHA256: &str =
    "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321";

/// Why a restore was refused because of repository-defined file filters.
pub const DISCARD_FILE_FILTERS_MESSAGE: &str = "This repository defines its own file filters, so Made will not discard changes here. You can discard them in the terminal.";

/// Why an unstage was refused because the file-filter configuration cannot be
/// read.
const FILTER_READ_MESSAGE: &str = "Made could not read this repository's file filter configuration, so it changed nothing. You can unstage in the terminal.";

/// Why an unstage of an unborn repository was refused.
const OBJECT_FORMAT_MESSAGE: &str = "Made could not tell this repository's object format, so it changed nothing. You can unstage in the terminal.";

/// Why a restore is refused when the directory is not the top level of the
/// working tree.
const TOP_LEVEL_MESSAGE: &str =
    "A discard must run at the top level of the repository's working tree.";

/// Why a discard whose request names a path outside the explorer root is
/// refused. It names no path.
const OUTSIDE_MESSAGE: &str = "A path lies outside this folder, so nothing was discarded.";

/// Why a discard is refused when status or the index cannot be read whole.
const LISTING_MESSAGE: &str = "Made could not read the whole state of this repository, so it changed nothing. You can discard the changes in the terminal.";

/// Why a discard is refused when the list for git cannot be prepared.
const LIST_MESSAGE: &str =
    "Made could not prepare the list of paths for git, so git was not started.";

/// Keeps git on macOS from composing the names it is given as operands, which
/// would make it act on another path than the one listed.
const EXACT_OPERANDS: &str = "core.precomposeunicode=false";

/// Most files one git process restores: the checks on disk before it are at
/// most one such process old.
pub const RESTORE_GROUP: usize = 64;

/// How long the git reads of one group of untracked files stand: a guard that is
/// kept open, for example across a question, is checked against new ones.
pub const UNTRACKED_GROUP_LIFE: Duration = Duration::from_secs(3);

/// Most batches of operands asked about before the whole index is read instead.
const MAX_ASKED_BATCHES: usize = 4;

/// Paths per batch of operands, for a git without `--pathspec-from-file`.
const BATCH_PATHS: usize = 512;

/// Path bytes per batch of operands: well below the shortest command-line
/// limit of a supported system.
const BATCH_BYTES: usize = 16 * 1024;

// The templates end at the separator, so a path can never be read as an
// option. `--worktree` writes files from the index; `--staged` writes the
// index from `HEAD`, or from the empty tree where `HEAD` does not exist yet.
const RESTORE_ARGS: &[&str] = &["restore", "--worktree", "--"];
const RESTORE_FILE_ARGS: &[&str] = &[
    "restore",
    "--worktree",
    "--pathspec-from-file=-",
    "--pathspec-file-nul",
    "--",
];
const UNSTAGE_ARGS: &[&str] = &["restore", "--staged", "--"];
const UNSTAGE_FILE_ARGS: &[&str] = &[
    "restore",
    "--staged",
    "--pathspec-from-file=-",
    "--pathspec-file-nul",
    "--",
];
const UNSTAGE_SHA1_ARGS: &[&str] = &[
    "restore",
    "--staged",
    "--source=4b825dc642cb6eb9a060e54bf8d69288fbee4904",
    "--",
];
const UNSTAGE_SHA1_FILE_ARGS: &[&str] = &[
    "restore",
    "--staged",
    "--source=4b825dc642cb6eb9a060e54bf8d69288fbee4904",
    "--pathspec-from-file=-",
    "--pathspec-file-nul",
    "--",
];
const UNSTAGE_SHA256_ARGS: &[&str] = &[
    "restore",
    "--staged",
    "--source=6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321",
    "--",
];
const UNSTAGE_SHA256_FILE_ARGS: &[&str] = &[
    "restore",
    "--staged",
    "--source=6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321",
    "--pathspec-from-file=-",
    "--pathspec-file-nul",
    "--",
];

/// The complete set of discard writes: no other restore vector is run.
pub const DISCARD_WRITE_ARGUMENTS: &[&[&str]] = &[
    RESTORE_ARGS,
    RESTORE_FILE_ARGS,
    UNSTAGE_ARGS,
    UNSTAGE_FILE_ARGS,
    UNSTAGE_SHA1_ARGS,
    UNSTAGE_SHA1_FILE_ARGS,
    UNSTAGE_SHA256_ARGS,
    UNSTAGE_SHA256_FILE_ARGS,
];

/// The discard writes as a type: the runner starts only a [`Template`], so the
/// closed set is enforced by the type and not by comparing argument text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiscardTemplate {
    /// Working-tree files from the index, paths as operands.
    Restore,
    /// Working-tree files from the index, paths on standard input.
    RestoreFromFile,
    /// Index entries from `HEAD`, paths as operands.
    Unstage,
    /// Index entries from `HEAD`, paths on standard input.
    UnstageFromFile,
    /// Index entries from the `sha1` empty tree, paths as operands.
    UnstageUnbornSha1,
    /// Index entries from the `sha1` empty tree, paths on standard input.
    UnstageUnbornSha1FromFile,
    /// Index entries from the `sha256` empty tree, paths as operands.
    UnstageUnbornSha256,
    /// Index entries from the `sha256` empty tree, paths on standard input.
    UnstageUnbornSha256FromFile,
}

impl DiscardTemplate {
    /// The fixed argument vector.
    pub(crate) const fn args(self) -> &'static [&'static str] {
        match self {
            Self::Restore => RESTORE_ARGS,
            Self::RestoreFromFile => RESTORE_FILE_ARGS,
            Self::Unstage => UNSTAGE_ARGS,
            Self::UnstageFromFile => UNSTAGE_FILE_ARGS,
            Self::UnstageUnbornSha1 => UNSTAGE_SHA1_ARGS,
            Self::UnstageUnbornSha1FromFile => UNSTAGE_SHA1_FILE_ARGS,
            Self::UnstageUnbornSha256 => UNSTAGE_SHA256_ARGS,
            Self::UnstageUnbornSha256FromFile => UNSTAGE_SHA256_FILE_ARGS,
        }
    }

    /// The same write with its paths on standard input.
    const fn with_paths_on_stdin(self) -> Self {
        match self {
            Self::Restore | Self::RestoreFromFile => Self::RestoreFromFile,
            Self::Unstage | Self::UnstageFromFile => Self::UnstageFromFile,
            Self::UnstageUnbornSha1 | Self::UnstageUnbornSha1FromFile => {
                Self::UnstageUnbornSha1FromFile
            }
            Self::UnstageUnbornSha256 | Self::UnstageUnbornSha256FromFile => {
                Self::UnstageUnbornSha256FromFile
            }
        }
    }
}

/// Whether `args` is one of the fixed discard write templates.
pub fn is_discard_write_args(args: &[&str]) -> bool {
    DISCARD_WRITE_ARGUMENTS.contains(&args)
}

/// Which side of a path a discard acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscardKind {
    /// A row of "Changes": the working-tree file becomes its staged content.
    /// The index is not touched.
    Restore,
    /// A row of "Staged Changes": the index entry becomes its `HEAD` content.
    /// The working tree is not touched.
    Unstage,
}

/// One path of a discard, as the user confirmed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscardTarget {
    /// The path relative to the top level of the working tree, byte for byte.
    pub path: PathBuf,
    /// The previous path of a staged rename or copy, relative to the same top
    /// level. An unstage acts on both paths of a rename and only on the new
    /// path of a copy.
    pub original: Option<PathBuf>,
    /// The row letter the user confirmed: `M` or `D` for a restore (`A`, a
    /// path only intended to be added, is always skipped), `A`, `M`, `D`, `R`
    /// or [`COPY_LETTER`] for an unstage. The path is skipped when it
    /// is no longer in that state.
    pub letter: char,
    /// The working file as recorded by [`record_states`] when the question
    /// opened. Required for a restore; an unstage has none.
    pub state: Option<RecordedState>,
}

/// A discard of one section's rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscardRequest {
    /// What to do to every target.
    pub kind: DiscardKind,
    /// The explorer root relative to the top level; empty when it is the top
    /// level. A target outside it refuses the whole request.
    pub root: PathBuf,
    /// The confirmed rows.
    pub targets: Vec<DiscardTarget>,
}

/// Why a path was left alone, unchanged on disk and in the index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// Git no longer lists the path in the state the user confirmed.
    NoLongerAsConfirmed,
    /// One side of the staged rename or copy lies outside the explorer root.
    OutsideRoot,
    /// The index entry is flagged assume-unchanged or skip-worktree.
    Flagged,
    /// The index entry is in conflict.
    Unmerged,
    /// The path is a submodule.
    Submodule,
    /// The path is recorded only as intended to add.
    IntentToAdd,
    /// The index holds no entry for the path.
    NotInIndex,
    /// Entries that are not undone with it lie at, above or beneath the path.
    OtherEntries,
    /// A different path may be the same name for the filesystem.
    FoldedName,
    /// The file on disk has another exact name.
    NameNotExact,
    /// Another listed or tracked path is the same file.
    SameFile,
    /// What exists there is not a regular file or a link.
    NotPlainFile,
    /// A folder above the path is something else on disk.
    BlockedParent,
    /// A folder above the path is on another device.
    OtherDevice,
    /// The path names git's own folder.
    GitFolder,
    /// A name of the path means something else on this system.
    MisreadName,
    /// The file is not as it was when the question opened.
    ChangedSinceAsked,
    /// The file, or what was recorded of it, could not be read.
    Unreadable,
    /// Status or the index could not be read whole.
    StateUnread,
    /// The staged content is not available locally as file content.
    MissingContent,
    /// Whether the staged content is available could not be determined.
    UnknownContent,
}

impl SkipReason {
    /// The reason as text for the user. It names no path.
    pub const fn message(self) -> &'static str {
        match self {
            Self::NoLongerAsConfirmed => {
                "The change is no longer as you confirmed it, so it was left alone."
            }
            Self::OutsideRoot => {
                "The other side of this rename or copy is outside this folder. You can undo it in the terminal."
            }
            Self::Flagged => {
                "Git is told to ignore changes to this file. You can undo it in the terminal."
            }
            Self::Unmerged => "This file is in conflict. You can undo it in the terminal.",
            Self::Submodule => "This is a submodule. You can undo it in the terminal.",
            Self::IntentToAdd => {
                "This file is only marked to be added, so it has no staged content. You can undo it in the terminal."
            }
            Self::NotInIndex => {
                "This file has no staged content. You can undo it in the terminal."
            }
            Self::OtherEntries => {
                "Other entries at, above or beneath this path are not part of what you confirmed. You can undo it in the terminal."
            }
            Self::FoldedName => {
                "Another path differs from this one only in ways a filesystem may ignore. You can undo it in the terminal."
            }
            Self::NameNotExact => {
                "The name on disk is not exactly this one. You can undo it in the terminal."
            }
            Self::SameFile => {
                "Another path is the same file on disk. You can undo it in the terminal."
            }
            Self::NotPlainFile => {
                "What is there is not a regular file or a link. You can undo it in the terminal."
            }
            Self::BlockedParent => {
                "A folder of this path is something else on disk. You can undo it in the terminal."
            }
            Self::OtherDevice => {
                "A folder of this path is on another device. You can undo it in the terminal."
            }
            Self::GitFolder => {
                "This path is in git's own folder. You can undo it in the terminal."
            }
            Self::MisreadName => {
                "This name means something else on Windows. You can undo it in the terminal."
            }
            Self::ChangedSinceAsked => "changed since you asked",
            Self::Unreadable => {
                "The file could not be read, so it was left alone. You can undo it in the terminal."
            }
            Self::StateUnread => {
                "Made could not read the whole state of this repository, so it left this file alone. You can undo it in the terminal."
            }
            Self::MissingContent => {
                "The staged content of this file is not available locally. You can undo it in the terminal."
            }
            Self::UnknownContent => {
                "Made could not tell whether the staged content of this file is available. You can undo it in the terminal."
            }
        }
    }
}

/// What an incomplete restore left of the working-tree file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAfter {
    /// The file existed and is gone.
    Removed,
    /// The file is there and empty.
    Emptied,
    /// The file is there with other content.
    Changed,
}

/// What became of one target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathOutcome {
    /// Status, read after the write, no longer lists the change.
    Done,
    /// Git wrote the file and reported success, but still lists it as changed.
    StillChanged,
    /// Left alone.
    Skipped(SkipReason),
    /// Given to git and still exactly as it was: the working-tree file of a
    /// restore, the staged change of an unstage.
    NotDone,
    /// The restore did not complete and the file is not as it was.
    Incomplete {
        /// What happened to the working-tree file.
        file: FileAfter,
        /// Whether its staged content was read whole after that. Otherwise the
        /// staged content could not be read.
        staged_readable: bool,
    },
    /// Not given to git, because an earlier group failed.
    NotAttempted,
    /// Given to git, and what happened could not be established.
    Unknown,
}

impl PathOutcome {
    /// The outcome of a `kind` discard as text for the user. It names no path.
    pub const fn message(self, kind: DiscardKind) -> &'static str {
        match self {
            Self::Done => "Done.",
            Self::StillChanged => "Git wrote the file, but it is still listed as changed.",
            Self::Skipped(reason) => reason.message(),
            Self::NotDone => match kind {
                DiscardKind::Restore => "Not done; the file is unchanged.",
                DiscardKind::Unstage => "Not done; the change is still staged.",
            },
            Self::Incomplete {
                file: FileAfter::Removed,
                staged_readable: true,
            } => "The working-tree file was removed and not written again. Its staged content is intact.",
            Self::Incomplete {
                file: FileAfter::Removed,
                staged_readable: false,
            } => "The working-tree file was removed and not written again. Its staged content could not be read.",
            Self::Incomplete {
                file: FileAfter::Emptied,
                staged_readable: true,
            } => "The working-tree file was left empty. Its staged content is intact.",
            Self::Incomplete {
                file: FileAfter::Emptied,
                staged_readable: false,
            } => "The working-tree file was left empty. Its staged content could not be read.",
            Self::Incomplete {
                file: FileAfter::Changed,
                staged_readable: true,
            } => "The working-tree file was changed but not restored. Its staged content is intact.",
            Self::Incomplete {
                file: FileAfter::Changed,
                staged_readable: false,
            } => "The working-tree file was changed but not restored. Its staged content could not be read.",
            Self::NotAttempted => "Not attempted.",
            Self::Unknown => match kind {
                DiscardKind::Restore => "Made could not establish what happened to this file.",
                DiscardKind::Unstage => {
                    "Made could not establish whether this change is still staged."
                }
            },
        }
    }
}

/// The result for one target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathResult {
    /// The target's path, relative to the top level.
    pub path: PathBuf,
    /// What became of it.
    pub outcome: PathOutcome,
}

/// The result of a discard that ran, path by path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscardReport {
    /// One result per target, in request order.
    pub paths: Vec<PathResult>,
    /// Git's message, sanitized and bounded: why it failed, or a warning when
    /// it did not.
    pub message: Option<String>,
}

impl DiscardReport {
    /// Whether the step failed, so that no later step of an Undo all starts. A
    /// skipped path is not a failure.
    pub fn failed(&self) -> bool {
        self.paths.iter().any(|result| {
            matches!(
                result.outcome,
                PathOutcome::NotDone
                    | PathOutcome::Incomplete { .. }
                    | PathOutcome::NotAttempted
                    | PathOutcome::Unknown
            )
        })
    }
}

/// Outcome of a discard write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscardOutcome {
    /// Everything that was confirmed was looked at; what was written was
    /// decided by reading status again.
    Finished(DiscardReport),
    /// Git refused, or Made refused, before anything was written; the message
    /// is git's or Made's exact refusal text, sanitized and bounded.
    Refused {
        /// Why.
        message: String,
    },
    /// The repository defines its own file filters, so a restore was refused;
    /// see [`DISCARD_FILE_FILTERS_MESSAGE`]. Nothing was written.
    FileFilters,
    /// The request was refused before anything ran.
    Invalid {
        /// Why.
        reason: String,
    },
    /// Git could not run or did not finish in time; read the state again.
    Unavailable {
        /// Why.
        reason: String,
    },
    /// Something failed inside Made; what was written is not known. Read the
    /// state again.
    Unknown {
        /// Why.
        reason: String,
    },
}

// --- the recorded state of a working file -----------------------------------------

/// Largest content that is part of a [`RecordedState`]; of a larger file only
/// the metadata is.
pub const MAX_RECORDED_CONTENT: u64 = 2 * 1024 * 1024;

/// The state of one working file when the question about it opened. Opaque:
/// the machine that writes makes it and compares it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedState(Recorded);

impl RecordedState {
    /// The state of a file nothing could be recorded of: a discard with it is
    /// skipped as unreadable.
    pub const fn unreadable() -> Self {
        Self(Recorded::Unreadable)
    }

    /// Whether nothing could be recorded.
    pub const fn is_unreadable(&self) -> bool {
        matches!(self.0, Recorded::Unreadable)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Recorded {
    Absent,
    Unreadable,
    Present {
        kind: u8,
        device: u64,
        file: u64,
        size: u64,
        modified: (i64, i64),
        changed: (i64, i64),
        mode: u32,
        /// Hash of the content of a small file, or of the target of a link.
        content: Option<[u8; 32]>,
    },
}

impl Recorded {
    /// Whether both are the same file with the same content, whatever changed
    /// of its other names: judging a result, not deciding on a write.
    fn same_file_state(&self, other: &Self) -> bool {
        let comparable = |state: &Self| match state.clone() {
            Self::Present {
                kind,
                device,
                file,
                size,
                modified,
                changed: _,
                mode,
                content,
            } => Self::Present {
                kind,
                device,
                file,
                size,
                modified,
                changed: (0, 0),
                mode,
                content,
            },
            state => state,
        };
        comparable(self) == comparable(other)
    }
}

/// Record the state of the working files at `paths`, relative to the top level
/// `toplevel`, in order. Reads only and follows no link; what cannot be read is
/// recorded as unreadable. Blocking: it hashes the content of every small file.
pub fn record_states(toplevel: &Path, paths: &[PathBuf]) -> Vec<RecordedState> {
    record_states_seeing(toplevel, paths, &made_platform::entry_state)
}

/// [`record_states`] with the entries of the working tree read through `entry`.
#[doc(hidden)]
pub fn record_states_seeing(
    toplevel: &Path,
    paths: &[PathBuf],
    entry: &EntryReader,
) -> Vec<RecordedState> {
    let disk = Disk::seeing(toplevel, entry);
    paths
        .iter()
        .map(|path| {
            let recorded = match (&disk, git_path(path)) {
                (Ok(disk), Ok(path)) => disk.observe(&path),
                _ => Recorded::Unreadable,
            };
            RecordedState(recorded)
        })
        .collect()
}

/// How the checks read one entry; replaced only by tests.
#[doc(hidden)]
pub type EntryReader = dyn Fn(&Path) -> io::Result<EntryState>;

/// The working tree as the checks see it.
struct Disk<'a> {
    /// The canonical top level, for the checks.
    toplevel: PathBuf,
    /// The top level as it was given, for git.
    directory: PathBuf,
    entry: &'a EntryReader,
}

/// The exact names in directories already listed for one group of checks.
#[derive(Default)]
struct Listings(HashMap<PathBuf, Option<HashSet<Vec<u8>>>>);

impl<'a> Disk<'a> {
    fn real(toplevel: &Path) -> io::Result<Self> {
        Self::seeing(toplevel, &made_platform::entry_state)
    }

    fn seeing(toplevel: &Path, entry: &'a EntryReader) -> io::Result<Self> {
        Ok(Self {
            toplevel: fs::canonicalize(toplevel)?,
            directory: toplevel.to_path_buf(),
            entry,
        })
    }
}

impl Disk<'_> {
    /// The path of a name given in git's bytes, if this host can hold it.
    fn path(&self, git_path: &[u8]) -> Option<PathBuf> {
        let mut path = self.toplevel.clone();
        for part in git_path.split(|byte| *byte == b'/') {
            path.push(made_platform::os_string_from_bytes(part)?);
        }
        Some(path)
    }

    /// What exists under the exact name `git_path`: `None` when the filesystem
    /// finds nothing for it, or for a folder above it, at all.
    fn locate(
        &self,
        git_path: &[u8],
        listings: &mut Listings,
    ) -> Result<Option<EntryState>, SkipReason> {
        let top = (self.entry)(&self.toplevel).map_err(|_| SkipReason::Unreadable)?;
        let mut folder = self.toplevel.clone();
        let mut parts = git_path.split(|byte| *byte == b'/').peekable();
        while let Some(part) = parts.next() {
            let name = made_platform::os_string_from_bytes(part).ok_or(SkipReason::NameNotExact)?;
            let path = folder.join(name);
            let entry = match (self.entry)(&path) {
                Ok(entry) => entry,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(_) => return Err(SkipReason::Unreadable),
            };
            match listings.holds(&folder, part) {
                Some(true) => {}
                Some(false) => return Err(SkipReason::NameNotExact),
                None => return Err(SkipReason::Unreadable),
            }
            if parts.peek().is_none() {
                return Ok(Some(entry));
            }
            if entry.kind != EntryKind::Directory {
                return Err(SkipReason::BlockedParent);
            }
            if entry.device != top.device {
                return Err(SkipReason::OtherDevice);
            }
            folder = path;
        }
        Ok(None)
    }

    /// The state of the working file now. Its content is read before its
    /// metadata is read for the last time, so a write in between is seen.
    fn observe(&self, git_path: &[u8]) -> Recorded {
        let mut folder = self.toplevel.clone();
        let Some(path) = self.path(git_path) else {
            return Recorded::Unreadable;
        };
        let parts = git_path.split(|byte| *byte == b'/').count();
        for part in git_path.split(|byte| *byte == b'/').take(parts - 1) {
            let Some(name) = made_platform::os_string_from_bytes(part) else {
                return Recorded::Unreadable;
            };
            folder.push(name);
            match (self.entry)(&folder) {
                Ok(entry) if entry.kind == EntryKind::Directory => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Recorded::Absent,
                _ => return Recorded::Unreadable,
            }
        }
        let first = match (self.entry)(&path) {
            Ok(entry) => entry,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Recorded::Absent,
            Err(_) => return Recorded::Unreadable,
        };
        let Ok(content) = content_hash(&path, &first) else {
            return Recorded::Unreadable;
        };
        let last = match (self.entry)(&path) {
            Ok(entry) => entry,
            Err(_) => return Recorded::Unreadable,
        };
        let facts = |entry: &EntryState| Recorded::Present {
            kind: match entry.kind {
                EntryKind::File => 0,
                EntryKind::Symlink => 1,
                EntryKind::Directory => 2,
                EntryKind::Other => 3,
            },
            device: entry.device,
            file: entry.file,
            size: entry.size,
            modified: entry.modified,
            changed: entry.changed,
            mode: entry.mode,
            content,
        };
        if facts(&first) == facts(&last) {
            facts(&last)
        } else {
            Recorded::Unreadable
        }
    }
}

impl Listings {
    /// Whether `folder` holds an entry whose name is exactly `name`; `None`
    /// when it cannot be listed.
    fn holds(&mut self, folder: &Path, name: &[u8]) -> Option<bool> {
        if !self.0.contains_key(folder) {
            let names = fs::read_dir(folder).and_then(|entries| {
                entries
                    .map(|entry| {
                        entry.map(|entry| {
                            made_platform::os_str_to_bytes(&entry.file_name())
                                .map(std::borrow::Cow::into_owned)
                        })
                    })
                    .filter_map(Result::transpose)
                    .collect()
            });
            self.0.insert(folder.to_path_buf(), names.ok());
        }
        self.0
            .get(folder)
            .and_then(Option::as_ref)
            .map(|names| names.contains(name))
    }
}

/// The hash of a small file's content or of a link's target; nothing for
/// anything else.
fn content_hash(path: &Path, entry: &EntryState) -> io::Result<Option<[u8; 32]>> {
    let mut hash = Sha256::new();
    match entry.kind {
        EntryKind::File if entry.size <= MAX_RECORDED_CONTENT => {
            let file = made_platform::open_regular_file_nofollow(path, false)?;
            let mut content = Vec::new();
            file.take(MAX_RECORDED_CONTENT + 1)
                .read_to_end(&mut content)?;
            if content.len() as u64 != entry.size {
                return Err(io::ErrorKind::InvalidData.into());
            }
            hash.update(&content);
        }
        EntryKind::Symlink => {
            let target = fs::read_link(path)?;
            hash.update(
                made_platform::os_str_to_bytes(target.as_os_str())
                    .ok_or(io::ErrorKind::InvalidData)?,
            );
        }
        _ => return Ok(None),
    }
    Ok(Some(hash.finalize().into()))
}

// --- folded names -----------------------------------------------------------------

/// A key that is equal for every two paths a filesystem could take for one:
/// canonical decomposition, full case folding and composition of each name. A
/// name that is not valid text is compared exactly apart from ASCII case.
fn fold_key(git_path: &[u8]) -> Vec<u8> {
    if git_path.is_ascii() {
        return git_path.to_ascii_lowercase();
    }
    let mut key = Vec::with_capacity(git_path.len());
    for (index, name) in git_path.split(|byte| *byte == b'/').enumerate() {
        if index > 0 {
            key.push(b'/');
        }
        match std::str::from_utf8(name) {
            Ok(name) => {
                let decomposed = DecomposingNormalizerBorrowed::new_nfd().normalize(name);
                let folded = CaseMapper::new().fold_string(&decomposed);
                key.extend_from_slice(
                    ComposingNormalizerBorrowed::new_nfc()
                        .normalize(&folded)
                        .as_bytes(),
                );
            }
            Err(_) => key.extend_from_slice(&name.to_ascii_lowercase()),
        }
    }
    key
}

/// The folders above `git_path`, nearest the top level first.
fn parents(git_path: &[u8]) -> impl Iterator<Item = &[u8]> {
    git_path
        .iter()
        .enumerate()
        .filter(|(_, byte)| **byte == b'/')
        .map(|(at, _)| &git_path[..at])
}

/// How one exact name is used: as a path of its own, as a folder above one, or
/// both.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Role {
    path: bool,
    folder: bool,
}

/// Every exact name that shares its folded key with a path of the request or a
/// folder above one.
struct FoldedNames(HashMap<Vec<u8>, HashMap<Vec<u8>, Role>>);

impl FoldedNames {
    /// The names among `all` and `requested` that `requested` could meet.
    fn new<'a>(
        requested: impl Iterator<Item = &'a [u8]> + Clone,
        all: impl Iterator<Item = &'a [u8]>,
    ) -> Self {
        let mut names: HashMap<Vec<u8>, HashMap<Vec<u8>, Role>> = HashMap::new();
        for path in requested.clone() {
            for name in parents(path).chain([path]) {
                names.entry(fold_key(name)).or_default();
            }
        }
        for path in requested.chain(all) {
            for folder in parents(path) {
                if let Some(same) = names.get_mut(&fold_key(folder)) {
                    same.entry(folder.to_vec()).or_default().folder = true;
                }
            }
            if let Some(same) = names.get_mut(&fold_key(path)) {
                same.entry(path.to_vec()).or_default().path = true;
            }
        }
        Self(names)
    }

    /// The other exact paths whose key equals that of `path`.
    fn like<'s>(&'s self, path: &'s [u8]) -> impl Iterator<Item = &'s [u8]> {
        self.0
            .get(&fold_key(path))
            .into_iter()
            .flatten()
            .filter(move |(name, role)| role.path && name.as_slice() != path)
            .map(|(name, _)| name.as_slice())
    }

    /// Whether a name of `path` meets a different one: the two are not both on
    /// disk as different files, or different folders, each under its own exact
    /// entry, or one of them is a path where the other is a folder.
    fn collide(&self, path: &[u8], disk: &Disk<'_>, listings: &mut Listings) -> bool {
        parents(path).chain([path]).any(|name| {
            let Some(same) = self.0.get(&fold_key(name)) else {
                return true;
            };
            let role = same.get(name).copied().unwrap_or_default();
            same.iter().any(|(other, other_role)| {
                other.as_slice() != name
                    && !(role == *other_role
                        && role.path != role.folder
                        && separate(name, other, disk, listings))
            })
        })
    }
}

/// Whether both names exist under their own exact entries as different things
/// of one kind: two folders, or two that are not folders.
fn separate(one: &[u8], other: &[u8], disk: &Disk<'_>, listings: &mut Listings) -> bool {
    let mut find = |name: &[u8]| disk.locate(name, listings).ok().flatten();
    match (find(one), find(other)) {
        (Some(one), Some(other)) => {
            !one.same_file(&other)
                && (one.kind == EntryKind::Directory) == (other.kind == EntryKind::Directory)
        }
        _ => false,
    }
}

// --- what git says ------------------------------------------------------------------

/// One record of `status --porcelain=v1 -z`, byte for byte.
struct Record {
    index: u8,
    worktree: u8,
    path: Vec<u8>,
    original: Option<Vec<u8>>,
}

impl Record {
    /// Whether the record is about a tracked path.
    const fn tracked(&self) -> bool {
        !matches!(self.index, b'?' | b'!')
    }

    /// Whether the path is in conflict.
    const fn conflict(&self) -> bool {
        self.index == b'U'
            || self.worktree == b'U'
            || (self.index == b'A' && self.worktree == b'A')
            || (self.index == b'D' && self.worktree == b'D')
    }

    /// Whether the record says that something is staged.
    const fn staged(&self) -> bool {
        self.tracked() && self.index != b' '
    }
}

/// Everything status lists: every record of every path, so that an untracked
/// record never hides the staged one of the same path.
struct Status {
    records: Vec<Record>,
    by_path: HashMap<Vec<u8>, Vec<usize>>,
}

impl Status {
    /// Parse the whole output, or nothing: a record that is not understood, or
    /// one that is cut short, is an error.
    fn parse(output: &[u8]) -> Option<Self> {
        let mut records = Vec::new();
        let mut by_path: HashMap<Vec<u8>, Vec<usize>> = HashMap::new();
        let mut parts = terminated(output)?;
        while let Some(record) = parts.next() {
            let (&[index, worktree, b' '], path) = record.split_first_chunk::<3>()? else {
                return None;
            };
            let known = |code: u8| b" MTADRCU".contains(&code);
            let listed = (known(index) && known(worktree) && (index, worktree) != (b' ', b' '))
                || (index == worktree && matches!(index, b'?' | b'!'));
            if !listed || !is_relative(path) {
                return None;
            }
            let moved = |code: u8| matches!(code, b'R' | b'C');
            let original = if moved(index) || moved(worktree) {
                Some(parts.next().filter(|path| is_relative(path))?.to_vec())
            } else {
                None
            };
            by_path
                .entry(path.to_vec())
                .or_default()
                .push(records.len());
            records.push(Record {
                index,
                worktree,
                path: path.to_vec(),
                original,
            });
        }
        Some(Self { records, by_path })
    }

    /// Every record of `path`.
    fn of<'s>(&'s self, path: &[u8]) -> impl Iterator<Item = &'s Record> {
        self.by_path
            .get(path)
            .into_iter()
            .flatten()
            .map(|index| &self.records[*index])
    }

    /// Every path it names, as a file: a directory record without its slash.
    fn names(&self) -> impl Iterator<Item = &[u8]> {
        self.records.iter().flat_map(|record| {
            let path = record.path.strip_suffix(b"/").unwrap_or(&record.path);
            std::iter::once(path).chain(record.original.as_deref())
        })
    }
}

/// One entry of `ls-files -v -s -z`.
struct IndexEntry {
    tag: u8,
    submodule: bool,
    id: Vec<u8>,
    stage: u8,
}

/// The whole index by path.
struct Index(BTreeMap<Vec<u8>, Vec<IndexEntry>>);

impl Index {
    /// Parse the whole listing, or nothing.
    fn parse(output: &[u8]) -> Option<Self> {
        let mut entries: BTreeMap<Vec<u8>, Vec<IndexEntry>> = BTreeMap::new();
        for record in terminated(output)? {
            let tab = record.iter().position(|byte| *byte == b'\t')?;
            let (head, path) = (&record[..tab], &record[tab + 1..]);
            let mut fields = head.split(|byte| *byte == b' ');
            let (Some([tag]), Some(mode), Some(id), Some([stage @ b'0'..=b'3']), None) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                return None;
            };
            let octal = mode.len() == 6 && mode.iter().all(|byte| (b'0'..=b'7').contains(byte));
            if !tag.is_ascii_alphabetic() || !octal || !is_relative(path) {
                return None;
            }
            entries.entry(path.to_vec()).or_default().push(IndexEntry {
                tag: *tag,
                submodule: mode == b"160000",
                id: id.to_vec(),
                stage: stage - b'0',
            });
        }
        Some(Self(entries))
    }
}

/// The NUL-terminated records of a listing; `None` when the last one is cut.
fn terminated(output: &[u8]) -> Option<impl Iterator<Item = &[u8]>> {
    let body = match output.split_last() {
        None => output,
        Some((0, body)) => body,
        Some(_) => return None,
    };
    Some(
        body.split(|byte| *byte == 0)
            .take(if output.is_empty() { 0 } else { usize::MAX }),
    )
}

/// Whether git's path lies inside the working tree.
fn is_relative(path: &[u8]) -> bool {
    !path.is_empty()
        && !path.starts_with(b"/")
        && path
            .split(|byte| *byte == b'/')
            .all(|part| part != b"." && part != b"..")
}

/// Whether `id` is an object id that may be given to git.
fn is_object_id(id: &[u8]) -> bool {
    matches!(id.len(), 40 | 64)
        && id
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The ids of the empty file in a `sha1` and a `sha256` repository.
const EMPTY_BLOBS: [&[u8]; 2] = [
    b"e69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
    b"473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813",
];

/// What git answered about one object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    /// It is present and is file content.
    Blob,
    /// It is not present.
    Missing,
    /// It is present and is something else.
    Other,
    /// Git did not answer about it.
    None,
}

/// The answers of `cat-file --batch-check` to `asked`, in order. A line that is
/// missing, cut or not an answer to its question leaves it and every later
/// question unanswered.
fn parse_answers(asked: &[Vec<u8>], output: &[u8], by_id: bool) -> Vec<Answer> {
    let whole = output
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(&[][..], |end| &output[..end]);
    let mut lines = whole.split(|byte| *byte == b'\n');
    let mut answering = true;
    asked
        .iter()
        .map(|name| {
            let answer = lines
                .next()
                .filter(|_| answering)
                .and_then(|line| parse_answer(name, line, by_id));
            answering = answer.is_some();
            answer.unwrap_or(Answer::None)
        })
        .collect()
}

fn parse_answer(name: &[u8], line: &[u8], by_id: bool) -> Option<Answer> {
    if line.strip_prefix(name) == Some(b" missing") {
        return Some(Answer::Missing);
    }
    let mut fields = line.split(|byte| *byte == b' ');
    let (Some(id), Some(kind), Some(size), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return None;
    };
    let answered = if by_id { id == name } else { is_object_id(id) };
    if !answered || size.is_empty() || !size.iter().all(u8::is_ascii_digit) {
        return None;
    }
    match kind {
        b"blob" => Some(Answer::Blob),
        _ if !kind.is_empty() && kind.iter().all(u8::is_ascii_lowercase) => Some(Answer::Other),
        _ => None,
    }
}

// --- the plan of one step -------------------------------------------------------------

/// A request that passed validation, with paths in git's form.
struct Target<'a> {
    path: Vec<u8>,
    original: Option<Vec<u8>>,
    letter: u8,
    state: Option<&'a RecordedState>,
}

impl Target<'_> {
    /// The paths git is given for it: both of a rename, the new one of a copy.
    fn written(&self) -> impl Iterator<Item = &[u8]> {
        std::iter::once(self.path.as_slice())
            .chain(self.original.as_deref().filter(|_| self.letter == b'R'))
    }
}

/// One step: the confirmed targets, what git says, and which of the targets
/// are skipped so far.
struct Step<'a> {
    kind: DiscardKind,
    targets: Vec<Target<'a>>,
    status: Status,
    index: Index,
    /// Entries that a target must not have above or beneath it unless they are
    /// undone with it.
    entries: BTreeSet<Vec<u8>>,
    /// Both sides of every staged rename or copy that crosses the explorer root.
    crossing: HashSet<Vec<u8>>,
    /// Targets that one git process must undo together, by family: those whose
    /// paths lie above or beneath one another.
    family: Vec<usize>,
    /// The targets that write each path.
    owners: BTreeMap<Vec<u8>, Vec<usize>>,
    folded: FoldedNames,
    skipped: Vec<Option<SkipReason>>,
    /// Whether git was given the target.
    attempted: Vec<bool>,
}

impl<'a> Step<'a> {
    fn new(
        kind: DiscardKind,
        root: &[u8],
        targets: Vec<Target<'a>>,
        status: Status,
        index: Index,
    ) -> Self {
        let mut entries: BTreeSet<Vec<u8>> = index.0.keys().cloned().collect();
        if kind == DiscardKind::Unstage {
            for record in &status.records {
                if record.index == b'D' {
                    entries.insert(record.path.clone());
                }
                entries.extend(record.original.clone());
            }
        }
        let folded = FoldedNames::new(
            targets.iter().flat_map(|target| {
                std::iter::once(target.path.as_slice()).chain(target.original.as_deref())
            }),
            entries.iter().map(Vec::as_slice),
        );
        let crossing = status
            .records
            .iter()
            .filter(|record| matches!(record.index, b'R' | b'C'))
            .filter_map(|record| Some((&record.path, record.original.as_ref()?)))
            .filter(|(path, original)| in_root(root, path) != in_root(root, original))
            .flat_map(|(path, original)| [path.clone(), original.clone()])
            .collect();
        let count = targets.len();
        let mut owners: BTreeMap<Vec<u8>, Vec<usize>> = BTreeMap::new();
        for (at, target) in targets.iter().enumerate() {
            for path in target.written() {
                owners.entry(path.to_vec()).or_default().push(at);
            }
        }
        Self {
            kind,
            family: families(&targets),
            owners,
            targets,
            status,
            index,
            entries,
            crossing,
            folded,
            skipped: vec![None; count],
            attempted: vec![false; count],
        }
    }

    /// The targets that are neither skipped nor given to git yet.
    fn remaining(&self) -> Vec<usize> {
        (0..self.targets.len())
            .filter(|at| self.skipped[*at].is_none() && !self.attempted[*at])
            .collect()
    }

    /// Skip what the names and git's own listings settle.
    fn check_listings(&mut self, runner: &GitRunner) {
        for at in 0..self.targets.len() {
            self.skipped[at] = self.listed_wrong(&self.targets[at], runner);
        }
        // Every target with an entry around it that is not undone with it.
        let acted: HashSet<&[u8]> = self
            .targets
            .iter()
            .zip(&self.skipped)
            .filter(|(_, skipped)| skipped.is_none())
            .flat_map(|(target, _)| target.written())
            .collect();
        let blocked = (0..self.targets.len())
            .filter(|at| {
                self.skipped[*at].is_none()
                    && self.targets[*at]
                        .written()
                        .any(|path| self.has_others(path, &acted))
            })
            .map(|at| (at, SkipReason::OtherEntries))
            .collect();
        self.skip(blocked);
    }

    fn listed_wrong(&self, target: &Target<'_>, runner: &GitRunner) -> Option<SkipReason> {
        if target.written().any(|path| runner.misreads(path)) {
            return Some(SkipReason::MisreadName);
        }
        if self.kind == DiscardKind::Unstage && self.crossing.contains(&target.path) {
            return Some(SkipReason::OutsideRoot);
        }
        // Git refuses to put such a path back into the index, and with it every
        // other path of the same process.
        if target.written().any(in_git_folder) {
            return Some(SkipReason::GitFolder);
        }
        let entries = self.index.0.get(&target.path);
        for entry in entries.into_iter().flatten() {
            if entry.stage != 0 || entry.tag == b'M' {
                return Some(SkipReason::Unmerged);
            }
            if entry.tag != b'H' {
                return Some(SkipReason::Flagged);
            }
        }
        let mut records = self
            .status
            .of(&target.path)
            .filter(|record| record.tracked());
        match self.kind {
            DiscardKind::Restore => {
                // A path only intended to be added counts as absent from what
                // is staged, so it is added on disk or deleted from the index
                // although the index lists it.
                let intended = |record: &Record| {
                    record.worktree == b'A' || (record.index == b'D' && entries.is_some())
                };
                if self.status.of(&target.path).any(intended) {
                    return Some(SkipReason::IntentToAdd);
                }
                if !records.any(|record| {
                    !record.conflict() && row_letter(record.worktree) == Some(target.letter)
                }) {
                    return Some(SkipReason::NoLongerAsConfirmed);
                }
                match entries.map(Vec::as_slice) {
                    Some([entry]) if entry.submodule => Some(SkipReason::Submodule),
                    Some([_]) => None,
                    _ => Some(SkipReason::NotInIndex),
                }
            }
            DiscardKind::Unstage => {
                let confirmed = records.any(|record| {
                    !record.conflict()
                        && row_letter(record.index) == Some(target.letter)
                        && (matches!(record.index, b'R' | b'C')) == (target.original.is_some())
                        && record
                            .original
                            .as_deref()
                            .filter(|_| target.original.is_some())
                            == target.original.as_deref()
                });
                if !confirmed {
                    return Some(SkipReason::NoLongerAsConfirmed);
                }
                // What a rename or a deletion took out of the index is in it
                // again, for example intended to be added: undoing the one
                // would drop the other.
                let gone = match target.letter {
                    b'R' => target.original.as_deref(),
                    b'D' => Some(target.path.as_slice()),
                    _ => None,
                };
                gone.is_some_and(|path| self.index.0.contains_key(path))
                    .then_some(SkipReason::OtherEntries)
            }
        }
    }

    /// Skip targets for their reasons, then every other one that has them above
    /// or beneath one of its paths: a skipped target is an entry that is not
    /// undone with it.
    fn skip(&mut self, reasons: Vec<(usize, SkipReason)>) {
        let mut queue = Vec::with_capacity(reasons.len());
        for (at, reason) in reasons {
            self.skipped[at] = Some(reason);
            queue.push(at);
        }
        while let Some(at) = queue.pop() {
            let around: Vec<usize> = self.targets[at]
                .written()
                .filter(|path| self.entries.contains(*path))
                .flat_map(|path| self.owners_around(path))
                .collect();
            for other in around {
                if self.skipped[other].is_none() && !self.attempted[other] {
                    self.skipped[other] = Some(SkipReason::OtherEntries);
                    queue.push(other);
                }
            }
        }
    }

    /// The targets that write a path above or beneath `path`.
    fn owners_around(&self, path: &[u8]) -> Vec<usize> {
        let beneath = [path, b"/"].concat();
        let below = self
            .owners
            .range::<[u8], _>((Bound::Included(beneath.as_slice()), Bound::Unbounded))
            .take_while(|(owned, _)| owned.starts_with(&beneath))
            .flat_map(|(_, owners)| owners);
        parents(path)
            .filter_map(|folder| self.owners.get(folder))
            .flatten()
            .chain(below)
            .copied()
            .collect()
    }

    fn has_others(&self, path: &[u8], acted: &HashSet<&[u8]>) -> bool {
        if parents(path).any(|folder| self.entries.contains(folder) && !acted.contains(folder)) {
            return true;
        }
        let beneath = [path, b"/"].concat();
        self.entries
            .range::<[u8], _>((Bound::Included(beneath.as_slice()), Bound::Unbounded))
            .take_while(|entry| entry.starts_with(&beneath))
            .any(|entry| !acted.contains(entry.as_slice()))
    }

    /// Skip what the disk settles for the targets `group`, then whatever that
    /// leaves with other entries around it.
    fn check_disk(&mut self, group: &[usize], disk: &Disk<'_>) {
        let mut listings = Listings::default();
        let others = match self.kind {
            DiscardKind::Restore => self.identities(group, disk),
            DiscardKind::Unstage => HashMap::new(),
        };
        let mut reasons = Vec::with_capacity(group.len());
        for &at in group {
            let target = &self.targets[at];
            // The two paths of a rename that fold to one name never coexist
            // on every filesystem, whatever is on disk here.
            let case_only = target
                .original
                .as_deref()
                .is_some_and(|original| fold_key(original) == fold_key(&target.path));
            let meets = case_only
                || target
                    .written()
                    .any(|path| self.folded.collide(path, disk, &mut listings));
            let reason = match self.kind {
                _ if meets => Some(SkipReason::FoldedName),
                DiscardKind::Unstage => None,
                DiscardKind::Restore => check_file(
                    &target.path,
                    target.state,
                    Purpose::Restore,
                    &others,
                    disk,
                    &mut listings,
                )
                .err(),
            };
            reasons.push(reason);
        }
        self.skip(
            group
                .iter()
                .zip(reasons)
                .filter_map(|(at, reason)| Some((*at, reason?)))
                .collect(),
        );
    }

    /// What every other path that is listed, or could be meant, names now, by
    /// identity.
    fn identities(&self, group: &[usize], disk: &Disk<'_>) -> Identities {
        let like = group
            .iter()
            .flat_map(|at| self.folded.like(&self.targets[*at].path));
        identities(self.status.names().chain(like), disk)
    }
}

/// For each target the first of those it belongs together with: one has a path
/// above a path of the other.
fn families(targets: &[Target<'_>]) -> Vec<usize> {
    fn root(family: &mut [usize], mut at: usize) -> usize {
        while family[at] != at {
            family[at] = family[family[at]];
            at = family[at];
        }
        at
    }
    let owner: HashMap<&[u8], usize> = targets
        .iter()
        .enumerate()
        .flat_map(|(at, target)| target.written().map(move |path| (path, at)))
        .collect();
    let mut family: Vec<usize> = (0..targets.len()).collect();
    for (at, target) in targets.iter().enumerate() {
        for folder in target.written().flat_map(parents) {
            if let Some(&above) = owner.get(folder) {
                let (one, other) = (root(&mut family, at), root(&mut family, above));
                family[one.max(other)] = one.min(other);
            }
        }
    }
    (0..targets.len()).map(|at| root(&mut family, at)).collect()
}

/// The names of each file, by device and file number.
type Identities = HashMap<(u64, u64), Vec<Vec<u8>>>;

/// The identity of what each of `names` names, if anything.
fn identities<'n>(names: impl Iterator<Item = &'n [u8]>, disk: &Disk<'_>) -> Identities {
    let mut found = Identities::new();
    for name in names {
        let Some(Ok(entry)) = disk.path(name).map(|path| (disk.entry)(&path)) else {
            continue;
        };
        found
            .entry((entry.device, entry.file))
            .or_default()
            .push(name.to_vec());
    }
    found
}

/// What is about to happen to a working file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Restore,
    Delete,
}

/// Whether the working file at `path` may be replaced or deleted: it exists
/// under its exact name below real folders on the device of the top level, is
/// a regular file or a link (or, for a restore, nothing), no other listed path
/// is the same file, and it is as recorded.
fn check_file(
    path: &[u8],
    state: Option<&RecordedState>,
    purpose: Purpose,
    others: &Identities,
    disk: &Disk<'_>,
    listings: &mut Listings,
) -> Result<(), SkipReason> {
    match disk.locate(path, listings)? {
        None if purpose == Purpose::Restore => {}
        None => return Err(SkipReason::NotPlainFile),
        Some(entry) => {
            if !matches!(entry.kind, EntryKind::File | EntryKind::Symlink) {
                return Err(SkipReason::NotPlainFile);
            }
            for other in others
                .get(&(entry.device, entry.file))
                .into_iter()
                .flatten()
                .filter(|other| *other != path)
            {
                // A name that went since is no other name any more.
                let still = disk
                    .path(other)
                    .and_then(|path| (disk.entry)(&path).ok())
                    .is_some_and(|other| other.same_file(&entry));
                if !still {
                    continue;
                }
                let own_entry = matches!(disk.locate(other, listings), Ok(Some(_)));
                if entry.links <= 1 || !own_entry {
                    return Err(SkipReason::SameFile);
                }
            }
        }
    }
    // Last, because it is what a program writing the file changes.
    match (state.map(|state| &state.0), disk.observe(path)) {
        (None | Some(Recorded::Unreadable), _) | (_, Recorded::Unreadable) => {
            Err(SkipReason::Unreadable)
        }
        (Some(recorded), now) if *recorded == now => Ok(()),
        _ => Err(SkipReason::ChangedSinceAsked),
    }
}

/// Whether a component of `path` is git's own folder, or a name that some
/// filesystem reads as it: `.git` in any letter case, with trailing dots or
/// spaces, with a stream suffix, with characters HFS+ ignores, or its short
/// name on NTFS. Git writes such a path when a crafted index holds it, also
/// where the folder does not exist yet.
fn in_git_folder(path: &[u8]) -> bool {
    path.split(|byte| matches!(byte, b'/' | b'\\')).any(|name| {
        // The stream of a file or folder follows a colon.
        let name = name.split(|byte| *byte == b':').next().unwrap_or(name);
        let visible: String = match std::str::from_utf8(name) {
            Ok(name) => name.chars().filter(|c| !is_ignored_by_hfs(*c)).collect(),
            Err(_) => return false,
        };
        let key = fold_key(visible.trim_end_matches(['.', ' ']).as_bytes());
        key == b".git"
            || key
                .strip_prefix(b"git~")
                .is_some_and(|number| !number.is_empty() && number.iter().all(u8::is_ascii_digit))
    })
}

/// The characters HFS+ leaves out when it compares names.
const fn is_ignored_by_hfs(character: char) -> bool {
    matches!(
        character,
        '\u{200c}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{206a}'..='\u{206f}'
            | '\u{feff}'
    )
}

/// Whether `path` lies beneath the explorer root `root`; an empty root is the
/// top level.
fn in_root(root: &[u8], path: &[u8]) -> bool {
    root.is_empty()
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with(b"/"))
}

// --- running a discard -------------------------------------------------------------------

/// Largest output of the status and index reads of a discard, and of its
/// object checks. They run where the write runs and are never shown or sent,
/// so neither the display nor the protocol bound applies; beyond it the
/// discard is refused, because a cut list would hide entries.
const LISTING_LIMIT: u64 = 128 * 1024 * 1024;

/// How the paths of one discard are given to git.
struct Write<'a> {
    template: DiscardTemplate,
    /// On standard input, or as operands.
    from_file: bool,
    overrides: &'a [String],
    control: &'a WriteControl<'a>,
}

/// How one group of paths was given to git.
enum Wrote {
    Done,
    Warning(String),
    Failed(String),
    /// Nothing was started: the list could not be prepared or git could not
    /// be started.
    NotStarted(DiscardOutcome),
    Aborted,
}

impl GitRunner {
    /// Run one discard in the repository whose working tree has its top level
    /// at `toplevel`. See [`Self::write_discard_with`].
    pub fn write_discard(&self, toplevel: &Path, request: &DiscardRequest) -> DiscardOutcome {
        self.write_discard_with(toplevel, request, &WriteControl::default())
    }

    /// Run one discard under `control`: a write still running at its soft
    /// deadline is never killed, `control.on_pending` is called once and the
    /// result is returned when git finishes; only `control.abort` ends it
    /// early, killing git's whole process group.
    ///
    /// In order, and each step refuses the discard with nothing written when
    /// it fails: the request is validated and `toplevel` must be the top level
    /// of its working tree; the hooks defined in configuration are read and
    /// disabled; a restore reads the filter-driver scopes and is refused with
    /// [`DiscardOutcome::FileFilters`] when the repository defines a driver
    /// (or when git cannot report scopes and any driver is configured), an
    /// unstage neutralizes the repository's drivers and is refused when the
    /// scopes cannot be read; status and the whole index are read; every
    /// target that is not the ordinary case is skipped with a reason; a
    /// restore asks whether the staged content is present; an unstage in a
    /// repository with no commit uses the empty tree of its object format.
    ///
    /// Then the paths go to git in groups, restores at most [`RESTORE_GROUP`]
    /// at a time, each after its checks on disk were made again. A group that
    /// fails ends the discard. What happened is decided by one status read
    /// after the last group, never by git's exit status.
    pub fn write_discard_with(
        &self,
        toplevel: &Path,
        request: &DiscardRequest,
        control: &WriteControl<'_>,
    ) -> DiscardOutcome {
        self.write_discard_seeing(toplevel, request, control, &made_platform::entry_state)
    }

    /// [`Self::write_discard_with`] with the entries of the working tree read
    /// through `entry`.
    #[doc(hidden)]
    pub fn write_discard_seeing(
        &self,
        toplevel: &Path,
        request: &DiscardRequest,
        control: &WriteControl<'_>,
        entry: &EntryReader,
    ) -> DiscardOutcome {
        match Disk::seeing(toplevel, entry) {
            Ok(disk) => match self.for_discard().try_discard(&disk, request, control) {
                Ok(outcome) | Err(outcome) => outcome,
            },
            Err(error) => DiscardOutcome::Unavailable {
                reason: bounded(&format!("the repository cannot be resolved: {error}")),
            },
        }
    }

    fn try_discard(
        &self,
        disk: &Disk<'_>,
        request: &DiscardRequest,
        control: &WriteControl<'_>,
    ) -> Result<DiscardOutcome, DiscardOutcome> {
        // The reads that precede a write are killed at the runner's deadline;
        // the soft deadline only governs the write.
        let deadline = self.read_deadline();
        if quitting(control) {
            return Err(closing());
        }
        let Checked {
            root,
            targets,
            position,
        } = validate(request).map_err(|reason| DiscardOutcome::Invalid { reason })?;
        let toplevel = &disk.directory;
        self.confirm_top_level(disk, deadline, control)?;
        let mut overrides = self.hook_settings(toplevel, deadline, control)?;
        overrides.push(EXACT_OPERANDS.to_owned());
        match request.kind {
            DiscardKind::Restore => self.allow_restore(toplevel, deadline, control)?,
            DiscardKind::Unstage => {
                overrides.extend(self.neutralized_drivers(toplevel, deadline, control)?);
            }
        }
        let status = self.read_whole_status(toplevel, deadline, control)?;
        let index = self.read_index(toplevel, deadline, control)?;
        let mut step = Step::new(request.kind, &root, targets, status, index);
        step.check_listings(self);
        let template = match request.kind {
            DiscardKind::Restore => {
                self.check_objects(&mut step, toplevel, deadline, control)?;
                DiscardTemplate::Restore
            }
            DiscardKind::Unstage => {
                if step.remaining().is_empty() {
                    DiscardTemplate::Unstage
                } else {
                    self.unstage_template(toplevel, deadline, control)?
                }
            }
        };
        let from_file = !step.remaining().is_empty()
            && self.supports_pathspec_file(toplevel, deadline, control)?;
        let write = Write {
            template,
            from_file,
            overrides: &overrides,
            control,
        };
        let written = self.write_groups(&mut step, &write, disk)?;
        // One position per requested target: a target named twice has one result.
        let results = self.judge(&step, &written, disk, control)?;
        Ok(DiscardOutcome::Finished(DiscardReport {
            paths: request
                .targets
                .iter()
                .zip(position)
                .map(|(target, at)| PathResult {
                    path: target.path.clone(),
                    outcome: results[at],
                })
                .collect(),
            message: written.message,
        }))
    }

    /// Why a restore in the working tree at `toplevel` would be refused as a
    /// whole now, whatever its targets, or `None`. The checks are the ones
    /// [`Self::write_discard_with`] makes before its first write, in the same
    /// order, and the answer is the outcome it would return. Reads only; the
    /// write checks everything again.
    pub fn restore_refusal(
        &self,
        toplevel: &Path,
        control: &WriteControl<'_>,
    ) -> Option<DiscardOutcome> {
        let disk = match Disk::real(toplevel) {
            Ok(disk) => disk,
            Err(error) => {
                return Some(DiscardOutcome::Unavailable {
                    reason: bounded(&format!("the repository cannot be resolved: {error}")),
                })
            }
        };
        self.for_discard().restore_checks(&disk, control).err()
    }

    fn restore_checks(
        &self,
        disk: &Disk<'_>,
        control: &WriteControl<'_>,
    ) -> Result<(), DiscardOutcome> {
        let deadline = self.read_deadline();
        if quitting(control) {
            return Err(closing());
        }
        let toplevel = &disk.directory;
        self.confirm_top_level(disk, deadline, control)?;
        self.hook_settings(toplevel, deadline, control)?;
        self.allow_restore(toplevel, deadline, control)?;
        self.read_whole_status(toplevel, deadline, control)?;
        self.read_index(toplevel, deadline, control)?;
        Ok(())
    }

    /// Which of `paths`, relative to `toplevel`, the index records as a
    /// submodule, so that a restore would skip them. Asks for those paths
    /// only, literally; more of them than a few processes take are looked up
    /// in the whole index, read once. Reads only.
    ///
    /// # Errors
    ///
    /// The index could not be read whole for them, or a path cannot be asked
    /// about: nothing is known of any of them.
    pub fn submodules_among(
        &self,
        toplevel: &Path,
        paths: &[PathBuf],
    ) -> Result<Vec<PathBuf>, DiscardOutcome> {
        self.submodules_among_with(toplevel, paths, &WriteControl::default())
    }

    /// [`Self::submodules_among`], stopped when `control.abort` is set.
    ///
    /// # Errors
    ///
    /// See [`Self::submodules_among`].
    pub fn submodules_among_with(
        &self,
        toplevel: &Path,
        paths: &[PathBuf],
        control: &WriteControl<'_>,
    ) -> Result<Vec<PathBuf>, DiscardOutcome> {
        let runner = self.for_discard();
        let deadline = runner.read_deadline();
        let overrides = [EXACT_OPERANDS.to_owned()];
        let mut asked = Vec::with_capacity(paths.len());
        for path in paths {
            asked.push(git_path(path).map_err(|reason| DiscardOutcome::Invalid { reason })?);
        }
        let submodules = |index: Index| {
            index.0.into_iter().filter_map(|(path, entries)| {
                entries.iter().any(|entry| entry.submodule).then_some(path)
            })
        };
        let mut batches: Vec<&[Vec<u8>]> = Vec::new();
        let mut rest = asked.as_slice();
        while !rest.is_empty() {
            let mut bytes = 0;
            let count = rest
                .iter()
                .take(BATCH_PATHS)
                .take_while(|path| {
                    bytes += path.len() + 1;
                    bytes <= BATCH_BYTES
                })
                .count()
                .max(1);
            let (batch, later) = rest.split_at(count);
            batches.push(batch);
            rest = later;
        }
        let mut found = HashSet::new();
        if batches.len() > MAX_ASKED_BATCHES {
            let index = runner.read_index(toplevel, deadline, control)?;
            found.extend(submodules(index));
            batches.clear();
        }
        for batch in batches {
            let operands = batch
                .iter()
                .map(|path| made_platform::os_string_from_bytes(path))
                .collect::<Option<Vec<OsString>>>()
                .ok_or_else(|| DiscardOutcome::Invalid {
                    reason: "A path cannot be passed to git on this system.".to_owned(),
                })?;
            let run = Run {
                literal_pathspecs: true,
                abort: control.abort,
                ..Run::read(GitCommand::RecoverFiles, &operands, Some(LISTING_LIMIT))
            };
            let output = runner
                .spawn(&run, &overrides, toplevel, true, Some(deadline))
                .map_err(|error| listing_failed(&error))?;
            let index = Index::parse(&output.stdout).ok_or_else(|| DiscardOutcome::Refused {
                message: LISTING_MESSAGE.to_owned(),
            })?;
            found.extend(submodules(index));
        }
        Ok(paths
            .iter()
            .zip(&asked)
            .filter(|(_, bytes)| found.contains(*bytes))
            .map(|(path, _)| path.clone())
            .collect())
    }

    fn read_deadline(&self) -> Instant {
        Instant::now() + self.limits().deadline.unwrap_or(DEFAULT_READ_DEADLINE)
    }

    /// `toplevel` must be the top level of its working tree, so that every
    /// path is read the way the status that listed it read it.
    fn confirm_top_level(
        &self,
        disk: &Disk<'_>,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> Result<(), DiscardOutcome> {
        let output = self
            .read_fixed(
                GitCommand::ShowToplevel,
                &disk.directory,
                Some(deadline),
                self.read_cap(),
                control.abort,
            )
            .map_err(|error| read_failed(&error))?;
        let line = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let same = made_platform::os_string_from_bytes(line)
            .and_then(|reported| fs::canonicalize(reported).ok())
            .is_some_and(|reported| reported == disk.toplevel);
        if same {
            Ok(())
        } else {
            Err(DiscardOutcome::Invalid {
                reason: TOP_LEVEL_MESSAGE.to_owned(),
            })
        }
    }

    /// `-c` settings that disable every configuration-defined hook, or the
    /// refusal of the write when they cannot be established.
    fn hook_settings(
        &self,
        directory: &Path,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> Result<Vec<String>, DiscardOutcome> {
        match self.hook_overrides(directory, Some(deadline), control.abort) {
            Ok(overrides) => Ok(overrides),
            Err(GitRunError::Aborted) => Err(closing()),
            Err(GitRunError::Spawn(error)) => Err(DiscardOutcome::Unavailable {
                reason: bounded(&format!("could not start git: {error}")),
            }),
            Err(GitRunError::Deadline) => Err(timed_out()),
            Err(_) => Err(DiscardOutcome::Refused {
                message: HOOKS_MESSAGE.to_owned(),
            }),
        }
    }

    /// Whether a restore may run: no filter driver is controlled by the
    /// repository, so no repository program runs and nothing is neutralized.
    fn allow_restore(
        &self,
        directory: &Path,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> Result<(), DiscardOutcome> {
        match self.repository_filter_drivers(directory, false, Some(deadline), control.abort) {
            Ok(drivers) if drivers.is_empty() => Ok(()),
            Err(GitRunError::Aborted) => Err(closing()),
            Err(GitRunError::Spawn(error)) => Err(DiscardOutcome::Unavailable {
                reason: bounded(&format!("could not start git: {error}")),
            }),
            Err(GitRunError::Deadline) => Err(timed_out()),
            Ok(_) | Err(_) => Err(DiscardOutcome::FileFilters),
        }
    }

    /// `-c` settings that disable every repository-controlled filter driver
    /// (every driver on a git that cannot report scopes), or the refusal of
    /// the unstage when the scopes cannot be read.
    fn neutralized_drivers(
        &self,
        directory: &Path,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> Result<Vec<String>, DiscardOutcome> {
        match self.repository_filter_drivers(directory, false, Some(deadline), control.abort) {
            Ok(drivers) => Ok(crate::git::driver_overrides(drivers)),
            Err(GitRunError::Aborted) => Err(closing()),
            Err(GitRunError::Spawn(error)) => Err(DiscardOutcome::Unavailable {
                reason: bounded(&format!("could not start git: {error}")),
            }),
            Err(GitRunError::Deadline) => Err(timed_out()),
            Err(_) => Err(DiscardOutcome::Refused {
                message: FILTER_READ_MESSAGE.to_owned(),
            }),
        }
    }

    /// The status of the whole working tree, read whole under the filter rules
    /// of every status read.
    fn read_whole_status(
        &self,
        toplevel: &Path,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> Result<Status, DiscardOutcome> {
        let overrides = self.neutralized_drivers(toplevel, deadline, control)?;
        let run = Run {
            abort: control.abort,
            ..Run::read(GitCommand::Status, &[], Some(LISTING_LIMIT))
        };
        let output = self
            .spawn(&run, &overrides, toplevel, true, Some(deadline))
            .map_err(|error| listing_failed(&error))?;
        Status::parse(&output.stdout).ok_or_else(|| DiscardOutcome::Refused {
            message: LISTING_MESSAGE.to_owned(),
        })
    }

    /// The whole index, from the top level: without operands git lists only
    /// what lies beneath its directory.
    fn read_index(
        &self,
        toplevel: &Path,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> Result<Index, DiscardOutcome> {
        let run = Run {
            abort: control.abort,
            ..Run::read(GitCommand::RecoverFiles, &[], Some(LISTING_LIMIT))
        };
        let output = self
            .spawn(&run, &[], toplevel, true, Some(deadline))
            .map_err(|error| listing_failed(&error))?;
        Index::parse(&output.stdout).ok_or_else(|| DiscardOutcome::Refused {
            message: LISTING_MESSAGE.to_owned(),
        })
    }

    /// Skip every restore whose staged content is not present as file content,
    /// or is only the placeholder of a path intended to be added.
    fn check_objects(
        &self,
        step: &mut Step<'_>,
        toplevel: &Path,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> Result<(), DiscardOutcome> {
        let mut reasons = Vec::new();
        let mut asked = Vec::new();
        let mut asking = Vec::new();
        for at in step.remaining() {
            match step.index.0.get(&step.targets[at].path).map(Vec::as_slice) {
                Some([entry]) if is_object_id(&entry.id) => {
                    asked.push(entry.id.clone());
                    asking.push(at);
                }
                _ => reasons.push((at, SkipReason::UnknownContent)),
            }
        }
        let answers = self.ask_objects(&asked, true, toplevel, deadline, control)?;
        let mut named = Vec::new();
        let mut naming = Vec::new();
        for ((at, id), answer) in asking.into_iter().zip(&asked).zip(answers) {
            match answer {
                Answer::Blob if EMPTY_BLOBS.contains(&id.as_slice()) => {
                    // A path only intended to be added holds the empty file
                    // too; only `HEAD` tells it from a committed empty file.
                    let path = &step.targets[at].path;
                    if path.contains(&b'\n') {
                        reasons.push((at, SkipReason::UnknownContent));
                    } else {
                        named.push([b"HEAD:", path.as_slice()].concat());
                        naming.push(at);
                    }
                }
                Answer::Blob => {}
                Answer::Missing | Answer::Other => {
                    reasons.push((at, SkipReason::MissingContent));
                }
                Answer::None => reasons.push((at, SkipReason::UnknownContent)),
            }
        }
        let answers = self.ask_objects(&named, false, toplevel, deadline, control)?;
        for (at, answer) in naming.into_iter().zip(answers) {
            let unchanged = step
                .status
                .of(&step.targets[at].path)
                .all(|record| !record.staged());
            match answer {
                Answer::Blob => {}
                Answer::Missing if unchanged => reasons.push((at, SkipReason::IntentToAdd)),
                Answer::Missing => {}
                Answer::Other | Answer::None => {
                    reasons.push((at, SkipReason::UnknownContent));
                }
            }
        }
        step.skip(reasons);
        Ok(())
    }

    /// What git answers about the objects `asked`, which are ids or names. A
    /// git that fails, or does not answer, leaves them unanswered.
    fn ask_objects(
        &self,
        asked: &[Vec<u8>],
        by_id: bool,
        toplevel: &Path,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> Result<Vec<Answer>, DiscardOutcome> {
        if asked.is_empty() {
            return Ok(Vec::new());
        }
        let mut list = asked.join(&b'\n');
        list.push(b'\n');
        let input = self.list_input(&list).map_err(|_| list_failed())?;
        let run = Run {
            stdin: Some(&input),
            any_exit_is_output: true,
            abort: control.abort,
            ..Run::read(GitCommand::ObjectCheck, &[], Some(LISTING_LIMIT))
        };
        match self.spawn(&run, &[], toplevel, false, Some(deadline)) {
            Ok(output) => Ok(parse_answers(asked, &output.stdout, by_id)),
            Err(GitRunError::Aborted) => Err(closing()),
            Err(_) => Ok(vec![Answer::None; asked.len()]),
        }
    }

    /// The template of an unstage: from `HEAD`, or from the empty tree of the
    /// repository's object format while `HEAD` does not exist yet.
    fn unstage_template(
        &self,
        toplevel: &Path,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> Result<DiscardTemplate, DiscardOutcome> {
        match self.read_fixed(
            GitCommand::Branch,
            toplevel,
            Some(deadline),
            self.read_cap(),
            control.abort,
        ) {
            Ok(_) => return Ok(DiscardTemplate::Unstage),
            Err(error) if is_unborn_head(&error) => {}
            Err(error) => return Err(read_failed(&error)),
        }
        let answer = match self.read_fixed(
            GitCommand::ObjectFormat,
            toplevel,
            Some(deadline),
            self.read_cap(),
            control.abort,
        ) {
            Ok(output) => String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            Err(GitRunError::Failed { .. }) => String::new(),
            Err(error) => return Err(read_failed(&error)),
        };
        match answer.as_str() {
            "sha1" => Ok(DiscardTemplate::UnstageUnbornSha1),
            "sha256" => Ok(DiscardTemplate::UnstageUnbornSha256),
            // A git before 2.29 does not know the option and prints it back
            // with exit status 0; only sha1 repositories existed then.
            "--show-object-format" => Ok(DiscardTemplate::UnstageUnbornSha1),
            _ => Err(DiscardOutcome::Refused {
                message: OBJECT_FORMAT_MESSAGE.to_owned(),
            }),
        }
    }

    /// Whether this git program lists `--pathspec-from-file` and
    /// `--pathspec-file-nul` in the usage text of `restore`, probed once per
    /// program. A probe that fails is not remembered and means no.
    fn supports_pathspec_file(
        &self,
        directory: &Path,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> Result<bool, DiscardOutcome> {
        static PROBED: OnceLock<Mutex<HashMap<OsString, bool>>> = OnceLock::new();
        let probed = PROBED.get_or_init(Mutex::default);
        let known = probed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(self.program())
            .copied();
        if let Some(known) = known {
            return Ok(known);
        }
        let run = Run {
            abort: control.abort,
            exit_usage_is_output: true,
            ..Run::read(GitCommand::RestoreUsage, &[], self.read_cap())
        };
        match self.spawn(&run, &[], directory, false, Some(deadline)) {
            Ok(output) => {
                let usage = format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    output.stderr
                );
                // The usage lists them as `--[no-]pathspec-from-file <file>`.
                let supported =
                    usage.contains("pathspec-from-file") && usage.contains("pathspec-file-nul");
                probed
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(self.program().to_owned(), supported);
                Ok(supported)
            }
            Err(GitRunError::Aborted) => Err(closing()),
            Err(_) => Ok(false),
        }
    }

    /// Give the remaining targets to git in groups, each right after its
    /// checks on disk. Fails only when nothing was written at all, or Made is
    /// closing.
    fn write_groups(
        &self,
        step: &mut Step<'_>,
        write: &Write<'_>,
        disk: &Disk<'_>,
    ) -> Result<Written, DiscardOutcome> {
        let control = write.control;
        let mut written = Written {
            message: None,
            failed: vec![false; step.targets.len()],
        };
        // `on_pending` is called once for the whole discard, whatever the
        // number of invocations, and its time counts from the first of them:
        // the reads before are bounded separately and killed at theirs.
        let announced = Cell::new(false);
        let announce = || {
            if !announced.replace(true) {
                if let Some(on_pending) = control.on_pending {
                    on_pending();
                }
            }
        };
        let soft_deadline = Instant::now()
            + control
                .soft_deadline
                .or(self.limits().deadline)
                .unwrap_or(DEFAULT_WRITE_DEADLINE);
        let mut started = false;
        loop {
            let group = next_group(step, write.from_file);
            if group.is_empty() {
                return Ok(written);
            }
            if Instant::now() >= soft_deadline {
                announce();
            }
            step.check_disk(&group, disk);
            let group: Vec<usize> = group
                .into_iter()
                .filter(|at| step.skipped[*at].is_none())
                .collect();
            if group.is_empty() {
                continue;
            }
            // Quitting during the checks: never start a write that would be
            // killed at once.
            if quitting(control) {
                return Err(closing());
            }
            let paths = step.operands(&group);
            match self.write_paths(write, &paths, &disk.directory, &announce, soft_deadline) {
                Wrote::Done => {}
                Wrote::Warning(message) => {
                    written.message.get_or_insert(message);
                }
                Wrote::Failed(message) => {
                    written.message = Some(message);
                    for at in group {
                        step.attempted[at] = true;
                        written.failed[at] = true;
                    }
                    return Ok(written);
                }
                Wrote::NotStarted(outcome) if !started => return Err(outcome),
                Wrote::NotStarted(outcome) => {
                    written.message = match outcome {
                        DiscardOutcome::Refused { message } => Some(message),
                        DiscardOutcome::Unavailable { reason }
                        | DiscardOutcome::Invalid { reason } => Some(reason),
                        _ => None,
                    };
                    return Ok(written);
                }
                Wrote::Aborted => return Err(closing()),
            }
            started = true;
            for at in group {
                step.attempted[at] = true;
            }
        }
    }

    /// Give `paths` to one git process, as a complete list on its standard
    /// input or as operands.
    fn write_paths(
        &self,
        write: &Write<'_>,
        paths: &[&[u8]],
        toplevel: &Path,
        announce: &dyn Fn(),
        soft_deadline: Instant,
    ) -> Wrote {
        let mut operands = Vec::new();
        let mut input = None;
        let template = if write.from_file {
            let mut list = Vec::with_capacity(paths.iter().map(|path| path.len() + 1).sum());
            for path in paths {
                list.extend_from_slice(path);
                list.push(0);
            }
            match self.list_input(&list) {
                Ok(file) => input = Some(file),
                Err(_) => return Wrote::NotStarted(list_failed()),
            }
            write.template.with_paths_on_stdin()
        } else {
            for path in paths {
                match made_platform::os_string_from_bytes(path) {
                    Some(operand) => operands.push(operand),
                    None => {
                        return Wrote::NotStarted(DiscardOutcome::Invalid {
                            reason: "A path cannot be passed to git on this system.".to_owned(),
                        })
                    }
                }
            }
            write.template
        };
        let run = Run {
            template: Template::Discard(template),
            operands: &operands,
            max_output_bytes: Some(
                self.limits()
                    .max_output_bytes
                    .map_or(WRITE_OUTPUT_LIMIT, |cap| cap.min(WRITE_OUTPUT_LIMIT)),
            ),
            truncate_output: true,
            exit_one_is_output: false,
            exit_usage_is_output: false,
            any_exit_is_output: false,
            stdin: input.as_ref(),
            literal_pathspecs: true,
            on_deadline: Some(announce),
            abort: write.control.abort,
        };
        match self.spawn(&run, write.overrides, toplevel, false, Some(soft_deadline)) {
            // A trusted filter that fails without being required makes git say
            // so and write the unfiltered content.
            Ok(output) if reports_error(&output.stderr) => Wrote::Warning(bounded(&output.stderr)),
            Ok(output) if output.incomplete => {
                Wrote::Warning("Git finished, but its output was incomplete.".to_owned())
            }
            Ok(_) => Wrote::Done,
            Err(GitRunError::Aborted) => Wrote::Aborted,
            Err(GitRunError::Spawn(error)) => Wrote::NotStarted(DiscardOutcome::Unavailable {
                reason: bounded(&format!("could not start git: {error}")),
            }),
            Err(GitRunError::Failed { stderr, .. }) => Wrote::Failed(if stderr.is_empty() {
                "Git refused the operation.".to_owned()
            } else {
                bounded(&stderr)
            }),
            Err(error) => Wrote::Failed(bounded(&error.to_string())),
        }
    }

    /// What became of every target, from one status read after the last write.
    fn judge(
        &self,
        step: &Step<'_>,
        written: &Written,
        disk: &Disk<'_>,
        control: &WriteControl<'_>,
    ) -> Result<Vec<PathOutcome>, DiscardOutcome> {
        let after = if step.attempted.contains(&true) {
            let read = self.read_whole_status(&disk.directory, self.read_deadline(), control);
            if quitting(control) {
                return Err(closing());
            }
            read.ok()
        } else {
            None
        };
        let staged: HashSet<&[u8]> = after
            .iter()
            .flat_map(|after| &after.records)
            .filter(|record| record.staged())
            .flat_map(|record| {
                let deleted = record.original.as_deref().filter(|_| record.index == b'R');
                std::iter::once(record.path.as_slice()).chain(deleted)
            })
            .collect();
        // The index after the write, read only when a file was left behind.
        let mut index_after: Option<Option<Index>> = None;
        let mut outcomes = Vec::with_capacity(step.targets.len());
        for (at, target) in step.targets.iter().enumerate() {
            outcomes.push(match (step.skipped[at], step.attempted[at], &after) {
                (Some(reason), _, _) => PathOutcome::Skipped(reason),
                (None, false, _) => PathOutcome::NotAttempted,
                (None, true, None) => PathOutcome::Unknown,
                (None, true, Some(after)) => match step.kind {
                    DiscardKind::Unstage => {
                        if target.written().any(|path| staged.contains(path)) {
                            PathOutcome::NotDone
                        } else {
                            PathOutcome::Done
                        }
                    }
                    DiscardKind::Restore => {
                        let left = judge_restore(target, written.failed[at], after, disk);
                        match left {
                            Left::Settled(outcome) => outcome,
                            Left::Incomplete(file) => {
                                let index = index_after.get_or_insert_with(|| {
                                    self.read_index(&disk.directory, self.read_deadline(), control)
                                        .ok()
                                });
                                PathOutcome::Incomplete {
                                    file,
                                    staged_readable: self.staged_readable(
                                        step,
                                        target,
                                        index.as_ref(),
                                        disk,
                                        control,
                                    ),
                                }
                            }
                        }
                    }
                },
            });
        }
        Ok(outcomes)
    }

    /// Whether the staged content that was to be restored is still in the index
    /// and can be read whole.
    fn staged_readable(
        &self,
        step: &Step<'_>,
        target: &Target<'_>,
        after: Option<&Index>,
        disk: &Disk<'_>,
        control: &WriteControl<'_>,
    ) -> bool {
        let id = |index: &Index| match index.0.get(&target.path).map(Vec::as_slice) {
            Some([entry]) if is_object_id(&entry.id) => Some(entry.id.clone()),
            _ => None,
        };
        let Some(id) = id(&step.index).filter(|before| after.and_then(id).as_ref() == Some(before))
        else {
            return false;
        };
        let Ok(id) = String::from_utf8(id) else {
            return false;
        };
        let operands = [OsString::from(id)];
        let run = Run {
            // The content itself is not used, whatever its size.
            truncate_output: true,
            abort: control.abort,
            ..Run::read(GitCommand::ObjectContent, &operands, Some(1024))
        };
        self.spawn(
            &run,
            &[],
            &disk.directory,
            false,
            Some(self.read_deadline()),
        )
        .is_ok()
    }

    /// The output cap of a read on this runner.
    fn read_cap(&self) -> Option<u64> {
        Some(
            self.limits()
                .max_output_bytes
                .unwrap_or(crate::protocol::MAX_GIT_BYTES),
        )
    }

    /// Prepare the deletion of the untracked files of `request`. What they are
    /// checked against is read when the first file of each group of at most
    /// [`RESTORE_GROUP`] is checked, so never before an earlier step ended.
    /// Nothing is deleted here or by [`Self::check_untracked`].
    ///
    /// # Errors
    ///
    /// The refusal of the whole request, when it names a path outside the
    /// explorer root or the directory is not the top level.
    pub fn untracked_guard(
        &self,
        toplevel: &Path,
        request: &UntrackedRequest,
        control: &WriteControl<'_>,
    ) -> Result<UntrackedGuard, DiscardOutcome> {
        let runner = self.for_discard();
        if quitting(control) {
            return Err(closing());
        }
        let invalid = |reason| DiscardOutcome::Invalid { reason };
        let root = root_path(&request.root).map_err(invalid)?;
        let mut targets = Vec::with_capacity(request.targets.len());
        for target in &request.targets {
            let path = git_path(&target.path).map_err(invalid)?;
            if !in_root(&root, &path) {
                return Err(invalid(OUTSIDE_MESSAGE.to_owned()));
            }
            targets.push((path, target.state.clone()));
        }
        let disk = Disk::real(toplevel).map_err(|error| DiscardOutcome::Unavailable {
            reason: bounded(&format!("the repository cannot be resolved: {error}")),
        })?;
        runner.confirm_top_level(&disk, runner.read_deadline(), control)?;
        Ok(UntrackedGuard {
            toplevel: disk.toplevel,
            directory: disk.directory,
            targets,
            group: None,
            unread: None,
        })
    }

    /// What the files of group `number` are checked against, read now: status,
    /// with its filter scopes, and the index, the folded names and the
    /// identities that follow from them.
    fn read_untracked_group(
        &self,
        targets: &[(Vec<u8>, RecordedState)],
        number: usize,
        disk: &Disk<'_>,
        control: &WriteControl<'_>,
    ) -> Result<UntrackedGroup, DiscardOutcome> {
        let deadline = self.read_deadline();
        let status = self.read_whole_status(&disk.directory, deadline, control)?;
        let index = self.read_index(&disk.directory, deadline, control)?;
        let files = targets.chunks(RESTORE_GROUP).nth(number).unwrap_or(&[]);
        let folded = FoldedNames::new(
            files.iter().map(|(path, _)| path.as_slice()),
            index.0.keys().map(Vec::as_slice),
        );
        let like = files.iter().flat_map(|(path, _)| folded.like(path));
        let others = identities(status.names().chain(like), disk);
        Ok(UntrackedGroup {
            number,
            read: Instant::now(),
            status,
            others,
            folded,
            checked: HashSet::new(),
        })
    }

    /// Whether target `at` of `guard`'s request may be deleted now; run
    /// immediately before each deletion. Once for its group, which is read
    /// when the first of it is checked: it is untracked and not ignored, and
    /// no tracked or listed path is or could be the same file. For each file:
    /// it exists under its exact name as a regular file or a link below real
    /// folders of the working tree's device, and is as recorded when the
    /// question opened. A file checked a second time, and a group older than
    /// [`UNTRACKED_GROUP_LIFE`], are read again. When the reads of a group
    /// fail, every file of it is skipped without reading again.
    ///
    /// # Errors
    ///
    /// Why the file must be left alone.
    pub fn check_untracked(
        &self,
        guard: &mut UntrackedGuard,
        at: usize,
        control: &WriteControl<'_>,
    ) -> Result<(), SkipReason> {
        self.check_untracked_seeing(guard, at, control, &made_platform::entry_state)
    }

    /// [`Self::check_untracked`] with the entries of the working tree read
    /// through `entry`.
    #[doc(hidden)]
    pub fn check_untracked_seeing(
        &self,
        guard: &mut UntrackedGuard,
        at: usize,
        control: &WriteControl<'_>,
        entry: &EntryReader,
    ) -> Result<(), SkipReason> {
        let (path, state) = guard
            .targets
            .get(at)
            .ok_or(SkipReason::NoLongerAsConfirmed)?;
        if self.misreads(path) {
            return Err(SkipReason::MisreadName);
        }
        let disk = Disk {
            toplevel: guard.toplevel.clone(),
            directory: guard.directory.clone(),
            entry,
        };
        let number = at / RESTORE_GROUP;
        if guard.unread == Some(number) {
            return Err(SkipReason::StateUnread);
        }
        let current = guard.group.take().filter(|group| {
            group.number == number
                && !group.checked.contains(&at)
                && group.read.elapsed() < UNTRACKED_GROUP_LIFE
        });
        let group = match current {
            Some(group) => group,
            None => self
                .for_discard()
                .read_untracked_group(&guard.targets, number, &disk, control)
                .map_err(|_| {
                    guard.unread = Some(number);
                    SkipReason::StateUnread
                })?,
        };
        let group = guard.group.insert(group);
        group.checked.insert(at);
        if !group.status.of(path).any(|record| record.index == b'?') {
            return Err(SkipReason::NoLongerAsConfirmed);
        }
        let mut listings = Listings::default();
        if group.folded.collide(path, &disk, &mut listings) {
            return Err(SkipReason::FoldedName);
        }
        check_file(
            path,
            Some(state),
            Purpose::Delete,
            &group.others,
            &disk,
            &mut listings,
        )
    }
}

/// One untracked file the user confirmed to delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UntrackedTarget {
    /// The path relative to the top level, byte for byte.
    pub path: PathBuf,
    /// The file as recorded by [`record_states`] when the question opened.
    pub state: RecordedState,
}

/// The untracked files of one confirmed deletion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UntrackedRequest {
    /// The explorer root relative to the top level; empty when it is the top
    /// level.
    pub root: PathBuf,
    /// The confirmed rows.
    pub targets: Vec<UntrackedTarget>,
}

/// What [`GitRunner::check_untracked`] compares each untracked file with.
pub struct UntrackedGuard {
    toplevel: PathBuf,
    directory: PathBuf,
    targets: Vec<(Vec<u8>, RecordedState)>,
    group: Option<UntrackedGroup>,
    /// The group whose reads failed last: all of its files are skipped.
    unread: Option<usize>,
}

/// What one group of untracked files is checked against.
struct UntrackedGroup {
    number: usize,
    /// When the reads ended: slow reads never make every file read again.
    read: Instant,
    status: Status,
    folded: FoldedNames,
    others: Identities,
    /// The targets already checked against it.
    checked: HashSet<usize>,
}

/// How far the groups got.
struct Written {
    /// Git's message of a failure, else of a warning.
    message: Option<String>,
    /// The targets whose git process reported failure.
    failed: Vec<bool>,
}

impl Step<'_> {
    /// The paths git is given for `group`, without those that lie beneath
    /// another path of the step: git's prefix matching covers them, and would
    /// fail on them once they are undone.
    fn operands<'s>(&'s self, group: &[usize]) -> Vec<&'s [u8]> {
        let acted: HashSet<&[u8]> = self
            .targets
            .iter()
            .zip(&self.skipped)
            .filter(|(_, skipped)| skipped.is_none())
            .flat_map(|(target, _)| target.written())
            .collect();
        group
            .iter()
            .flat_map(|at| self.targets[*at].written())
            .filter(|path| !parents(path).any(|folder| acted.contains(folder)))
            .collect()
    }
}

/// The next targets for one git process: at most [`RESTORE_GROUP`] restores,
/// and as operands at most [`BATCH_PATHS`] paths and [`BATCH_BYTES`] bytes. A
/// family of targets is never split.
fn next_group(step: &Step<'_>, from_file: bool) -> Vec<usize> {
    let mut remaining = step.remaining();
    remaining.sort_by_key(|at| step.family[*at]);
    let (mut paths, mut bytes) = (0, 0);
    let mut group: Vec<usize> = Vec::new();
    for family in remaining.chunk_by(|one, other| step.family[*one] == step.family[*other]) {
        for at in family {
            for path in step.targets[*at].written() {
                paths += 1;
                bytes += path.len() + 1;
            }
        }
        let full = (step.kind == DiscardKind::Restore && paths > RESTORE_GROUP)
            || (!from_file && (paths > BATCH_PATHS || bytes > BATCH_BYTES));
        if full && !group.is_empty() {
            break;
        }
        group.extend(family);
    }
    group
}

/// What a restore left, as far as status and the file tell.
enum Left {
    Settled(PathOutcome),
    Incomplete(FileAfter),
}

fn judge_restore(target: &Target<'_>, failed: bool, after: &Status, disk: &Disk<'_>) -> Left {
    let now = disk.observe(&target.path);
    let before = target.state.map(|state| &state.0);
    let changed = after
        .of(&target.path)
        .any(|record| record.tracked() && record.worktree != b' ');
    let untracked = after.of(&target.path).any(|record| !record.tracked());
    match now {
        Recorded::Unreadable => Left::Settled(PathOutcome::Unknown),
        _ if untracked => Left::Settled(PathOutcome::Unknown),
        Recorded::Present { .. } if !changed => Left::Settled(PathOutcome::Done),
        now if before.is_some_and(|before| before.same_file_state(&now)) => {
            Left::Settled(PathOutcome::NotDone)
        }
        Recorded::Absent => Left::Incomplete(FileAfter::Removed),
        Recorded::Present {
            kind: 0, size: 0, ..
        } => Left::Incomplete(FileAfter::Emptied),
        Recorded::Present { .. } if failed => Left::Incomplete(FileAfter::Changed),
        Recorded::Present { .. } => Left::Settled(PathOutcome::StillChanged),
    }
}

fn closing() -> DiscardOutcome {
    DiscardOutcome::Unavailable {
        reason: "Made is closing; the repository state is unknown until it is read again."
            .to_owned(),
    }
}

fn timed_out() -> DiscardOutcome {
    DiscardOutcome::Unavailable {
        reason:
            "Git did not finish in time; the repository state is unknown until it is read again."
                .to_owned(),
    }
}

/// A list for git could not be prepared: nothing was started.
fn list_failed() -> DiscardOutcome {
    DiscardOutcome::Refused {
        message: LIST_MESSAGE.to_owned(),
    }
}

/// A read before the write that failed: nothing was written.
fn read_failed(error: &GitRunError) -> DiscardOutcome {
    match error {
        GitRunError::Aborted => closing(),
        GitRunError::Deadline => timed_out(),
        GitRunError::Failed { stderr, .. } => DiscardOutcome::Refused {
            message: if stderr.is_empty() {
                "Git refused the operation.".to_owned()
            } else {
                bounded(stderr)
            },
        },
        other => DiscardOutcome::Unavailable {
            reason: bounded(&other.to_string()),
        },
    }
}

/// A status or index read that was not whole: nothing was written.
fn listing_failed(error: &GitRunError) -> DiscardOutcome {
    match error {
        GitRunError::OutputLimit | GitRunError::Deadline => DiscardOutcome::Refused {
            message: LISTING_MESSAGE.to_owned(),
        },
        other => read_failed(other),
    }
}

/// A request that passed validation, with paths in git's form.
struct Checked<'a> {
    root: Vec<u8>,
    /// The distinct targets.
    targets: Vec<Target<'a>>,
    /// For each requested target, which of the distinct ones it is.
    position: Vec<usize>,
}

/// Validate the request and put its paths in git's form.
fn validate(request: &DiscardRequest) -> Result<Checked<'_>, String> {
    if request.targets.is_empty() {
        return Err("There is nothing to discard.".to_owned());
    }
    let root = root_path(&request.root)?;
    let mut targets: Vec<Target<'_>> = Vec::with_capacity(request.targets.len());
    let mut position = Vec::with_capacity(request.targets.len());
    let mut known: HashMap<Vec<u8>, usize> = HashMap::new();
    for target in &request.targets {
        let allowed: &[char] = match request.kind {
            DiscardKind::Restore => &['M', 'D', 'A'],
            DiscardKind::Unstage => &['A', 'M', 'D', 'R', COPY_LETTER],
        };
        if !allowed.contains(&target.letter) {
            return Err(format!(
                "A {:?} row cannot be discarded this way.",
                target.letter
            ));
        }
        let moved = matches!(target.letter, 'R' | COPY_LETTER);
        let original = match (&target.original, moved) {
            (Some(original), true) => Some(git_path(original)?),
            (None, true) => {
                return Err("A staged rename or copy needs its previous path.".to_owned());
            }
            (Some(_), false) => {
                return Err("Only a staged rename or copy has a previous path.".to_owned());
            }
            (None, false) => None,
        };
        if (request.kind == DiscardKind::Restore) != target.state.is_some() {
            return Err(match request.kind {
                DiscardKind::Restore => "The state of the file was not recorded.".to_owned(),
                DiscardKind::Unstage => "An unstage has no recorded file state.".to_owned(),
            });
        }
        let path = git_path(&target.path)?;
        if !in_root(&root, &path) || original.as_ref().is_some_and(|path| !in_root(&root, path)) {
            return Err(OUTSIDE_MESSAGE.to_owned());
        }
        let checked = Target {
            path,
            original,
            letter: target.letter as u8,
            state: target.state.as_ref(),
        };
        match known.get(&checked.path) {
            Some(&at) => {
                let first = &targets[at];
                if (&first.original, first.letter, first.state)
                    != (&checked.original, checked.letter, checked.state)
                {
                    return Err("A path is named twice in different ways.".to_owned());
                }
                position.push(at);
            }
            None => {
                known.insert(checked.path.clone(), targets.len());
                position.push(targets.len());
                targets.push(checked);
            }
        }
    }
    Ok(Checked {
        root,
        targets,
        position,
    })
}

/// The explorer root in git's form; empty for the top level.
fn root_path(root: &Path) -> Result<Vec<u8>, String> {
    if root.as_os_str().is_empty() {
        Ok(Vec::new())
    } else {
        git_path(root)
    }
}

/// A path relative to the top level, as git's bytes with `/` separators.
/// Refuses what could name another path than the one listed: an empty path,
/// an absolute one, `.` or `..` components and a NUL byte.
fn git_path(path: &Path) -> Result<Vec<u8>, String> {
    let invalid = || "A path is not inside the repository, so nothing was discarded.".to_owned();
    let mut bytes = Vec::new();
    for component in path.components() {
        let Component::Normal(part) = component else {
            return Err(invalid());
        };
        let part = made_platform::os_str_to_bytes(part).ok_or_else(invalid)?;
        if part.contains(&0) {
            return Err(invalid());
        }
        if !bytes.is_empty() {
            bytes.push(b'/');
        }
        bytes.extend_from_slice(&part);
    }
    if bytes.is_empty() {
        Err(invalid())
    } else {
        Ok(bytes)
    }
}

/// The row letter of one status column, as the git view names it.
const fn row_letter(code: u8) -> Option<u8> {
    match code {
        b'A' => Some(b'A'),
        b'M' | b'T' => Some(b'M'),
        b'D' => Some(b'D'),
        b'R' => Some(b'R'),
        b'C' => Some(COPY_LETTER as u8),
        _ => None,
    }
}
