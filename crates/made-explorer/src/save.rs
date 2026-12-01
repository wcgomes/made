//! Guarded, all-or-nothing file save.
//!
//! A save writes the document's exact bytes to a temporary file in the target's
//! own folder, flushes it, gives it the target's permissions and (where the user
//! may) owner and group before any content reaches it, and renames it over the
//! target. The rename is the only step that touches the target, so
//! a failure at any earlier step (no space, no permission, a folder that does
//! not allow a sibling file) leaves the previous content intact. There is
//! deliberately no fallback that truncates the target in place: that fallback
//! would reintroduce a half-written file exactly when the disk or the
//! permissions are already unusual.
//!
//! Every save goes through the [`PathGuard`] of the root that owns the
//! document, so `..`, a separator-laden name or a symlink that resolves outside
//! the root cannot reach a file outside it. A path that is a symlink inside the
//! root is saved through to its target and the link is left alone.
//!
//! The version check guards against silently overwriting a file another
//! program changed: the caller passes the [`FileVersion`] recorded when the
//! document was read or last saved, and the save refuses with
//! [`SaveError::Conflict`] unless the caller explicitly chooses to overwrite.
//! A file that has since been deleted is recreated when its folder still
//! exists inside the root.
//!
//! # Residual risks
//!
//! The replacement creates a new inode, so hard links to the file stop sharing
//! content, and extended attributes and ACLs are not carried over; the owner
//! and group are kept only where the user may give them to a new file. A
//! same-user process can swap a path component between the guard check and the
//! rename; narrowing that window (the path is resolved through the guard again
//! and the target's metadata is re-read just before the rename) does not close
//! it, matching the documented preview residual.

use std::collections::hash_map::DefaultHasher;
use std::error::Error;
use std::fmt;
use std::fs::{self, File};
use std::hash::Hasher;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use crate::paths::{PathError, PathGuard};
use crate::preview::PREVIEW_SIZE_LIMIT;
use crate::root_switch::{RootGeneration, StaleGeneration};

/// Maximum size of a saved document, in bytes (2 MiB, the preview limit).
pub const SAVE_SIZE_LIMIT: u64 = PREVIEW_SIZE_LIMIT;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// What a file looked like when a document was read from it or saved to it.
///
/// The version records the size, the modification time and a hash of the
/// content. [`FileVersion::check`] compares a file on disk with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileVersion {
    size: u64,
    modified: Option<SystemTime>,
    hash: u64,
}

impl FileVersion {
    /// The version of a file whose content is `bytes`.
    #[must_use]
    pub fn of_contents(bytes: &[u8], modified: Option<SystemTime>) -> Self {
        Self {
            size: bytes.len() as u64,
            modified,
            hash: hash_bytes(bytes),
        }
    }

    /// A version rebuilt from its recorded parts, as a remote client hands back
    /// the version the server stamped on a document it read.
    #[must_use]
    pub const fn from_parts(size: u64, modified: Option<SystemTime>, hash: u64) -> Self {
        Self {
            size,
            modified,
            hash,
        }
    }

    /// Hash of the content, an opaque token meaningful only to the process
    /// that computed it.
    #[must_use]
    pub const fn content_hash(&self) -> u64 {
        self.hash
    }

    /// Content size in bytes.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.size
    }

    /// Modification time recorded with the content, when the filesystem has one.
    #[must_use]
    pub const fn modified(&self) -> Option<SystemTime> {
        self.modified
    }

    /// Whether `other` describes the same content (size and hash), whatever
    /// the modification times say.
    #[must_use]
    pub const fn same_content(&self, other: &Self) -> bool {
        self.size == other.size && self.hash == other.hash
    }

    /// Compares the file at `path` with this version.
    ///
    /// A different size is a change. A file of the same size is compared by a
    /// hash of its content, so an edit that keeps both the size and the
    /// modification time is still caught, and a file that was only touched is
    /// not reported as changed. `path` is not resolved or guarded; callers pass
    /// a path they already resolved through a [`PathGuard`].
    #[must_use]
    pub fn check(&self, path: &Path) -> DiskState {
        let metadata = match fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if is_missing(&error) => return DiskState::Missing,
            Err(error) => return DiskState::Unreadable(error.to_string()),
        };
        if !metadata.is_file() {
            return DiskState::Unreadable("not a regular file".to_owned());
        }
        if metadata.len() != self.size {
            return DiskState::Changed;
        }
        match read_bounded(path, self.size) {
            Ok(bytes) if bytes.len() as u64 == self.size && hash_bytes(&bytes) == self.hash => {
                DiskState::Unchanged
            }
            Ok(_) => DiskState::Changed,
            Err(error) if is_missing(&error) => DiskState::Missing,
            Err(error) => DiskState::Unreadable(error.to_string()),
        }
    }
}

