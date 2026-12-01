//! The temporary file a guarded save writes before it renames it over a file.
//!
//! A save replaces a file with a new inode, so the replacement has to be made
//! to look like the file it replaces before any content reaches it: the same
//! permission bits from the moment it exists (a private file is never briefly
//! readable by others) and, where the user is allowed to, the same owner and
//! group.

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::path::Path;

/// Creates `path`, which must not exist, as a file open for writing that stands
/// in for the file described by `original`.
///
/// With `original` the new file is created with no more permissions than
/// `original` has, then given its owner and group where the process may (a
/// refusal is expected for another user's file and is ignored) and finally its
/// permission bits, all before the caller writes anything. When the group could
/// not be kept, the group permission bits and set-group-ID are left out, so
/// what the original allowed its group is not granted to another one. Without
/// it the file is created with the platform's defaults.
///
/// Extended attributes, ACLs and other platform metadata are not carried over.
///
/// # Errors
///
/// Fails when the file cannot be created or given the original's permissions;
/// the file is removed again in the second case.
pub fn create_replacement_file(path: &Path, original: Option<&Metadata>) -> io::Result<File> {
    backend::create(path, original)
}

/// Gives `file`, a [`create_replacement_file`] result the caller has written,
/// the permissions of `original` again. Writing can clear the set-user-ID bits
/// the file was given; the same rule about a group that could not be kept
/// applies as at creation.
///
/// # Errors
///
/// Fails when the permissions cannot be set.
pub fn finish_replacement_file(file: &File, original: &Metadata) -> io::Result<()> {
    backend::set_mode(file, original)
}

#[cfg(unix)]
mod backend {
    use super::{File, Metadata, OpenOptions, Path};
    use std::fs;
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    pub(super) fn create(path: &Path, original: Option<&Metadata>) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        if let Some(original) = original {
            options.mode(original.mode() & 0o777);
        }
        let file = options.open(path)?;
        let Some(original) = original else {
            return Ok(file);
        };
        keep_owner(&file, original);
        // Last, because changing the owner clears the set-user-ID bits.
        if let Err(error) = set_mode(&file, original) {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(error);
        }
        Ok(file)
    }

    pub(super) fn set_mode(file: &File, original: &Metadata) -> io::Result<()> {
        let mut mode = original.mode() & 0o7777;
        if file.metadata().map(|made| made.gid()).ok() != Some(original.gid()) {
            // The group could not be kept: what the original allowed its group
            // must not go to whichever group the new file landed in.
            mode &= !0o2070;
        }
        file.set_permissions(fs::Permissions::from_mode(mode))
    }

    /// Gives `file` the owner and group of `original`, or at least its group.
    /// Only a privileged process may give a file to another user, and only a
    /// member may choose a group, so a refusal is the ordinary outcome.
    fn keep_owner(file: &File, original: &Metadata) {
        let descriptor = file.as_raw_fd();
        // SAFETY: `descriptor` is open for the duration of the calls; they only
        // read the plain ids passed by value.
        let kept = unsafe { libc::fchown(descriptor, original.uid(), original.gid()) } == 0;
        if !kept {
            // SAFETY: as above; `uid_t::MAX` is the "leave unchanged" id.
            let _ = unsafe { libc::fchown(descriptor, libc::uid_t::MAX, original.gid()) };
        }
    }
}

#[cfg(not(unix))]
mod backend {
    use super::{File, Metadata, OpenOptions, Path};
    use std::io;

    pub(super) fn create(path: &Path, _original: Option<&Metadata>) -> io::Result<File> {
        OpenOptions::new().write(true).create_new(true).open(path)
    }

    pub(super) fn set_mode(file: &File, original: &Metadata) -> io::Result<()> {
        file.set_permissions(original.permissions())
    }
}
