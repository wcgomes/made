//! What a path names right now, without following a link at its end: the kind,
//! the identity and the parts of its metadata that change when it is written.
//!
//! The identity (device and inode on POSIX, volume serial number and file
//! index on Windows) tells whether two names are one file whatever rules the
//! filesystem applies to names, and whether a file was replaced by another one
//! with the same content.

use std::io;
use std::path::Path;

/// What kind of thing a name is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// A regular file.
    File,
    /// A symbolic link, whatever it points to.
    Symlink,
    /// A real directory.
    Directory,
    /// A pipe, socket, device, junction or any other reparse point.
    Other,
}

/// One entry of a directory, read without following it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryState {
    /// What the entry is.
    pub kind: EntryKind,
    /// Device, or volume serial number.
    pub device: u64,
    /// Inode, or file index.
    pub file: u64,
    /// Number of names the file has.
    pub links: u64,
    /// Size in bytes.
    pub size: u64,
    /// Modification time: seconds and nanoseconds, or the platform's ticks.
    pub modified: (i64, i64),
    /// When content or metadata last changed, seconds and nanoseconds: a
    /// program cannot set it back. Zero where the platform has none.
    pub changed: (i64, i64),
    /// Permission bits, or the file attributes.
    pub mode: u32,
}

impl EntryState {
    /// Whether both are the same file, under whatever names.
    pub const fn same_file(&self, other: &Self) -> bool {
        self.device == other.device && self.file == other.file
    }
}

/// Reads what `path` names. A link at the end of `path` is not followed.
///
/// # Errors
///
/// Fails with `NotFound` when the filesystem finds no entry for `path`, and
/// with another error when it cannot tell.
pub fn entry_state(path: &Path) -> io::Result<EntryState> {
    backend::read(path)
}

#[cfg(unix)]
mod backend {
    use super::{EntryKind, EntryState};
    use std::io;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    pub(super) fn read(path: &Path) -> io::Result<EntryState> {
        let metadata = std::fs::symlink_metadata(path)?;
        let kind = metadata.file_type();
        Ok(EntryState {
            kind: if kind.is_file() {
                EntryKind::File
            } else if kind.is_symlink() {
                EntryKind::Symlink
            } else if kind.is_dir() {
                EntryKind::Directory
            } else {
                EntryKind::Other
            },
            device: metadata.dev(),
            file: metadata.ino(),
            links: metadata.nlink(),
            size: metadata.size(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            mode: metadata.mode() & 0o7777,
        })
    }
}

#[cfg(windows)]
mod backend {
    use super::{EntryKind, EntryState};
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::mem::{size_of, zeroed};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use windows_sys::Win32::Storage::FileSystem::{
        FileAttributeTagInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    /// `IO_REPARSE_TAG_SYMLINK`: the only reparse point that is a link git made.
    const SYMLINK_TAG: u32 = 0xA000_000C;

    pub(super) fn read(path: &Path) -> io::Result<EntryState> {
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let handle = file.as_raw_handle();
        // SAFETY: an all-zero BY_HANDLE_FILE_INFORMATION is a valid value.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
        // SAFETY: `handle` is open for the call and `info` is writable.
        if unsafe { GetFileInformationByHandle(handle.cast(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let attributes = info.dwFileAttributes;
        let kind = if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            if reparse_tag(&file)? == SYMLINK_TAG {
                EntryKind::Symlink
            } else {
                EntryKind::Other
            }
        } else if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            EntryKind::Directory
        } else if file.metadata()?.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        };
        let wide = |high: u32, low: u32| (u64::from(high) << 32) | u64::from(low);
        let written = wide(
            info.ftLastWriteTime.dwHighDateTime,
            info.ftLastWriteTime.dwLowDateTime,
        );
        Ok(EntryState {
            kind,
            device: u64::from(info.dwVolumeSerialNumber),
            file: wide(info.nFileIndexHigh, info.nFileIndexLow),
            links: u64::from(info.nNumberOfLinks),
            size: wide(info.nFileSizeHigh, info.nFileSizeLow),
            modified: (i64::try_from(written).unwrap_or(i64::MAX), 0),
            changed: (0, 0),
            mode: attributes,
        })
    }

    fn reparse_tag(file: &File) -> io::Result<u32> {
        // SAFETY: an all-zero FILE_ATTRIBUTE_TAG_INFO is a valid value.
        let mut info: FILE_ATTRIBUTE_TAG_INFO = unsafe { zeroed() };
        let size = u32::try_from(size_of::<FILE_ATTRIBUTE_TAG_INFO>()).unwrap_or(0);
        // SAFETY: the handle is open for the call and `info` is writable for
        // `size` bytes.
        let read = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle().cast(),
                FileAttributeTagInfo,
                std::ptr::from_mut(&mut info).cast(),
                size,
            )
        };
        if read == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.ReparseTag)
    }
}

#[cfg(not(any(unix, windows)))]
mod backend {
    use super::EntryState;
    use std::io;
    use std::path::Path;

    /// No identity is known here, so nothing is ever established.
    pub(super) fn read(_path: &Path) -> io::Result<EntryState> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn kinds_identity_and_absence_are_told_apart() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("f");
        let other = temp.path().join("g");
        fs::write(&file, "one").unwrap();
        fs::write(&other, "one").unwrap();
        let first = entry_state(&file).unwrap();
        assert_eq!(first.kind, EntryKind::File);
        assert_eq!((first.size, first.links), (3, 1));
        assert_eq!(entry_state(&file).unwrap(), first);
        assert!(!first.same_file(&entry_state(&other).unwrap()));
        assert_eq!(entry_state(temp.path()).unwrap().kind, EntryKind::Directory);
        assert_eq!(
            entry_state(&temp.path().join("absent")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        fs::hard_link(&file, temp.path().join("h")).unwrap();
        let linked = entry_state(&temp.path().join("h")).unwrap();
        assert!(linked.same_file(&first));
        assert_eq!(linked.links, 2);
    }

    #[cfg(unix)]
    #[test]
    fn links_pipes_and_sockets_are_never_followed_or_opened() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let temp = tempfile::tempdir().unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(temp.path(), &link).unwrap();
        assert_eq!(entry_state(&link).unwrap().kind, EntryKind::Symlink);
        let pipe = temp.path().join("pipe");
        let name = CString::new(pipe.as_os_str().as_bytes()).unwrap();
        // SAFETY: `name` is a valid path string for the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert_eq!(entry_state(&pipe).unwrap().kind, EntryKind::Other);
        let socket = temp.path().join("s");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert_eq!(entry_state(&socket).unwrap().kind, EntryKind::Other);
    }
}