/// How a file on disk compares with a recorded [`FileVersion`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskState {
    /// The content is what was recorded.
    Unchanged,
    /// The content differs from what was recorded.
    Changed,
    /// The file no longer exists.
    Missing,
    /// The file exists but could not be compared.
    Unreadable(String),
}

/// A completed save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedFile {
    /// Canonical path that was written.
    pub path: PathBuf,
    /// Version of the bytes that were written.
    pub version: FileVersion,
    /// `true` when the file had been deleted and was created again.
    pub recreated: bool,
}

/// Why a save did not happen. The file on disk is unchanged for every variant.
#[derive(Debug)]
pub enum SaveError {
    /// The document is larger than [`SAVE_SIZE_LIMIT`].
    TooLarge {
        /// Document size in bytes.
        size: u64,
        /// The limit in bytes.
        limit: u64,
    },
    /// The path guard refused the path.
    Path(PathError),
    /// The target exists and is not a regular file.
    NotRegularFile(PathBuf),
    /// The target was deleted and so was its folder.
    FolderMissing(PathBuf),
    /// The file is not writable by the user.
    ReadOnly(PathBuf),
    /// The file on disk is not the version the document was based on.
    Conflict(DiskState),
    /// A filesystem step failed.
    Io {
        /// What was being done.
        stage: &'static str,
        /// The underlying error.
        source: io::Error,
    },
    /// The save carried an older root generation.
    Stale(StaleGeneration),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { size, limit } => write!(
                f,
                "The document is {size} bytes; saving is limited to {limit} bytes (2 MiB). Nothing was written."
            ),
            Self::Path(PathError::OutsideRoot { .. }) => {
                write!(f, "The file is outside the workspace root and was not written.")
            }
            Self::Path(error) => write!(f, "The file could not be saved: {error}"),
            Self::NotRegularFile(path) => {
                write!(f, "{} is not a regular file; nothing was written.", path.display())
            }
            Self::FolderMissing(path) => write!(
                f,
                "The folder {} no longer exists; nothing was written.",
                path.display()
            ),
            Self::ReadOnly(path) => {
                write!(f, "{} is read-only; nothing was written.", path.display())
            }
            Self::Conflict(DiskState::Unreadable(reason)) => write!(
                f,
                "The file on disk could not be checked ({reason}); nothing was written."
            ),
            Self::Conflict(_) => write!(f, "The file changed on disk since it was opened."),
            Self::Io { stage, source } => write!(
                f,
                "Could not {stage}: {source}. The file on disk is unchanged."
            ),
            Self::Stale(error) => write!(f, "{error}"),
        }
    }
}

impl Error for SaveError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Path(error) => Some(error),
            Self::Io { source, .. } => Some(source),
            Self::Stale(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PathError> for SaveError {
    fn from(error: PathError) -> Self {
        Self::Path(error)
    }
}

/// Saves `contents` to `path` under `guard`.
///
/// `expected` is the version the document was based on. Unless `overwrite` is
/// set, a file on disk that no longer matches it is not written
/// ([`SaveError::Conflict`]). A file that was deleted is recreated when its
/// folder still exists inside the guard's root.
///
/// # Errors
///
/// See [`SaveError`]; the file on disk is unchanged for every error.
pub fn save_file(
    guard: &PathGuard,
    path: &Path,
    contents: &[u8],
    expected: &FileVersion,
    overwrite: bool,
) -> Result<SavedFile, SaveError> {
    if contents.len() as u64 > SAVE_SIZE_LIMIT {
        return Err(SaveError::TooLarge {
            size: contents.len() as u64,
            limit: SAVE_SIZE_LIMIT,
        });
    }
    let target = guard.resolve_for_create(path)?;

    let existing = match fs::metadata(&target) {
        Ok(metadata) if metadata.is_file() => Some(metadata),
        Ok(_) => return Err(SaveError::NotRegularFile(target)),
        Err(error) if is_missing(&error) => None,
        Err(source) => {
            return Err(SaveError::Io {
                stage: "read the file's details",
                source,
            })
        }
    };
    let parent = target
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| SaveError::NotRegularFile(target.clone()))?;

    let Some(existing) = existing else {
        return finish_missing(guard, &target, &parent, contents);
    };
    ensure_writable(&target)?;
    if !overwrite {
        match expected.check(&target) {
            DiskState::Unchanged => {}
            DiskState::Missing => return finish_missing(guard, &target, &parent, contents),
            other => return Err(SaveError::Conflict(other)),
        }
    }

    let temp = write_temp(&parent, &target, contents, Some(&existing))?;
    // The target must not have changed between the check and the rename, and
    // its path must still lead to it inside the root.
    if let Err(error) = confirm_target(guard, path, &target) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    if !overwrite && changed_since(&target, &existing) {
        let _ = fs::remove_file(&temp);
        return Err(SaveError::Conflict(DiskState::Changed));
    }
    if let Err(source) = fs::rename(&temp, &target) {
        let _ = fs::remove_file(&temp);
        return Err(SaveError::Io {
            stage: "replace the file",
            source,
        });
    }
    sync_folder(&parent);
    Ok(SavedFile {
        version: version_after_write(&target, contents),
        path: target,
        recreated: false,
    })
}

