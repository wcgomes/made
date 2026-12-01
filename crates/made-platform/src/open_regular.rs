//! Opening a file that must be a regular file without ever waiting on it.
//!
//! Checking a path's metadata and then opening it leaves a window in which the
//! file can be replaced by a pipe or a device, and opening a pipe blocks until
//! the other end appears (for reading until a writer, for writing until a
//! reader). A caller that must not stall opens through here instead: the open
//! itself cannot block, never makes the file the process's controlling
//! terminal, and what was opened is checked to be a regular file before the
//! caller gets it.

use std::fs::File;
use std::io;
use std::path::Path;

/// Opens `path` for reading and returns it only when it is a regular file.
///
/// # Errors
///
/// Fails when the file cannot be opened, or with `InvalidInput` when it is a
/// directory, pipe, socket or device.
pub fn open_regular_nonblocking(path: &Path) -> io::Result<File> {
    regular(backend::open(path, false)?)
}

/// Opens `path` for writing, without creating or truncating it, and returns it
/// only when it is a regular file. A pipe with no reader fails at once; one
/// with a reader is refused after the open.
///
/// # Errors
///
/// Fails when the file cannot be opened for writing, or with `InvalidInput`
/// when it is not a regular file.
pub fn open_writable_regular_nonblocking(path: &Path) -> io::Result<File> {
    regular(backend::open(path, true)?)
}

/// Whether `error` says that another program has the file open and shares it
/// with nobody (Windows only). `std` gives it no [`io::ErrorKind`] of its own.
#[must_use]
pub fn is_sharing_violation(error: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    cfg!(windows) && error.raw_os_error() == Some(ERROR_SHARING_VIOLATION)
}

fn regular(file: File) -> io::Result<File> {
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ))
    }
}

#[cfg(unix)]
mod backend {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;

    pub fn open(path: &Path, write: bool) -> io::Result<File> {
        OpenOptions::new()
            .read(!write)
            .write(write)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOCTTY)
            .open(path)
    }
}

#[cfg(not(unix))]
mod backend {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::path::Path;

    /// Opening a file on Windows does not wait for a pipe's other end.
    pub fn open(path: &Path, write: bool) -> io::Result<File> {
        OpenOptions::new().read(!write).write(write).open(path)
    }
}
