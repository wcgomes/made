//! Guarded permanent delete (explorer-editing-and-git-actions, C4).
//!
//! [`PermanentDelete::delete`] removes one file, folder (with everything in it)
//! or symlink for good. It is the path of a delete when the operating-system
//! trash cannot be used, and it never touches anything outside the root:
//!
//! * The entry is resolved by the guarded resolver of [`FileOps`], so the source and every
//!   ancestor are checked under the canonical [`PathGuard`], a symlinked
//!   ancestor that resolves outside the root is refused, the root itself is not
//!   operable, and a symlink is the link and not its target.
//! * Inside a deleted folder every entry is judged with `symlink_metadata`. A
//!   symlink, to a file, to a folder or dangling, is removed as a link and
//!   never followed, so a link to a folder outside the root cannot widen the
//!   deletion. Only real folders are descended into.
//! * A deletion cannot be rolled back. When it fails partway, what could be
//!   removed is gone, the rest stays, and the error says that part of the entry
//!   remains and which children could not be removed.
//!
//! The module is portable `std` only and spawns nothing (no git). Whether a
//! deletion is recoverable from git is a separate read-only determination that
//! lives outside this crate. As with every path operation here, a same-user
//! process that swaps a folder for a symlink between the check and the removal
//! is the documented residual of `design.md`.
//!
//! Results carry the [`RootGeneration`] they were started with
//! ([`PermanentDeleteOutcome::accept`]), so a result for a previous root is
//! never applied to the current tree.

use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::file_ops::{FileOpError, FileOps, NameRules};
use crate::paths::PathGuard;
use crate::root_switch::{GenerationGate, RootGeneration, StaleGeneration};

/// How many failed children a [`PartialDelete`] lists; the rest are counted.
pub const MAX_LISTED_FAILURES: usize = 16;

/// One child that could not be removed.
#[derive(Debug)]
pub struct DeleteFailure {
    /// The child that stays.
    pub path: PathBuf,
    /// Why it could not be removed.
    pub source: io::Error,
}

/// A deletion that failed after removing part of the entry.
#[derive(Debug)]
pub struct PartialDelete {
    /// The entry that was being deleted; part of it remains.
    pub path: PathBuf,
    /// How many files, folders and links were removed.
    pub removed: usize,
    /// The first children that could not be removed, at most
    /// [`MAX_LISTED_FAILURES`].
    pub failures: Vec<DeleteFailure>,
    /// How many further failures are not listed.
    pub more_failures: usize,
}

impl fmt::Display for PartialDelete {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "part of {} remains", self.path.display())?;
        if let Some(first) = self.failures.first() {
            write!(f, ": {}", describe(&first.source, &first.path))?;
        }
        Ok(())
    }
}

impl Error for PartialDelete {}

/// Why an entry was not (fully) deleted.
#[derive(Debug)]
pub enum PermanentDeleteError {
    /// Refused or failed before anything was removed: outside the root, the
    /// root itself, a source that is gone, or a failure on the entry with
    /// nothing removed.
    Refused(FileOpError),
    /// The deletion failed partway: some of the entry was removed and the rest
    /// remains.
    Partial(PartialDelete),
}

impl fmt::Display for PermanentDeleteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(error) => error.fmt(f),
            Self::Partial(partial) => partial.fmt(f),
        }
    }
}

impl Error for PermanentDeleteError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Refused(error) => Some(error),
            Self::Partial(partial) => Some(partial),
        }
    }
}

/// What a successful deletion removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    /// The entry that was deleted (the link itself for a symlink).
    pub path: PathBuf,
    /// How many files, folders and links were removed, the entry included.
    pub removed: usize,
}

/// Result of one deletion, tagged with the root generation it started with.
#[derive(Debug)]
pub struct PermanentDeleteOutcome {
    /// Root generation active when the deletion was started.
    pub generation: RootGeneration,
    /// What happened.
    pub result: Result<Removed, PermanentDeleteError>,
}

impl PermanentDeleteOutcome {
    /// Returns the result when it belongs to the current root generation.
    ///
    /// # Errors
    ///
    /// Returns [`StaleGeneration`] when the root changed while the deletion was
    /// in flight; the result must then be dropped.
    pub fn accept(
        self,
        gate: GenerationGate,
    ) -> Result<Result<Removed, PermanentDeleteError>, StaleGeneration> {
        gate.accept(self.generation, self.result)
    }
}

/// Guarded permanent deletion for one workspace root and generation.
///
/// Values own their data and can move to a background worker.
#[derive(Debug, Clone)]
pub struct PermanentDelete {
    ops: FileOps,
}

impl PermanentDelete {
    /// Creates the deletion for `guard`'s root.
    #[must_use]
    pub fn new(guard: PathGuard, generation: RootGeneration) -> Self {
        // The name rules are never used: a delete creates no name.
        Self {
            ops: FileOps::new(guard, generation, NameRules::Posix),
        }
    }