/// Creates a file that no longer exists, when its folder still does.
fn finish_missing(
    guard: &PathGuard,
    target: &Path,
    parent: &Path,
    contents: &[u8],
) -> Result<SavedFile, SaveError> {
    // Re-resolve the folder: it must still be a directory inside the root.
    let folder = match guard.resolve_existing(parent) {
        Ok(folder) if folder.is_dir() => folder,
        Ok(_) | Err(PathError::NotFound { .. }) => {
            return Err(SaveError::FolderMissing(parent.to_path_buf()))
        }
        Err(error) => return Err(SaveError::Path(error)),
    };
    let name = target
        .file_name()
        .ok_or_else(|| SaveError::NotRegularFile(target.to_path_buf()))?;
    let target = folder.join(name);
    let temp = write_temp(&folder, &target, contents, None)?;
    // Another program may have created the file in the meantime: do not
    // replace it.
    if fs::symlink_metadata(&target).is_ok() {
        let _ = fs::remove_file(&temp);
        return Err(SaveError::Conflict(DiskState::Changed));
    }
    if let Err(source) = fs::rename(&temp, &target) {
        let _ = fs::remove_file(&temp);
        return Err(SaveError::Io {
            stage: "create the file",
            source,
        });
    }
    sync_folder(&folder);
    Ok(SavedFile {
        version: version_after_write(&target, contents),
        path: target,
        recreated: true,
    })
}

/// A file the user cannot write is not replaced by renaming over it: the
/// rename needs only the folder's permission, so the file's own would be
/// bypassed.
fn ensure_writable(target: &Path) -> Result<(), SaveError> {
    match made_platform::open_writable_regular_nonblocking(target) {
        Ok(_) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            Err(SaveError::ReadOnly(target.to_path_buf()))
        }
        Err(source) => Err(SaveError::Io {
            stage: "open the file for writing",
            source,
        }),
    }
}

/// The longest temporary file name used; a longer one (a long target name
/// plus the suffix could pass the filesystem's own limit) is replaced by a name
/// that does not repeat the target's.
const TEMP_NAME_LIMIT: usize = 200;

