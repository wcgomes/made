//! Reading a file in which another program of the user keeps a secret.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// Reads at most `max_bytes` of a file that another program of this user
/// wrote, such as the password of its own local service. `None` when there is
/// no such file.
///
/// The file must be a regular one of this user that no other user may read or
/// change: on Unix by its owner and mode. On Windows by its owner only, who may
/// also be the administrators' group, as for files of an elevated program; who
/// may read it there follows from the user's own folder. A link is followed,
/// and the file it leads to is checked.
pub fn read_user_secret(path: &Path, max_bytes: usize) -> io::Result<Option<Vec<u8>>> {
    let file = match crate::open_regular_nonblocking(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !is_private(&file)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the file belongs to another user or others may read it",
        ));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the file is larger than expected",
        ));
    }
    Ok(Some(bytes))
}

#[cfg(unix)]
fn is_private(file: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;

    let metadata = file.metadata()?;
    // SAFETY: geteuid has no arguments or pointer preconditions.
    Ok(metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0)
}

#[cfg(windows)]
fn is_private(file: &File) -> io::Result<bool> {
    crate::private_metadata::owned_by_user_or_administrators(file)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn only_a_private_file_of_the_user_is_read() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("service.json");
        assert!(read_user_secret(&path, 16).unwrap().is_none());

        std::fs::write(&path, "secret").unwrap();
        let mode = |mode| {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o600);
        assert_eq!(read_user_secret(&path, 6).unwrap().unwrap(), b"secret");
        assert!(read_user_secret(&path, 5).is_err());
        for open in [0o640, 0o604, 0o620, 0o602] {
            mode(open);
            let error = read_user_secret(&path, 16).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{open:o}");
        }

        let link = folder.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(read_user_secret(&link, 16).is_err());
        mode(0o600);
        assert!(read_user_secret(&link, 16).unwrap().is_some());
        assert!(read_user_secret(folder.path(), 16).is_err());
    }
}