    /// Returns the generation results are tagged with.
    #[must_use]
    pub const fn generation(&self) -> RootGeneration {
        self.ops.generation()
    }

    /// Permanently deletes `entry` and everything in it.
    pub fn delete(&self, entry: &Path) -> PermanentDeleteOutcome {
        let result = self
            .ops
            .resolve_for_removal(entry)
            .map_err(PermanentDeleteError::Refused)
            .and_then(|path| match remove_tree(&path) {
                Ok(removed) => Ok(Removed { path, removed }),
                Err(incomplete) => Err(incomplete.into_error(path)),
            });
        PermanentDeleteOutcome {
            generation: self.ops.generation(),
            result,
        }
    }
}

/// A removal that left something behind.
struct Incomplete {
    removed: usize,
    failures: Vec<DeleteFailure>,
    more_failures: usize,
}

impl Incomplete {
    /// Nothing removed is a plain failure with its reason; anything removed
    /// is a partial deletion, because it cannot be rolled back.
    fn into_error(mut self, path: PathBuf) -> PermanentDeleteError {
        if self.removed == 0 && !self.failures.is_empty() {
            let first = self.failures.swap_remove(0);
            return PermanentDeleteError::Refused(FileOpError::Io {
                path: first.path,
                source: first.source,
            });
        }
        PermanentDeleteError::Partial(PartialDelete {
            path,
            removed: self.removed,
            failures: self.failures,
            more_failures: self.more_failures,
        })
    }
}

/// Deepest folder nesting that is descended into; deeper content is left in
/// place and reported, so a hostile tree cannot exhaust the stack.
const MAX_DEPTH: usize = 1024;

/// Removes `entry` and, for a folder, everything below it. Returns how many
/// files, folders and links were removed.
fn remove_tree(entry: &Path) -> Result<usize, Incomplete> {
    let mut run = Run::default();
    run.remove(entry, 0);
    if run.failures.is_empty() && run.more_failures == 0 {
        Ok(run.removed)
    } else {
        Err(Incomplete {
            removed: run.removed,
            failures: run.failures,
            more_failures: run.more_failures,
        })
    }
}

#[derive(Default)]
struct Run {
    removed: usize,
    failures: Vec<DeleteFailure>,
    more_failures: usize,
}

impl Run {
    fn fail(&mut self, path: &Path, source: io::Error) {
        if self.failures.len() < MAX_LISTED_FAILURES {
            self.failures.push(DeleteFailure {
                path: path.to_path_buf(),
                source,
            });
        } else {
            self.more_failures += 1;
        }
    }

    /// Removes `path`; returns `true` when it is gone.
    fn remove(&mut self, path: &Path, depth: usize) -> bool {
        // `symlink_metadata`: a link is judged as the link, never by its
        // target, so a link to a folder is not a folder here.
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return true,
            Err(error) => {
                self.fail(path, error);
                return false;
            }
        };
        if !metadata.file_type().is_dir() {
            return match remove_file_or_link(path, &metadata) {
                Ok(()) => {
                    self.removed += 1;
                    true
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => true,
                Err(error) => {
                    self.fail(path, error);
                    false
                }
            };
        }
        if depth >= MAX_DEPTH {
            self.fail(path, io::Error::other("the folder is nested too deeply"));
            return false;
        }
        let children = match children(path) {
            Ok(children) => children,
            Err(error) => {
                self.fail(path, error);
                return false;
            }
        };
        let mut all_gone = true;
        for child in children {
            all_gone &= self.remove(&child, depth + 1);
        }
        if !all_gone {
            // The folder still holds what could not be removed; its own
            // removal would only repeat that failure.
            return false;
        }
        match fs::remove_dir(path) {
            Ok(()) => {
                self.removed += 1;
                true
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => true,
            Err(error) => {
                self.fail(path, error);
                false
            }
        }
    }
}

/// The children of `dir`, read completely so no directory handle stays open
/// while the tree below is removed.
fn children(dir: &Path) -> io::Result<Vec<PathBuf>> {
    fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect()
}

/// Removes a file or a symlink. A symlink to a folder is a folder entry on some
/// filesystems and is removed with the folder call there; it is still only the
/// link. When both calls fail, the first error is the one reported.
fn remove_file_or_link(path: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(first) if metadata.file_type().is_symlink() => fs::remove_dir(path).map_err(|_| first),
        other => other,
    }
}

fn describe(source: &io::Error, path: &Path) -> String {
    let reason = match source.kind() {
        io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
        io::ErrorKind::ReadOnlyFilesystem => "the filesystem is read-only".to_owned(),
        _ => source.to_string(),
    };
    format!("{reason} ({})", path.display())
}
