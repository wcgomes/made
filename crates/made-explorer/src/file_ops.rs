//! Guarded explorer file operations (explorer-editing-and-git-actions, C1).
//!
//! Create, rename, move and delete-target resolution for the explorer tree.
//! Every operation resolves its source, its destination folder and the parent of
//! every created path through the canonical [`PathGuard`], so a symlinked
//! ancestor that resolves outside the root is refused, the root itself cannot
//! be renamed, moved or deleted, and rename, move and delete of a symlink act
//! on the link and never follow it.
//!
//! The module is portable `std` only. Nothing here spawns a process (no git),
//! copies data, or removes anything: a move that would cross filesystems is
//! refused instead of copied, and the delete operation hands the guarded path to
//! a caller-supplied trash function, so the OS trash lives in `made-platform`.
//!
//! No operation overwrites or merges. The destination name is checked against
//! the destination folder immediately before the rename, which also catches a
//! name that differs only by letter case on a case-insensitive filesystem. A
//! same-user process that creates the destination between that check and the
//! rename can still win the race on a platform whose `rename` replaces; this
//! is the documented same-user residual of `design.md`.
//!
//! Results carry the [`RootGeneration`] they were started with
//! ([`FileOpOutcome::accept`]), so a result for a previous root is never applied
//! to the current tree.

use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::paths::{PathError, PathGuard};
use crate::root_switch::{GenerationGate, RootGeneration, StaleGeneration};
use crate::tree::EntryKind;

/// Which filesystem naming rules a new name must satisfy.
///
/// The rules follow the filesystem that holds the root, not the operating
/// system running Made, so the Windows rules can be exercised on every host and
/// are never applied to another filesystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameRules {
    /// POSIX-style filesystems: only the separator `/` and NUL are special.
    Posix,
    /// Windows filesystems: reserved device names, the characters `<>:"|?*`,
    /// control characters, both separators, and trailing dots or spaces.
    Windows,
}

/// Why a new name was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameError {
    /// The name is empty.
    Empty,
    /// The name is `.` or `..`.
    DotOrDotDot,
    /// The name contains a path separator.
    Separator,
    /// The name contains a NUL character.
    Nul,
    /// Windows: the name is a reserved device name such as `CON` or `COM1`.
    ReservedDeviceName,
    /// Windows: the name contains a character the filesystem cannot hold.
    InvalidCharacter(char),
    /// Windows: the name ends with a dot or a space.
    TrailingDotOrSpace,
}

impl fmt::Display for NameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("the name is empty"),
            Self::DotOrDotDot => f.write_str("\".\" and \"..\" are not valid names"),
            Self::Separator => f.write_str("a name cannot contain a path separator"),
            Self::Nul => f.write_str("a name cannot contain a NUL character"),
            Self::ReservedDeviceName => f.write_str("the name is reserved by the filesystem"),
            Self::InvalidCharacter(character) => {
                write!(f, "a name cannot contain {character:?} on this filesystem")
            }
            Self::TrailingDotOrSpace => {
                f.write_str("a name cannot end with a dot or a space on this filesystem")
            }
        }
    }
}

impl Error for NameError {}

/// Validates one new path component for `rules`.
///
/// # Errors
///
/// Returns the first [`NameError`] the name violates.
pub fn validate_name(name: &str, rules: NameRules) -> Result<(), NameError> {
    if name.is_empty() {
        return Err(NameError::Empty);
    }
    if name == "." || name == ".." {
        return Err(NameError::DotOrDotDot);
    }
    for character in name.chars() {
        match character {
            '\0' => return Err(NameError::Nul),
            '/' => return Err(NameError::Separator),
            _ => {}
        }
        if rules == NameRules::Windows {
            if character == '\\' {
                return Err(NameError::Separator);
            }
            if u32::from(character) < 0x20 || "<>:\"|?*".contains(character) {
                return Err(NameError::InvalidCharacter(character));
            }
        }
    }
    if rules == NameRules::Windows {
        if name.ends_with('.') || name.ends_with(' ') {
            return Err(NameError::TrailingDotOrSpace);
        }
        if is_windows_device_name(name) {
            return Err(NameError::ReservedDeviceName);
        }
    }
    Ok(())
}

/// Windows reserves the device names whatever the extension, so `CON.txt` is as
/// unusable as `CON`.
fn is_windows_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let upper = stem.to_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    ["COM", "LPT"].iter().any(|prefix| {
        let mut rest = upper.strip_prefix(prefix).into_iter().flat_map(str::chars);
        matches!(
            (rest.next(), rest.next()),
            (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
        )
    })
}

