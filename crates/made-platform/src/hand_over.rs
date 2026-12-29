//! Words for a program that this one starts, apart from its arguments, which
//! every user of the computer can read, and never in a file: a pipe with a name
//! in a private folder carries them.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long each side waits for the other one.
const LIMIT: Duration = Duration::from_secs(30);

/// Give `words` to whoever calls [`take_over`] with the path that this returns.
/// `directory` belongs to this user alone.
///
/// # Errors
///
/// Fails when the pipe cannot be made, and on a system without such pipes.
pub fn hand_over(directory: &Path, words: &[OsString]) -> io::Result<PathBuf> {
    backend::hand_over(directory, words)
}

/// The words that [`hand_over`] left at `path`.
///
/// # Errors
///
/// Fails when they do not come whole within half a minute.
pub fn take_over(path: &Path) -> io::Result<Vec<OsString>> {
    backend::take_over(path)
}

#[cfg(unix)]
mod backend {
    use super::*;
    use std::ffi::CString;
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Write};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::Instant;

    const LOOK_AGAIN: Duration = Duration::from_millis(5);

    pub(super) fn hand_over(directory: &Path, words: &[OsString]) -> io::Result<PathBuf> {
        let mut content = words.len().to_string().into_bytes();
        for word in words {
            if word.as_bytes().contains(&0) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            content.push(0);
            content.extend(word.as_bytes());
        }
        content.push(0);
        let mut random = [0_u8; 8];
        getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
        let name = format!("told-{:016x}", u64::from_ne_bytes(random));
        let path = directory.join(name);
        let name = CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: `name` is a string that ends with a zero and outlives the call.
        if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let pipe = path.clone();
        let started = std::thread::Builder::new()
            .name("made-hand-over".to_owned())
            .spawn(move || {
                // Whoever waits for the rest learns that it does not come.
                let _ = give(&pipe, &content);
                let _ = std::fs::remove_file(&pipe);
            });
        if let Err(error) = started {
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        Ok(path)
    }

    fn open(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
        options
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
    }

    fn give(path: &Path, content: &[u8]) -> io::Result<()> {
        let end = Instant::now() + LIMIT;
        let mut pipe = loop {
            match open(path, OpenOptions::new().write(true)) {
                Ok(pipe) => break pipe,
                // Nobody reads yet.
                Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {
                    if Instant::now() >= end {
                        return Err(error);
                    }
                    std::thread::sleep(LOOK_AGAIN);
                }
                Err(error) => return Err(error),
            }
        };
        let mut rest = content;
        while !rest.is_empty() {
            match pipe.write(rest) {
                Ok(written) => rest = &rest[written..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < end => {
                    std::thread::sleep(LOOK_AGAIN);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub(super) fn take_over(path: &Path) -> io::Result<Vec<OsString>> {
        let end = Instant::now() + LIMIT;
        let mut pipe = open(path, OpenOptions::new().read(true))?;
        let mut content = Vec::new();
        loop {
            match pipe.read_to_end(&mut content) {
                // Without a writer it is as if the pipe had ended.
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
            if let Some(words) = whole(&content) {
                return Ok(words);
            }
            if Instant::now() >= end {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(LOOK_AGAIN);
        }
    }

    fn whole(content: &[u8]) -> Option<Vec<OsString>> {
        let mut parts = content.strip_suffix(&[0])?.split(|byte| *byte == 0);
        let count: usize = std::str::from_utf8(parts.next()?).ok()?.parse().ok()?;
        let words: Vec<_> = parts.map(|it| OsString::from_vec(it.to_vec())).collect();
        (words.len() == count).then_some(words)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};

        #[test]
        fn words_arrive_whole_and_leave_nothing() {
            let folder = tempfile::tempdir().unwrap();
            // More than a pipe holds, and words that are empty.
            let long = "\u{201c}go on\u{201d}\n".repeat(40_000);
            let words = ["--prompt".into(), OsString::from(long), "".into()];
            let path = hand_over(folder.path(), &words).unwrap();
            let kind = std::fs::symlink_metadata(&path).unwrap();
            assert!(kind.file_type().is_fifo());
            assert_eq!(kind.permissions().mode() & 0o777, 0o600);
            assert_eq!(take_over(&path).unwrap(), words);
            let end = Instant::now() + LIMIT;
            while path.exists() {
                assert!(Instant::now() < end, "the pipe stays");
                std::thread::sleep(LOOK_AGAIN);
            }
            assert!(take_over(&path).is_err());
        }

        #[test]
        fn a_word_that_no_program_can_get_is_refused() {
            let folder = tempfile::tempdir().unwrap();
            let words = [OsString::from("a\0b")];
            assert!(hand_over(folder.path(), &words).is_err());
            assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
        }
    }
}

#[cfg(not(unix))]
mod backend {
    use super::*;

    pub(super) fn hand_over(_: &Path, _: &[OsString]) -> io::Result<PathBuf> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn take_over(_: &Path) -> io::Result<Vec<OsString>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
