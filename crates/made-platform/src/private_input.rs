//! A complete, private, nameless file to hand to a program as its standard
//! input.
//!
//! A pipe is fed while the program runs, so a crash of the writer ends the
//! input early and the program acts on what it got. A file is finished before
//! the program starts. It lives in an app-owned private directory, only its
//! owner may open it, and its name is gone before its first byte is written,
//! so nothing else can change what the program reads and a crash leaves at most
//! an empty file, which [`remove_leftover_private_inputs`] deletes at the next
//! start.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

/// Name prefix of every file this module creates.
const PREFIX: &str = "made-input-";

/// Creates a file in `directory` (made private when it does not exist yet)
/// that holds exactly `content`, has no name any more, and is open for reading
/// at its start.
///
/// # Errors
///
/// Fails when the directory or the file cannot be created privately, or the
/// content cannot be written whole. Nothing is left behind by name.
pub fn private_input_file(directory: &Path, content: &[u8]) -> io::Result<File> {
    backend::ensure_directory(directory)?;
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
    let mut name = String::from(PREFIX);
    for byte in random {
        name.push_str(&format!("{byte:02x}"));
    }
    let path = directory.join(name);
    let (mut writer, reader) = backend::create_nameless(&path)?;
    writer.write_all(content)?;
    writer.flush()?;
    drop(writer);
    if reader.metadata()?.len() == content.len() as u64 {
        Ok(reader)
    } else {
        Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "the private input is incomplete",
        ))
    }
}

/// Removes what an earlier process left in `directory` when it ended between
/// creating a [`private_input_file`] and removing its name. Only files with
/// this module's own names are touched, and a link is removed as the link.
pub fn remove_leftover_private_inputs(directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let own = entry.file_name().to_str().is_some_and(|name| {
            name.strip_prefix(PREFIX)
                .is_some_and(|rest| rest.len() == 32 && rest.bytes().all(|b| b.is_ascii_hexdigit()))
        });
        let file = entry.file_type().is_ok_and(|kind| !kind.is_dir());
        if own && file {
            // A name that is already gone, or cannot be removed, holds nothing.
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(unix)]
mod backend {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::path::Path;

    pub(super) fn ensure_directory(directory: &Path) -> io::Result<()> {
        crate::ensure_private_directory(directory)
            .map_err(|error| io::Error::other(error.to_string()))
    }

    /// A writer and a reader of one file whose name was removed again.
    pub(super) fn create_nameless(path: &Path) -> io::Result<(File, File)> {
        let writer = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        let opened = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path);
        let removed = std::fs::remove_file(path);
        let reader = opened?;
        removed?;
        let (written, read) = (writer.metadata()?, reader.metadata()?);
        if (written.dev(), written.ino()) != (read.dev(), read.ino()) || read.nlink() != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the private input was replaced",
            ));
        }
        Ok((writer, reader))
    }
}

#[cfg(windows)]
mod backend {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Path;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    };

    pub(super) fn ensure_directory(directory: &Path) -> io::Result<()> {
        crate::create_private_dir_all(directory)
            .map_err(|error| io::Error::other(error.to_string()))
    }

    /// A writer and a reader of one file that the system deletes when its last
    /// handle closes, however this process ends.
    pub(super) fn create_nameless(path: &Path) -> io::Result<(File, File)> {
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let writer = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(share)
            .attributes(FILE_ATTRIBUTE_TEMPORARY)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(path)?;
        let reader = OpenOptions::new().read(true).share_mode(share).open(path)?;
        Ok((writer, reader))
    }
}

#[cfg(not(any(unix, windows)))]
mod backend {
    use std::fs::File;
    use std::io;
    use std::path::Path;

    pub(super) fn ensure_directory(directory: &Path) -> io::Result<()> {
        std::fs::create_dir_all(directory)
    }

    pub(super) fn create_nameless(_path: &Path) -> io::Result<(File, File)> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Read;

    #[test]
    fn the_input_is_complete_nameless_and_at_its_start() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("private");
        let content = vec![b'x'; 300_000];
        let mut file = private_input_file(&directory, &content).unwrap();
        let mut read = Vec::new();
        file.read_to_end(&mut read).unwrap();
        assert!(read == content);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = file.metadata().unwrap();
            assert_eq!((metadata.mode() & 0o777, metadata.nlink()), (0o600, 0));
            assert_eq!(fs::metadata(&directory).unwrap().mode() & 0o777, 0o700);
            assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
        }
    }

    #[test]
    fn a_directory_that_cannot_be_used_is_an_error() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file");
        fs::write(&file, "").unwrap();
        assert!(private_input_file(&file, b"a").is_err());
        assert!(private_input_file(&file.join("below"), b"a").is_err());
    }

    #[test]
    fn leftovers_are_removed_and_nothing_else_is() {
        let temp = tempfile::tempdir().unwrap();
        let left = temp.path().join(format!("{PREFIX}{}", "0f".repeat(16)));
        let kept = [
            temp.path().join("notes.txt"),
            temp.path().join(format!("{PREFIX}short")),
            temp.path().join(format!("{PREFIX}{}", "zz".repeat(16))),
        ];
        fs::write(&left, "ab").unwrap();
        for path in &kept {
            fs::write(path, "keep").unwrap();
        }
        remove_leftover_private_inputs(temp.path());
        assert!(!left.exists());
        for path in &kept {
            assert_eq!(fs::read(path).unwrap(), b"keep");
        }
        remove_leftover_private_inputs(&temp.path().join("absent"));
    }
}
