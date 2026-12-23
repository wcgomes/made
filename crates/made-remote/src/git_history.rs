//! Hardened commit history reads.
//!
//! The commit list of the Repos view and the files one commit changed. Both
//! are reads of the closed allowlist of [`crate::git`] under the hardening of
//! every read: nothing is fetched, no repository program runs and no working
//! tree file is opened. Commits are named by full object ids only
//! ([`CommitId`]), so no revision syntax, branch name or option can be passed
//! in. The change of one file is read as a diff ([`crate::git_diff`]).
use std::{
    ffi::OsString,
    fmt,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{
    discard_protocol::GitPath,
    git::{shown_path, ChangeKind, GitCommand, GitRunError, GitRunner, Run},
    git_discard::{EMPTY_TREE_SHA1, EMPTY_TREE_SHA256},
    sanitize::sanitize_display,
};

/// Commits asked for at first, and how many more each further page adds.
pub const HISTORY_PAGE: u32 = 200;
/// Most commits one read lists. Older commits are not shown.
pub const MAX_HISTORY_COMMITS: u32 = 5_000;
/// Most files listed for one commit.
pub const MAX_COMMIT_FILES: usize = 5_000;

/// Longest subject, author, reference name and failure reason kept, in
/// characters.
const MAX_SUBJECT_CHARS: usize = 300;
const MAX_AUTHOR_CHARS: usize = 100;
const MAX_DATE_CHARS: usize = 40;
const MAX_REF_CHARS: usize = 250;
const MAX_REASON_CHARS: usize = 512;
/// Most references kept for one commit.
const MAX_COMMIT_REFS: usize = 500;

/// Largest git output read for the list or for one commit's files.
const MAX_OUTPUT_BYTES: u64 = 8 * 1024 * 1024;

/// Wall-clock bound of a history read on a runner that sets no deadline.
const DEFAULT_DEADLINE: Duration = Duration::from_secs(30);

/// The full object id of a commit: 40 (SHA-1) or 64 (SHA-256) hexadecimal
/// digits and nothing else, on the wire as in a git argument.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CommitId {
    /// Lowercase hexadecimal digits; those past `len` are zero bytes.
    digits: [u8; 64],
    len: u8,
}

impl CommitId {
    /// `None` unless `text` is a full object id.
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if !matches!(bytes.len(), 40 | 64) || !bytes.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let mut digits = [0; 64];
        for (digit, byte) in digits.iter_mut().zip(bytes) {
            *digit = byte.to_ascii_lowercase();
        }
        Some(Self {
            digits,
            len: if bytes.len() == 40 { 40 } else { 64 },
        })
    }

    /// The whole id.
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.digits[..usize::from(self.len)]).unwrap_or_default()
    }

    /// The first 8 digits, as the head line shows a commit.
    pub fn short(&self) -> &str {
        &self.as_str()[..8]
    }

    /// The empty tree of the object format this id belongs to: what a commit
    /// without a parent is compared with.
    pub(crate) const fn empty_tree(&self) -> &'static str {
        if self.len == 40 {
            EMPTY_TREE_SHA1
        } else {
            EMPTY_TREE_SHA256
        }
    }
}

impl fmt::Debug for CommitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CommitId({})", self.as_str())
    }
}

impl TryFrom<String> for CommitId {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value).ok_or("not a full object id")
    }
}

impl From<CommitId> for String {
    fn from(id: CommitId) -> Self {
        id.as_str().to_owned()
    }
}

/// A reference that points at a commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommitRef {
    /// A detached `HEAD`.
    Head,
    /// A local branch; `current` when `HEAD` is on it.
    Local {
        /// Name without `refs/heads/`.
        name: String,
        /// Whether it is checked out.
        current: bool,
    },
    /// A remote-tracking branch, as `<remote>/<branch>`.
    Remote {
        /// Name without `refs/remotes/`.
        name: String,
    },
    /// A tag.
    Tag {
        /// Name without `refs/tags/`.
        name: String,
    },
}

/// One commit of the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    /// Its id.
    pub id: CommitId,
    /// Parents in git's order; the first is what the commit is compared with.
    pub parents: Vec<CommitId>,
    /// Author name.
    pub author: String,
    /// Author date in the author's time zone, as `2026-01-31 09:30:00 +0100`.
    pub date: String,
    /// References at the commit.
    pub refs: Vec<CommitRef>,
    /// First line of the message.
    pub subject: String,
}

