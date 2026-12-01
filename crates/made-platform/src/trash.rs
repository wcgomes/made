//! Operating-system trash for explorer deletes (explorer-editing-and-git-actions,
//! C2).
//!
//! [`move_to_trash`] moves one file, folder or symlink to the platform trash
//! (the macOS Trash, the Windows Recycle Bin, or the freedesktop.org trash, home
//! or per-volume) from where the user can restore it. It never deletes
//! permanently: when the trash is unavailable for the entry's location the call
//! fails and the entry is left exactly where it was.
//!
//! The backend is the `trash` crate with its pure-Rust freedesktop
//! implementation, so Linux needs no desktop library at runtime. On macOS the
//! `NSFileManager` call is used instead of asking the Finder through
//! `osascript`, which needs no Automation permission.

use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Why an entry was not moved to the trash. In every case nothing was removed.
#[derive(Debug)]
pub enum TrashError {
    /// The path is not an absolute path to an entry that has a name.
    InvalidPath {
        /// Path that was requested.
        path: PathBuf,
    },
    /// The entry does not exist (any more).
    NotFound {
        /// Path that was requested.
        path: PathBuf,
    },
    /// The platform has no usable trash for this location, or refused the move.
    Unavailable {
        /// Path that was requested.
        path: PathBuf,
        /// Reason reported by the platform.
        reason: String,
    },
}

impl fmt::Display for TrashError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath { path } => {
                write!(f, "{} is not an absolute path to an entry", path.display())
            }
            Self::NotFound { path } => write!(f, "{} no longer exists", path.display()),
            Self::Unavailable { path, reason } => write!(
                f,
                "the trash is unavailable for {} ({reason}); nothing was removed",
                path.display()
            ),
        }
    }
}

impl Error for TrashError {}

/// Moves `path` to the operating-system trash.
///
/// A symlink is trashed as the link itself and its target is left alone.
///
/// # Errors
///
/// Returns [`TrashError`] when the path is not an absolute path to an existing
/// entry or when the platform cannot trash it; nothing is removed then.
pub fn move_to_trash(path: &Path) -> Result<(), TrashError> {
    if !path.is_absolute() || path.file_name().is_none() {
        return Err(TrashError::InvalidPath {
            path: path.to_path_buf(),
        });
    }
    // `symlink_metadata` so that a dangling or outside-pointing symlink is the
    // entry being trashed, never its target.
    if let Err(error) = fs::symlink_metadata(path) {
        return Err(if error.kind() == io::ErrorKind::NotFound {
            TrashError::NotFound {
                path: path.to_path_buf(),
            }
        } else {
            unavailable(path, &error.to_string())
        });
    }
    context()
        .delete(path)
        .map_err(|error| unavailable(path, &describe(&error)))
}

fn unavailable(path: &Path, reason: &str) -> TrashError {
    TrashError::Unavailable {
        path: path.to_path_buf(),
        reason: reason.to_owned(),
    }
}

/// The backend with the macOS method chosen: `NSFileManager` needs no
/// Automation permission and no `osascript`, unlike asking the Finder.
fn context() -> trash::TrashContext {
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        let mut context = trash::TrashContext::default();
        context.set_delete_method(DeleteMethod::NsFileManager);
        context
    }
    #[cfg(not(target_os = "macos"))]
    {
        trash::TrashContext::default()
    }
}

fn describe(error: &trash::Error) -> String {
    match error {
        trash::Error::Unknown { description } | trash::Error::Os { description, .. } => {
            description.clone()
        }
        #[cfg(all(
            unix,
            not(target_os = "macos"),
            not(target_os = "ios"),
            not(target_os = "android")
        ))]
        trash::Error::FileSystem { path, source } => {
            format!("{source}: {}", path.display())
        }
        other => format!("{other:?}"),
    }
}

// ── Is the trash usable here? ───────────────────────────────────────────────

/// Whether the platform trash can take an entry at a location, decided
/// without moving, creating or changing anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrashUsability {
    /// The trash for the entry's location exists or can be created.
    Usable,
    /// The location has no usable trash, as on a read-only volume.
    Unavailable,
    /// The platform cannot say without trying; [`move_to_trash`] settles it.
    Unknown,
}