/// Why a file operation was refused or failed.
#[derive(Debug)]
pub enum FileOpError {
    /// The new name is not valid.
    InvalidName(NameError),
    /// A path resolves outside the root.
    OutsideRoot {
        /// Path that was requested.
        path: PathBuf,
    },
    /// The root itself cannot be renamed, moved or deleted.
    RootNotOperable,
    /// The source (or the folder to act in) does not exist any more.
    SourceMissing {
        /// Path that was requested.
        path: PathBuf,
    },
    /// The destination is not a folder.
    NotAFolder {
        /// Path that was requested.
        path: PathBuf,
    },
    /// The destination name already exists, including by letter case.
    NameTaken {
        /// Name that is taken.
        name: String,
    },
    /// A move onto the entry itself or one of its descendants.
    MoveIntoSelf,
    /// The destination is on another filesystem; nothing was copied.
    CrossesFilesystem,
    /// The caller-supplied trash function refused the entry; nothing was removed.
    Trash {
        /// Reason reported by the trash.
        reason: String,
    },
    /// Any other filesystem failure, such as permission denied or a read-only
    /// filesystem.
    Io {
        /// Path the failing call acted on.
        path: PathBuf,
        /// Underlying error.
        source: io::Error,
    },
}

impl fmt::Display for FileOpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(error) => write!(f, "invalid name: {error}"),
            Self::OutsideRoot { path } => {
                write!(f, "{} is outside the workspace folder", path.display())
            }
            Self::RootNotOperable => {
                f.write_str("the workspace folder itself cannot be renamed, moved or deleted")
            }
            Self::SourceMissing { path } => write!(f, "{} no longer exists", path.display()),
            Self::NotAFolder { path } => write!(f, "{} is not a folder", path.display()),
            Self::NameTaken { name } => write!(f, "the name {name:?} is already taken"),
            Self::MoveIntoSelf => {
                f.write_str("a folder cannot be moved into itself or one of its subfolders")
            }
            Self::CrossesFilesystem => {
                f.write_str("the destination is on another filesystem; nothing was moved or copied")
            }
            Self::Trash { reason } => write!(f, "could not move to the trash: {reason}"),
            Self::Io { path, source } => {
                let reason = match source.kind() {
                    io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
                    io::ErrorKind::ReadOnlyFilesystem => "the filesystem is read-only".to_owned(),
                    _ => source.to_string(),
                };
                write!(f, "{reason} ({})", path.display())
            }
        }
    }
}

impl Error for FileOpError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidName(error) => Some(error),
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// What a successful operation changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOpDone {
    /// A file or folder was created.
    Created {
        /// Canonical path of the new entry.
        path: PathBuf,
        /// [`EntryKind::File`] or [`EntryKind::Directory`].
        kind: EntryKind,
    },
    /// An entry was renamed or moved.
    Moved {
        /// Path before the operation.
        from: PathBuf,
        /// Path after the operation.
        to: PathBuf,
        /// Kind of the entry itself (a symlink stays [`EntryKind::Symlink`]).
        kind: EntryKind,
    },
    /// The entry was handed to the trash.
    Trashed {
        /// Path the trash acted on (the link itself for a symlink).
        path: PathBuf,
    },
    /// Nothing changed, as for a move onto the current folder.
    NoChange,
}

/// Result of one operation, tagged with the root generation it started with.
#[derive(Debug)]
pub struct FileOpOutcome {
    /// Root generation active when the operation was started.
    pub generation: RootGeneration,
    /// What happened.
    pub result: Result<FileOpDone, FileOpError>,
}

impl FileOpOutcome {
    /// Returns the result when it belongs to the current root generation.
    ///
    /// # Errors
    ///
    /// Returns [`StaleGeneration`] when the root changed while the operation
    /// was in flight; the result must then be dropped.
    pub fn accept(
        self,
        gate: GenerationGate,
    ) -> Result<Result<FileOpDone, FileOpError>, StaleGeneration> {
        gate.accept(self.generation, self.result)
    }
}

/// Guarded file operations for one workspace root and generation.
///
/// Values own their data and can move to a background worker.
#[derive(Debug, Clone)]
pub struct FileOps {
    guard: PathGuard,
    generation: RootGeneration,
    rules: NameRules,
}

impl FileOps {
    /// Creates the operations for `guard`'s root.
    #[must_use]
    pub fn new(guard: PathGuard, generation: RootGeneration, rules: NameRules) -> Self {
        Self {
            guard,
            generation,
            rules,
        }
    }

    /// Returns the generation results are tagged with.
    #[must_use]
    pub const fn generation(&self) -> RootGeneration {
        self.generation
    }