/// The newest commits reachable from `HEAD`, every branch, every
/// remote-tracking branch and every tag, children before their parents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitList {
    /// The commits.
    pub commits: Vec<Commit>,
    /// There are older commits than those listed.
    pub more: bool,
    /// Stands for every reference and `HEAD` when the list was read; see
    /// [`HistoryQuery::Log`].
    pub refs: u64,
}

/// One file a commit changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommittedFile {
    /// How it changed.
    pub kind: ChangeKind,
    /// Path relative to the explorer root.
    pub path: GitPath,
    /// Previous path of a rename, when inside the explorer root.
    pub original: Option<GitPath>,
    /// A submodule's recorded commit rather than a file.
    pub submodule: bool,
}

impl CommittedFile {
    /// The path as this host names it.
    pub fn native_path(&self) -> PathBuf {
        shown_path(self.path.as_bytes())
    }

    /// The previous path as this host names it.
    pub fn native_original(&self) -> Option<PathBuf> {
        self.original
            .as_ref()
            .map(|path| shown_path(path.as_bytes()))
    }
}

/// The files one commit changed against its first parent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitFiles {
    /// Files inside the explorer root, in git's order.
    pub files: Vec<CommittedFile>,
    /// How many more files changed outside the explorer root.
    pub outside: u32,
    /// More files changed than [`MAX_COMMIT_FILES`].
    pub truncated: bool,
}

/// What to read of the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum HistoryQuery {
    /// The newest `limit` commits. When the references still are those that
    /// [`CommitList::refs`] stood for in `known`, the answer is
    /// [`HistoryRead::Unchanged`] and the history is not walked again.
    Log {
        /// Most commits to list, at most [`MAX_HISTORY_COMMITS`].
        limit: u32,
        /// `refs` of the list the caller already has with this limit.
        known: Option<u64>,
    },
    /// The files `commit` changed against `parent`, its first parent, or all
    /// its files when it has none.
    Files {
        /// The commit.
        commit: CommitId,
        /// Its first parent.
        parent: Option<CommitId>,
    },
}

/// Outcome of a history read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryRead {
    /// The commit list.
    Log(CommitList),
    /// The references did not change: the caller's list still stands.
    Unchanged,
    /// The files of the commit asked for.
    Files(CommitFiles),
    /// The read failed, was refused or git could not run.
    Unavailable {
        /// Why.
        reason: String,
    },
}

impl HistoryRead {
    /// An unavailable answer with `reason`, made safe to show.
    pub fn unavailable(reason: &str) -> Self {
        Self::Unavailable {
            reason: sanitize_display(reason, MAX_REASON_CHARS),
        }
    }
}

impl HistoryRead {
    /// Whether this can be an answer to `query`: of its kind, within its
    /// bounds and with text that is safe to show. A server's answer is checked
    /// before it is used.
    pub fn is_sound_for(&self, query: &HistoryQuery) -> bool {
        let sound = |text: &str, max: usize| sanitize_display(text, max) == text;
        match (self, query) {
            (Self::Log(list), HistoryQuery::Log { limit, .. }) => {
                list.commits.len() <= usize::try_from(*limit).unwrap_or(usize::MAX)
                    && list.commits.iter().all(|commit| {
                        sound(&commit.subject, MAX_SUBJECT_CHARS)
                            && sound(&commit.author, MAX_AUTHOR_CHARS)
                            && sound(&commit.date, MAX_DATE_CHARS)
                            && commit.refs.len() <= MAX_COMMIT_REFS
                            && commit.refs.iter().all(|reference| match reference {
                                CommitRef::Head => true,
                                CommitRef::Local { name, .. }
                                | CommitRef::Remote { name }
                                | CommitRef::Tag { name } => sound(name, MAX_REF_CHARS),
                            })
                    })
            }
            (Self::Unchanged, HistoryQuery::Log { known, .. }) => known.is_some(),
            (Self::Files(files), HistoryQuery::Files { .. }) => {
                files.files.len() <= MAX_COMMIT_FILES
            }
            (Self::Unavailable { reason }, _) => sound(reason, MAX_REASON_CHARS),
            _ => false,
        }
    }
}