/// Asks whether the trash can take `path`, without side effects.
///
/// `Unavailable` is returned only when the platform says so for certain, as for
/// a read-only volume; `Unknown` is the answer wherever the rules cannot be
/// checked without trying (network volumes, an entry that is gone, the Windows Recycle Bin).
#[must_use]
pub fn trash_usable_for(path: &Path) -> TrashUsability {
    resolve(path).0
}

/// The folder the trash would put `path` in, when the platform's rules say so
/// without creating anything: the user's own trash for an entry on the home
/// volume, the volume's own trash for an entry on another volume.
#[must_use]
pub fn trash_dir_for(path: &Path) -> Option<PathBuf> {
    resolve(path).1
}

#[cfg(unix)]
fn resolve(path: &Path) -> (TrashUsability, Option<PathBuf>) {
    let Some(environment) = unix::Environment::current() else {
        return (TrashUsability::Unknown, None);
    };
    unix::resolve(path, &environment)
}

#[cfg(not(unix))]
fn resolve(_path: &Path) -> (TrashUsability, Option<PathBuf>) {
    // The Recycle Bin exists for every fixed volume, but removable and network
    // drives may have none, and the shell only answers by trying.
    (TrashUsability::Unknown, None)
}

#[cfg(unix)]
mod unix {
    use super::TrashUsability;
    use std::ffi::CString;
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    /// What the rules depend on besides the path.
    #[derive(Debug, Clone)]
    pub struct Environment {
        pub home: PathBuf,
        /// The freedesktop.org data home (`XDG_DATA_HOME`, else `~/.local/share`).
        pub data_home: PathBuf,
        pub uid: u32,
    }

    impl Environment {
        pub fn current() -> Option<Self> {
            let home = PathBuf::from(std::env::var_os("HOME").filter(|home| !home.is_empty())?);
            let data_home = std::env::var_os("XDG_DATA_HOME")
                .filter(|value| !value.is_empty())
                .map_or_else(|| home.join(".local/share"), PathBuf::from);
            // SAFETY: `getuid` has no preconditions and cannot fail.
            let uid = unsafe { libc::getuid() };
            Some(Self {
                home,
                data_home,
                uid,
            })
        }
    }

    fn nearest_existing(path: &Path) -> Option<&Path> {
        path.ancestors().find(|ancestor| ancestor.exists())
    }

