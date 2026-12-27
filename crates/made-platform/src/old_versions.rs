//! Removes the versions of Made on a server that a newer one replaced. Each
//! release is stored in a folder of its own and none was ever removed.
//!
//! Servers are Linux and macOS. Elsewhere nothing here does anything.

use std::path::Path;

/// Remove the versions older than `own`, this program's, that nothing uses,
/// without making the tab wait. `data` is Made's data folder. Does nothing in
/// a program that no Made stored there, such as one that a developer built.
pub fn remove_in_background(data: &Path, own: &str) {
    #[cfg(unix)]
    unix::remove_in_background(data, own);
    #[cfg(not(unix))]
    let _ = (data, own);
}

#[cfg(unix)]
mod unix {
    use std::{
        fs,
        os::unix::fs::MetadataExt as _,
        path::{Path, PathBuf},
        time::Duration,
    };

    /// What a folder is called while it is removed. Another program that looks for
    /// the version finds it whole or not at all.
    const REMOVED: &str = ".removed-";

    /// A version that a tab was opened with or that was stored this recently is
    /// kept, because not every use of it is a process here now: the home folder
    /// can be shared with other computers, and a Made older than 0.8.3 that is
    /// still open does not store its version again to browse the server.
    const RECENT: Duration = Duration::from_secs(7 * 24 * 60 * 60);

    pub(super) fn remove_in_background(data: &Path, own: &str) {
        let program = std::env::current_exe();
        if let Some((folder, version)) = program.ok().and_then(|it| stored(data, own, &it)) {
            let _ = std::thread::Builder::new()
                .name("made-old-versions".to_owned())
                .spawn(move || remove(&folder, version));
        }
    }

    /// The folder of the versions and the release `own`, when `program` is the
    /// one stored there for it.
    fn stored(data: &Path, own: &str, program: &Path) -> Option<(PathBuf, [u64; 3])> {
        let version = release(own)?;
        let folder = data.join("remote").canonicalize().ok()?;
        let program = program.canonicalize().ok()?;
        program
            .starts_with(folder.join(own))
            .then_some((folder, version))
    }