/// Writes `contents` to a new temporary file next to `target`, flushes it and
/// gives it the permissions of the file it will replace. The file has them
/// before the first byte is written.
fn write_temp(
    folder: &Path,
    target: &Path,
    contents: &[u8],
    replacing: Option<&fs::Metadata>,
) -> Result<PathBuf, SaveError> {
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let unique = format!(
        "made-save-{}-{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let mut temp_name = format!(".{name}.{unique}");
    if temp_name.len() > TEMP_NAME_LIMIT {
        temp_name = format!(".{unique}");
    }
    let temp = folder.join(temp_name);
    let io_error = |stage: &'static str| move |source| SaveError::Io { stage, source };
    let mut file = made_platform::create_replacement_file(&temp, replacing)
        .map_err(io_error("create a temporary file next to the original"))?;
    let result = file
        .write_all(contents)
        .and_then(|()| file.flush())
        .and_then(|()| file.sync_all())
        .map_err(io_error("write the new content"))
        .and_then(|()| match replacing {
            // Writing may have cleared set-user-ID bits; and a platform whose
            // files are created with defaults needs the originals.
            Some(metadata) => made_platform::finish_replacement_file(&file, metadata)
                .map_err(io_error("keep the file's permissions")),
            None => Ok(()),
        });
    drop(file);
    match result {
        Ok(()) => Ok(temp),
        Err(error) => {
            let _ = fs::remove_file(&temp);
            Err(error)
        }
    }
}

/// Resolves `path` through the guard again, just before the rename: the file
/// must still be the one that was checked, and still inside the root.
fn confirm_target(guard: &PathGuard, path: &Path, target: &Path) -> Result<(), SaveError> {
    match guard.resolve_for_create(path) {
        Ok(now) if now == target => Ok(()),
        Ok(_) => Err(SaveError::Conflict(DiskState::Changed)),
        Err(error) => Err(SaveError::Path(error)),
    }
}

fn changed_since(target: &Path, before: &fs::Metadata) -> bool {
    match fs::metadata(target) {
        Ok(now) => now.len() != before.len() || now.modified().ok() != before.modified().ok(),
        Err(_) => true,
    }
}

fn version_after_write(target: &Path, contents: &[u8]) -> FileVersion {
    let modified = fs::metadata(target).and_then(|meta| meta.modified()).ok();
    FileVersion::of_contents(contents, modified)
}

/// Flushes the folder entry so the rename survives a crash. Best effort: not
/// every platform can open a folder this way.
fn sync_folder(folder: &Path) {
    if let Ok(handle) = File::open(folder) {
        let _ = handle.sync_all();
    }
}

fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

/// Reads at most `expected + 1` bytes, so a file that grew is noticed without
/// reading all of it.
fn read_bounded(path: &Path, expected: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(expected as usize);
    made_platform::open_regular_nonblocking(path)?
        .take(expected + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// A [`PathGuard`] and root generation that saves go through.
///
/// A document keeps the saver of the root that owned it when it was opened, so
/// a document kept open across an automatic root change still saves under the
/// guard of that root and never under the new one.
#[derive(Debug, Clone)]
pub struct FileSaver {
    guard: PathGuard,
    generation: RootGeneration,
}

impl FileSaver {
    /// Creates a saver for the root `guard` guards.
    #[must_use]
    pub fn new(guard: PathGuard, generation: RootGeneration) -> Self {
        Self { guard, generation }
    }

    /// The root generation saves are stamped with.
    #[must_use]
    pub const fn generation(&self) -> RootGeneration {
        self.generation
    }

    /// The guard saves go through.
    #[must_use]
    pub fn path_guard(&self) -> &PathGuard {
        &self.guard
    }

    /// Saves for the saver's own generation. See [`save_file`].
    pub fn save(
        &self,
        path: &Path,
        contents: &[u8],
        expected: &FileVersion,
        overwrite: bool,
    ) -> Result<SavedFile, SaveError> {
        save_file(&self.guard, path, contents, expected, overwrite)
    }

    /// Saves only when `generation` is still the saver's, so a request started
    /// for an older root is rejected before any filesystem access.
    pub fn save_for(
        &self,
        path: &Path,
        contents: &[u8],
        expected: &FileVersion,
        overwrite: bool,
        generation: RootGeneration,
    ) -> Result<SavedFile, SaveError> {
        if !generation.is_current(self.generation) {
            return Err(SaveError::Stale(StaleGeneration::new(
                self.generation,
                generation,
            )));
        }
        self.save(path, contents, expected, overwrite)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;

    /// Runs `work` on a thread and fails the test, instead of hanging it, when
    /// it blocks.
    #[cfg(unix)]
    fn finishes<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(work());
        });
        receiver
            .recv_timeout(std::time::Duration::from_secs(3))
            .expect("blocked on a pipe")
    }

    #[cfg(unix)]
    fn pipe_at(path: &Path) {
        assert!(std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .unwrap()
            .success());
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_swapped_in_for_the_target_never_blocks_the_writability_check() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("swapped.fifo");
        pipe_at(&path);
        let result = finishes(move || ensure_writable(&path));
        assert!(result.is_err(), "a pipe is not a file a save may replace");
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_swapped_in_for_the_file_never_blocks_the_bounded_read() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("swapped.fifo");
        pipe_at(&path);
        assert!(finishes(move || read_bounded(&path, 10)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_path_swapped_for_a_link_out_of_the_root_is_refused_before_the_rename() {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let root = base.join("root");
        fs::create_dir_all(root.join("dir")).unwrap();
        fs::write(root.join("dir/file.txt"), "inside\n").unwrap();
        let outside = base.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("file.txt"), "outside\n").unwrap();
        let guard = PathGuard::new(&root).unwrap();
        let path = root.join("dir/file.txt");
        let target = guard.resolve_for_create(&path).unwrap();
        assert!(confirm_target(&guard, &path, &target).is_ok());

        // The folder is replaced by a link out of the root after the check.
        fs::rename(root.join("dir"), base.join("moved")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("dir")).unwrap();

        assert!(matches!(
            confirm_target(&guard, &path, &target),
            Err(SaveError::Path(PathError::OutsideRoot { .. }))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_path_swapped_for_a_link_to_another_folder_is_a_conflict() {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let root = base.join("root");
        fs::create_dir_all(root.join("dir")).unwrap();
        fs::create_dir_all(root.join("other")).unwrap();
        fs::write(root.join("dir/file.txt"), "one\n").unwrap();
        fs::write(root.join("other/file.txt"), "two\n").unwrap();
        let guard = PathGuard::new(&root).unwrap();
        let path = root.join("dir/file.txt");
        let target = guard.resolve_for_create(&path).unwrap();

        fs::rename(root.join("dir"), base.join("moved")).unwrap();
        std::os::unix::fs::symlink(root.join("other"), root.join("dir")).unwrap();

        assert!(matches!(
            confirm_target(&guard, &path, &target),
            Err(SaveError::Conflict(DiskState::Changed))
        ));
    }
}