    fn writable(path: &Path) -> bool {
        CString::new(path.as_os_str().as_bytes())
            .is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0)
    }

    pub fn resolve(path: &Path, environment: &Environment) -> (TrashUsability, Option<PathBuf>) {
        let unknown = (TrashUsability::Unknown, None);
        // The entry is judged by the folder that holds it, which is the volume
        // that matters: a symlink is the link in that folder, never its target,
        // and an entry that is itself a mount point sits in its parent's
        // volume. An entry that is gone, or has no folder, is not known.
        if fs::symlink_metadata(path).is_err() {
            return unknown;
        }
        let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        else {
            return unknown;
        };
        let Ok(entry) = fs::metadata(parent) else {
            return unknown;
        };
        let home_trash = if cfg!(target_os = "macos") {
            environment.home.join(".Trash")
        } else {
            environment.data_home.join("Trash")
        };
        // The user's own trash takes whatever is on the volume that holds it.
        if let Some(anchor) = nearest_existing(&home_trash) {
            if fs::metadata(anchor).is_ok_and(|home| home.dev() == entry.dev()) {
                let usable = home_trash.exists() || writable(anchor);
                return (
                    if usable {
                        TrashUsability::Usable
                    } else {
                        TrashUsability::Unknown
                    },
                    Some(home_trash),
                );
            }
        }
        volume(parent, &entry, environment)
    }

    #[cfg(target_os = "macos")]
    fn volume(
        folder: &Path,
        _holder: &fs::Metadata,
        environment: &Environment,
    ) -> (TrashUsability, Option<PathBuf>) {
        use std::ffi::CStr;
        let Ok(c_path) = CString::new(folder.as_os_str().as_bytes()) else {
            return (TrashUsability::Unknown, None);
        };
        // SAFETY: an all-zero `statfs` is a valid value, and the call only
        // writes into it.
        let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: `c_path` is a NUL-terminated path and `stat` is writable.
        if unsafe { libc::statfs(c_path.as_ptr(), &mut stat) } != 0 {
            return (TrashUsability::Unknown, None);
        }
        // SAFETY: the kernel fills `f_mntonname` with a NUL-terminated path.
        let mount = unsafe { CStr::from_ptr(stat.f_mntonname.as_ptr()) };
        let mount = PathBuf::from(std::ffi::OsStr::from_bytes(mount.to_bytes()));
        let dir = mount.join(".Trashes").join(environment.uid.to_string());
        let usability = if stat.f_flags & (libc::MNT_RDONLY as u32) != 0 {
            TrashUsability::Unavailable
        } else if stat.f_flags & (libc::MNT_LOCAL as u32) == 0 {
            TrashUsability::Unknown
        } else {
            TrashUsability::Usable
        };
        (usability, Some(dir))
    }

    /// The freedesktop.org per-volume trash: `$topdir/.Trash/$uid` when
    /// `$topdir/.Trash` is a sticky, non-symlink folder, else
    /// `$topdir/.Trash-$uid`.
    #[cfg(not(target_os = "macos"))]
    fn volume(
        folder: &Path,
        holder: &fs::Metadata,
        environment: &Environment,
    ) -> (TrashUsability, Option<PathBuf>) {
        // The top directory of the volume: the highest ancestor still on it.
        let mut top = folder;
        for ancestor in folder.ancestors().skip(1) {
            match fs::metadata(ancestor) {
                Ok(metadata) if metadata.dev() == holder.dev() => top = ancestor,
                _ => break,
            }
        }
        let uid = environment.uid;
        let shared = top.join(".Trash");
        let shared_ok = fs::symlink_metadata(&shared).is_ok_and(|metadata| {
            metadata.is_dir() && !metadata.file_type().is_symlink() && metadata.mode() & 0o1000 != 0
        });
        let dir = if shared_ok {
            shared.join(uid.to_string())
        } else {
            top.join(format!(".Trash-{uid}"))
        };
        // Read-only is read from the folder that holds the entry, not from the
        // top of the volume.
        let Ok(c_folder) = CString::new(folder.as_os_str().as_bytes()) else {
            return (TrashUsability::Unknown, Some(dir));
        };
        // SAFETY: an all-zero `statvfs` is a valid value, and the call only
        // writes into it.
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `c_folder` is a NUL-terminated path and `stat` is writable.
        if unsafe { libc::statvfs(c_folder.as_ptr(), &mut stat) } == 0
            && stat.f_flag & libc::ST_RDONLY != 0
        {
            return (TrashUsability::Unavailable, Some(dir));
        }
        let usable = shared_ok || dir.is_dir() || writable(top);
        (
            if usable {
                TrashUsability::Usable
            } else {
                TrashUsability::Unknown
            },
            Some(dir),
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn an_entry_on_the_home_volume_uses_the_home_trash_and_nothing_is_created() {
            let temp = tempfile::tempdir().unwrap();
            let base = temp.path().canonicalize().unwrap();
            let home = base.join("home");
            fs::create_dir_all(&home).unwrap();
            let file = base.join("entry.txt");
            fs::write(&file, "x").unwrap();
            let environment = Environment {
                home: home.clone(),
                data_home: home.join("data"),
                uid: 4242,
            };
            let (usability, dir) = resolve(&file, &environment);
            assert_eq!(usability, TrashUsability::Usable);
            let expected = if cfg!(target_os = "macos") {
                home.join(".Trash")
            } else {
                home.join("data/Trash")
            };
            assert_eq!(dir, Some(expected));
            assert_eq!(fs::read_dir(&home).unwrap().count(), 0, "nothing created");
        }

        #[test]
        fn a_missing_entry_is_unknown() {
            let temp = tempfile::tempdir().unwrap();
            let environment = Environment {
                home: temp.path().to_path_buf(),
                data_home: temp.path().join("data"),
                uid: 1,
            };
            assert_eq!(
                resolve(&temp.path().join("gone"), &environment),
                (TrashUsability::Unknown, None)
            );
        }
    }
}