impl GitRunner {
    /// Answer `query` for the explorer root `directory`.
    pub fn read_history(&self, directory: &Path, query: &HistoryQuery) -> HistoryRead {
        let deadline = Instant::now() + self.limits().deadline.unwrap_or(DEFAULT_DEADLINE);
        let read = match query {
            HistoryQuery::Log { limit, known } => {
                self.read_log(directory, *limit, *known, deadline)
            }
            HistoryQuery::Files { commit, parent } => {
                self.read_commit_files(directory, commit, parent.as_ref(), deadline)
            }
        };
        read.unwrap_or_else(|error| HistoryRead::unavailable(&error.to_string()))
    }

    fn history_output(
        &self,
        command: GitCommand,
        operands: &[OsString],
        directory: &Path,
        deadline: Instant,
    ) -> Result<Vec<u8>, GitRunError> {
        let run = Run::read(command, operands, Some(MAX_OUTPUT_BYTES));
        self.spawn(&run, &[], directory, false, Some(deadline))
            .map(|output| output.stdout)
    }

    fn read_log(
        &self,
        directory: &Path,
        limit: u32,
        known: Option<u64>,
        deadline: Instant,
    ) -> Result<HistoryRead, GitRunError> {
        let limit = limit.clamp(1, MAX_HISTORY_COMMITS);
        // Both commands exit 1, quietly, when there is nothing to print: no
        // reference at all, and a detached `HEAD`.
        let quiet = |command| match self.history_output(command, &[], directory, deadline) {
            Err(GitRunError::Failed {
                code: Some(1),
                stderr,
            }) if stderr.is_empty() => Ok(Vec::new()),
            other => other,
        };
        // Read before the list: a reference that moves in between makes the
        // next read differ, never the other way round.
        let mut hasher = std::hash::DefaultHasher::new();
        let branch = quiet(GitCommand::BranchCurrent)?;
        branch.hash(&mut hasher);
        let references = quiet(GitCommand::References)?;
        references.hash(&mut hasher);
        let refs = hasher.finish();
        if known == Some(refs) {
            return Ok(HistoryRead::Unchanged);
        }
        // One more than asked tells whether there are older ones.
        let operands = [
            OsString::from(format!("--max-count={}", limit + 1)),
            OsString::from("--"),
        ];
        let output = self.history_output(GitCommand::CommitLog, &operands, directory, deadline)?;
        let mut commits = parse_log(&output);
        mark_head(&mut commits, &branch, &references);
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let more = commits.len() > limit;
        commits.truncate(limit);
        Ok(HistoryRead::Log(CommitList {
            commits,
            more,
            refs,
        }))
    }

    fn read_commit_files(
        &self,
        directory: &Path,
        commit: &CommitId,
        parent: Option<&CommitId>,
        deadline: Instant,
    ) -> Result<HistoryRead, GitRunError> {
        // Git ends the prefix with one newline; the folder's own name may hold
        // others.
        let mut prefix = self.history_output(GitCommand::PathPrefix, &[], directory, deadline)?;
        if prefix.last() == Some(&b'\n') {
            prefix.pop();
        }
        let operands = [
            OsString::from(parent.map_or(commit.empty_tree(), CommitId::as_str)),
            OsString::from(commit.as_str()),
            OsString::from("--"),
        ];
        let output =
            self.history_output(GitCommand::CommitFiles, &operands, directory, deadline)?;
        Ok(HistoryRead::Files(parse_files(&output, &prefix)))
    }
}

/// Parse NUL-terminated records of six fields: id, parents, author, date,
/// references and subject. Malformed records are skipped.
fn parse_log(output: &[u8]) -> Vec<Commit> {
    let fields: Vec<&[u8]> = output.split(|byte| *byte == 0).collect();
    fields
        .as_chunks::<6>()
        .0
        .iter()
        .filter_map(|record| {
            let text = |at: usize| String::from_utf8_lossy(record[at]);
            Some(Commit {
                id: CommitId::parse(&text(0))?,
                parents: text(1).split(' ').filter_map(CommitId::parse).collect(),
                author: sanitize_display(&text(2), MAX_AUTHOR_CHARS),
                date: sanitize_display(&text(3), MAX_DATE_CHARS),
                refs: parse_refs(&text(4)),
                subject: sanitize_display(&text(5), MAX_SUBJECT_CHARS),
            })
        })
        .collect()
}