    /// Creates an empty file named `name` in `folder`.
    pub fn create_file(&self, folder: &Path, name: &str) -> FileOpOutcome {
        self.tagged(self.create(folder, name, EntryKind::File))
    }

    /// Creates a folder named `name` in `folder`.
    pub fn create_folder(&self, folder: &Path, name: &str) -> FileOpOutcome {
        self.tagged(self.create(folder, name, EntryKind::Directory))
    }

    /// Renames `entry` to `new_name` inside its folder.
    pub fn rename(&self, entry: &Path, new_name: &str) -> FileOpOutcome {
        self.tagged(self.rename_entry(entry, new_name))
    }

    /// Moves `entry` into `destination`, keeping its name.
    pub fn move_entry(&self, entry: &Path, destination: &Path) -> FileOpOutcome {
        self.tagged(self.move_into(entry, destination))
    }

    /// Resolves `entry` under the guard and hands it to `trash`.
    ///
    /// A symlink is passed as the link itself, never as its target. When
    /// `trash` fails, nothing has been removed by this module.
    pub fn delete_with<E: fmt::Display>(
        &self,
        entry: &Path,
        trash: impl FnOnce(&Path) -> Result<(), E>,
    ) -> FileOpOutcome {
        let result = self.resolve_entry(entry).and_then(|source| {
            trash(&source.path).map_err(|error| FileOpError::Trash {
                reason: error.to_string(),
            })?;
            Ok(FileOpDone::Trashed { path: source.path })
        });
        self.tagged(result)
    }

    /// Resolves `entry` under the guard for a removal done elsewhere (the
    /// permanent delete): the path to remove, the link itself for a symlink.
    /// The root, a path outside it and a vanished entry are refused.
    pub(crate) fn resolve_for_removal(&self, entry: &Path) -> Result<PathBuf, FileOpError> {
        self.resolve_entry(entry).map(|source| source.path)
    }

    fn tagged(&self, result: Result<FileOpDone, FileOpError>) -> FileOpOutcome {
        FileOpOutcome {
            generation: self.generation,
            result,
        }
    }

    fn create(
        &self,
        folder: &Path,
        name: &str,
        kind: EntryKind,
    ) -> Result<FileOpDone, FileOpError> {
        validate_name(name, self.rules).map_err(FileOpError::InvalidName)?;
        let parent = self.resolve_folder(folder)?;
        let path = parent.join(name);
        let created = match kind {
            // `create_new` fails instead of following or replacing anything
            // that already has the name, including a dangling symlink and, on a
            // case-insensitive filesystem, a name that differs only by case.
            EntryKind::File => OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map(drop),
            _ => fs::create_dir(&path),
        };
        match created {
            Ok(()) => Ok(FileOpDone::Created { path, kind }),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                Err(FileOpError::NameTaken {
                    name: name.to_owned(),
                })
            }
            Err(error) => Err(io_error(path, error)),
        }
    }

    fn rename_entry(&self, entry: &Path, new_name: &str) -> Result<FileOpDone, FileOpError> {
        validate_name(new_name, self.rules).map_err(FileOpError::InvalidName)?;
        let source = self.resolve_entry(entry)?;
        if source.name == OsStr::new(new_name) {
            return Ok(FileOpDone::NoChange);
        }
        ensure_free(&source.parent, OsStr::new(new_name), Some(&source.name))?;
        let to = source.parent.join(new_name);
        fs::rename(&source.path, &to).map_err(|error| io_error(source.path.clone(), error))?;
        Ok(FileOpDone::Moved {
            from: source.path,
            to,
            kind: source.kind,
        })
    }

    fn move_into(&self, entry: &Path, destination: &Path) -> Result<FileOpDone, FileOpError> {
        let source = self.resolve_entry(entry)?;
        let folder = self.resolve_folder(destination)?;

        // The destination as the user named it (its own final component kept
        // unresolved) and as it resolves: a folder dropped onto itself or into
        // its own subtree is refused, and so is a symlink dropped onto itself.
        let named = self.lexical_absolute(destination)?;
        let named = match (named.parent().map(fs::canonicalize), named.file_name()) {
            (Some(Ok(parent)), Some(name)) => parent.join(name),
            _ => named,
        };
        if [&folder, &named]
            .iter()
            .any(|candidate| candidate.starts_with(&source.path))
        {
            return Err(FileOpError::MoveIntoSelf);
        }
        if folder == source.parent {
            return Ok(FileOpDone::NoChange);
        }

        ensure_free(&folder, &source.name, None)?;
        let to = folder.join(&source.name);
        fs::rename(&source.path, &to).map_err(|error| io_error(source.path.clone(), error))?;
        Ok(FileOpDone::Moved {
            from: source.path,
            to,
            kind: source.kind,
        })
    }

    /// Makes `path` absolute under the root and removes `.` components.
    /// A `..` component is refused outright, even when it would stay inside.
    fn lexical_absolute(&self, path: &Path) -> Result<PathBuf, FileOpError> {
        let mut resolved = if path.is_absolute() {
            PathBuf::new()
        } else {
            self.guard.root().to_path_buf()
        };
        for component in path.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    return Err(FileOpError::OutsideRoot {
                        path: path.to_path_buf(),
                    })
                }
                other => resolved.push(other.as_os_str()),
            }
        }
        Ok(resolved)
    }

    /// Resolves an existing folder through the guard (symlinks followed, the
    /// canonical result must be inside the root).
    fn resolve_folder(&self, folder: &Path) -> Result<PathBuf, FileOpError> {
        let requested = self.lexical_absolute(folder)?;
        let canonical = self
            .guard
            .resolve_existing(&requested)
            .map_err(path_error)?;
        match fs::metadata(&canonical) {
            Ok(metadata) if metadata.is_dir() => Ok(canonical),
            Ok(_) => Err(FileOpError::NotAFolder { path: requested }),
            Err(error) => Err(io_error(canonical, error)),
        }
    }

    /// Resolves an existing entry to act on: the folder that holds it is
    /// resolved through the guard, the entry itself is not, so a symlink is the
    /// link and never its target. The root is refused.
    fn resolve_entry(&self, entry: &Path) -> Result<Entry, FileOpError> {
        let requested = self.lexical_absolute(entry)?;
        let (Some(parent), Some(name)) = (requested.parent(), requested.file_name()) else {
            return Err(FileOpError::OutsideRoot { path: requested });
        };
        if requested == self.guard.root()
            || fs::canonicalize(parent).is_ok_and(|real| real.join(name) == self.guard.root())
        {
            return Err(FileOpError::RootNotOperable);
        }
        let parent = self.resolve_folder(parent)?;
        let path = parent.join(name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(FileOpError::SourceMissing { path: requested })
            }
            Err(error) => return Err(io_error(path, error)),
        };
        let file_type = metadata.file_type();
        let kind = if file_type.is_symlink() {
            EntryKind::Symlink
        } else if file_type.is_dir() {
            EntryKind::Directory
        } else if file_type.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        };
        Ok(Entry {
            name: name.to_os_string(),
            parent,
            path,
            kind,
        })
    }
}