    /// Remove from `folder`, which has no links in its path, the versions older
    /// than `own` that nothing uses.
    fn remove(folder: &Path, own: [u64; 3]) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let (name, path) = (entry.file_name(), entry.path());
            let Some(name) = name.to_str().filter(|_| is_private_folder(folder, &path)) else {
                continue;
            };
            if name.starts_with(REMOVED) {
                // An earlier removal did not end.
                let _ = fs::remove_dir_all(&path);
            } else if release(name).is_some_and(|version| version < own)
                && !is_recent(&path)
                && !crate::process::is_folder_in_use(&path)
                // Looking at every process takes a moment.
                && !is_recent(&path)
            {
                let removed = folder.join(format!("{REMOVED}{name}"));
                if fs::rename(&path, &removed).is_ok() {
                    let _ = fs::remove_dir_all(&removed);
                }
            }
        }
    }

    /// The numbers of a release such as `0.8.2`. Any other version is not a
    /// release and has no place in their order.
    fn release(name: &str) -> Option<[u64; 3]> {
        let mut parts = name.split('.').map(|part| {
            let plain = part.bytes().all(|byte| byte.is_ascii_digit());
            plain.then(|| part.parse().ok()).flatten()
        });
        let version = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(version)
    }

    /// Whether `path` is a folder as Made creates them, and not a link to one. It
    /// belongs to the user that `folder` belongs to.
    fn is_private_folder(folder: &Path, path: &Path) -> bool {
        let owner = fs::metadata(folder).map(|entry| entry.uid());
        fs::symlink_metadata(path).is_ok_and(|entry| {
            entry.is_dir()
                && owner.is_ok_and(|owner| owner == entry.uid())
                && entry.mode() & 0o777 == 0o700
        })
    }

    fn is_recent(path: &Path) -> bool {
        let modified = fs::metadata(path).and_then(|entry| entry.modified());
        // A time in the future has no age, and says as little as none.
        !modified.is_ok_and(|time| time.elapsed().is_ok_and(|age| age >= RECENT))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{
            os::unix::fs::{symlink, PermissionsExt as _},
            process::{Command, Stdio},
            time::SystemTime,
        };

        /// A stored version that was last used two weeks ago.
        fn store(folder: &Path, name: &str) -> PathBuf {
            let path = folder.join(name);
            fs::create_dir_all(path.join("target/plugins")).unwrap();
            fs::write(path.join("target/made-remote"), name).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            age(&path);
            path
        }

        fn age(path: &Path) {
            let before = SystemTime::now() - 2 * RECENT;
            fs::File::open(path).unwrap().set_modified(before).unwrap();
        }

        fn names(folder: &Path) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(folder)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }

        #[test]
        fn only_older_releases_are_removed() {
            let temp = tempfile::tempdir().unwrap();
            let folder = temp.path().canonicalize().unwrap();
            for name in [
                "0.5.1",
                "0.8.1",
                "0.10.0",
                "0.9.0",
                "0.11.0",
                "1.0.0",
                "0.8.1-beta",
                "0.0.0-dev",
                "0.8",
                "0.8.1.2",
                "+0.8.1",
                "runtime",
                "claude",
                ".removed-0.4.0",
            ] {
                store(&folder, name);
            }
            remove(&folder, [0, 10, 0]);
            assert_eq!(
                names(&folder),
                [
                    "+0.8.1",
                    "0.0.0-dev",
                    "0.10.0",
                    "0.11.0",
                    "0.8",
                    "0.8.1-beta",
                    "0.8.1.2",
                    "1.0.0",
                    "claude",
                    "runtime",
                ]
            );
        }

        /// What the next test starts.
        #[test]
        #[ignore = "waits"]
        fn stands_in_for_an_agent() {
            let _ = std::io::stdin().read_line(&mut String::new());
        }

        #[test]
        fn a_version_in_use_or_used_a_moment_ago_stays() {
            let temp = tempfile::tempdir().unwrap();
            let folder = temp.path().canonicalize().unwrap();
            let used = store(&folder, "0.8.0");
            fs::write(store(&folder, "0.8.1").join("lock"), "").unwrap();
            let mut agent = Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "stands_in_for_an_agent"])
                .env("MADE_TEST_PLUGIN", used.join("target/plugins"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            // It runs once it has written something.
            std::io::Read::read_exact(agent.stdout.as_mut().unwrap(), &mut [0]).unwrap();
            remove(&folder, [0, 8, 2]);
            assert_eq!(names(&folder), ["0.8.0", "0.8.1"]);

            agent.kill().unwrap();
            agent.wait().unwrap();
            age(&folder.join("0.8.1"));
            remove(&folder, [0, 8, 2]);
            assert!(names(&folder).is_empty());
        }

        #[test]
        fn only_a_stored_release_removes_others() {
            let temp = tempfile::tempdir().unwrap();
            let data = temp.path().canonicalize().unwrap();
            let folder = data.join("remote");
            let program = |name: &str| store(&folder, name).join("target/made-remote");
            let release = program("0.8.2");
            let built = program("0.0.0-dev");
            assert_eq!(
                stored(&data, "0.8.2", &release),
                Some((folder.clone(), [0, 8, 2]))
            );
            assert_eq!(stored(&data, "0.0.0-dev", &built), None);
            assert_eq!(stored(&data, "0.8.3", &release), None);
            assert_eq!(
                stored(&data, "0.8.2", &std::env::current_exe().unwrap()),
                None
            );
        }

        #[test]
        fn a_link_or_a_folder_that_others_can_read_stays() {
            let temp = tempfile::tempdir().unwrap();
            let folder = temp.path().canonicalize().unwrap().join("remote");
            let elsewhere = store(temp.path(), "elsewhere");
            let open = store(&folder, "0.8.0");
            fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
            symlink(&elsewhere, folder.join("0.8.1")).unwrap();
            remove(&folder, [0, 8, 2]);
            assert_eq!(names(&folder), ["0.8.0", "0.8.1"]);
            assert!(elsewhere.join("target/made-remote").exists());
        }
    }
}