/// Label the commit checked out, from `symbolic-ref --short HEAD` (empty when
/// detached) and `show-ref --head`. The list itself cannot say it: git before
/// 2.39 knows no reference pattern that keeps `HEAD`.
fn mark_head(commits: &mut [Commit], branch: &[u8], references: &[u8]) {
    let references = String::from_utf8_lossy(references);
    let head = references
        .lines()
        .find_map(|line| CommitId::parse(line.strip_suffix(" HEAD")?));
    let Some(commit) = head.and_then(|head| commits.iter_mut().find(|commit| commit.id == head))
    else {
        return;
    };
    let branch = sanitize_display(String::from_utf8_lossy(branch).trim_end(), MAX_REF_CHARS);
    if branch.is_empty() {
        commit.refs.insert(0, CommitRef::Head);
    } else {
        let named = |wanted: &str| {
            commit.refs.iter().position(
                |reference| matches!(reference, CommitRef::Local { name, .. } if name == wanted),
            )
        };
        // Git says `heads/main` when a tag is called `main` too.
        let full = branch.strip_prefix("heads/");
        let (at, name) = match (named(&branch), full.and_then(named)) {
            (None, Some(at)) => (Some(at), full.unwrap_or(&branch)),
            (at, _) => (at, branch.as_str()),
        };
        let current = CommitRef::Local {
            name: name.to_owned(),
            current: true,
        };
        if let Some(at) = at {
            commit.refs.remove(at);
        }
        commit.refs.insert(0, current);
    }
    commit.refs.truncate(MAX_COMMIT_REFS);
}

/// `refs/heads/main, tag: refs/tags/v1, refs/remotes/origin/main`. A reference
/// name holds no space, so `, ` separates.
fn parse_refs(text: &str) -> Vec<CommitRef> {
    let name = |text: &str| sanitize_display(text, MAX_REF_CHARS);
    text.split(", ")
        .filter_map(|part| {
            if let Some(local) = part.strip_prefix("refs/heads/") {
                Some(CommitRef::Local {
                    name: name(local),
                    current: false,
                })
            } else if let Some(remote) = part.strip_prefix("refs/remotes/") {
                // A remote's symbolic `HEAD` repeats one of its branches.
                (!remote.ends_with("/HEAD")).then(|| CommitRef::Remote { name: name(remote) })
            } else {
                part.strip_prefix("tag: refs/tags/")
                    .map(|tag| CommitRef::Tag { name: name(tag) })
            }
        })
        .take(MAX_COMMIT_REFS)
        .collect()
}

/// Parse `diff-tree -z` raw records, `:<mode> <mode> <id> <id> <status>`, the
/// path and, for a rename, the new path. Paths are relative to the top level;
/// `prefix` is the explorer root there, empty or ending in `/`.
fn parse_files(output: &[u8], prefix: &[u8]) -> CommitFiles {
    let inside = |path: &[u8]| {
        path.strip_prefix(prefix)
            .and_then(|path| GitPath::new(path).ok())
    };
    let mut parsed = CommitFiles {
        files: Vec::new(),
        outside: 0,
        truncated: false,
    };
    let mut parts = output.split(|byte| *byte == 0);
    while let Some(header) = parts.next() {
        let Ok(header) = std::str::from_utf8(header) else {
            continue;
        };
        let Some(header) = header.strip_prefix(':') else {
            continue;
        };
        let columns: Vec<&str> = header.split(' ').collect();
        let [old_mode, new_mode, _, _, status] = columns[..] else {
            continue;
        };
        let Some(first) = parts.next() else {
            break;
        };
        let (kind, original, path) = match status.as_bytes().first() {
            Some(b'A') => (ChangeKind::New, None, first),
            Some(b'D') => (ChangeKind::Deleted, None, first),
            Some(b'R' | b'C') => match parts.next() {
                Some(path) => (ChangeKind::Renamed, Some(first), path),
                None => break,
            },
            _ => (ChangeKind::Modified, None, first),
        };
        // A file moved across the edge of the explorer root is there as a new
        // file or as a deleted one.
        let original = original.map(inside);
        let (kind, original, path) = match (inside(path), original) {
            (Some(path), Some(None)) => (ChangeKind::New, None, path),
            (Some(path), original) => (kind, original.flatten(), path),
            (None, Some(Some(original))) => (ChangeKind::Deleted, None, original),
            (None, _) => {
                parsed.outside = parsed.outside.saturating_add(1);
                continue;
            }
        };
        if parsed.files.len() == MAX_COMMIT_FILES {
            parsed.truncated = true;
            continue;
        }
        parsed.files.push(CommittedFile {
            kind,
            path,
            original,
            submodule: old_mode == "160000" || new_mode == "160000",
        });
    }
    parsed
}