/// An existing entry resolved for an operation.
struct Entry {
    name: OsString,
    parent: PathBuf,
    path: PathBuf,
    kind: EntryKind,
}

/// Refuses a destination name that is already used in `folder`.
///
/// The check stats the destination, so a name that differs only by case from
/// an existing entry is taken on a case-insensitive filesystem. The one
/// exception is `source`, the entry being renamed inside this folder: when the
/// destination is only that entry under another case, the rename is a
/// case-only rename and is allowed.
fn ensure_free(folder: &Path, name: &OsStr, source: Option<&OsStr>) -> Result<(), FileOpError> {
    let destination = folder.join(name);
    match fs::symlink_metadata(&destination) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(destination, error)),
        Ok(_) => match source {
            Some(source) if is_case_alias(folder, name, source) => Ok(()),
            _ => Err(FileOpError::NameTaken {
                name: name.to_string_lossy().into_owned(),
            }),
        },
    }
}

/// Whether `name` exists in `folder` only because the filesystem folds its case
/// onto `source`: no entry has exactly that name, and `source` is the only one
/// that matches it ignoring case.
fn is_case_alias(folder: &Path, name: &OsStr, source: &OsStr) -> bool {
    let folded = |value: &OsStr| value.to_string_lossy().to_lowercase();
    if folded(name) != folded(source) {
        return false;
    }
    let Ok(entries) = fs::read_dir(folder) else {
        return false;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let existing = entry.file_name();
        if existing == source {
            continue;
        }
        if existing == name || folded(&existing) == folded(name) {
            return false;
        }
    }
    true
}

fn path_error(error: PathError) -> FileOpError {
    match error {
        PathError::OutsideRoot { path } => FileOpError::OutsideRoot { path },
        PathError::NotFound { path } => FileOpError::SourceMissing { path },
        PathError::Unreadable { path, source } | PathError::InvalidRoot { path, source } => {
            FileOpError::Io { path, source }
        }
    }
}

fn io_error(path: PathBuf, source: io::Error) -> FileOpError {
    match source.kind() {
        io::ErrorKind::CrossesDevices => FileOpError::CrossesFilesystem,
        io::ErrorKind::NotFound => FileOpError::SourceMissing { path },
        _ => FileOpError::Io { path, source },
    }
}
