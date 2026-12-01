//! Operating-system trash contract (explorer-editing-and-git-actions, C2.1).
//!
//! No test here touches the user's real trash except where the platform offers
//! no way to relocate it, and then only through a uniquely named entry that the
//! test purges itself:
//!
//! - Linux: `XDG_DATA_HOME` is pointed at a temporary directory, so the
//!   freedesktop.org home trash is test-scoped. Restores follow the
//!   specification by hand (read the `.trashinfo`, move the file back).
//! - macOS: entries live on a throw-away disk image, so the trash is that
//!   volume's own `.Trashes/<uid>` and disappears with the image. A read-only
//!   image stands in for a location with no usable trash.
//! - Windows: the Recycle Bin cannot be relocated. The test trashes uniquely
//!   named entries, restores them through the shell and purges any leftover.
//!
//! The hosts the test cannot run on are covered by their own CI runner; the
//! cross-platform cases at the top run everywhere.
#![cfg(feature = "desktop")]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use made_platform::trash::{
    move_to_trash, trash_dir_for, trash_usable_for, TrashError, TrashUsability,
};

/// Serializes tests that change process-wide state (the Linux data home).
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn canonical_temp() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    (temp, base)
}

/// A file, a non-empty folder and a symlink to an outside file, created in
/// `dir`. Returns the paths in that order.
#[cfg(unix)]
fn sample_entries(dir: &Path, outside: &Path) -> [PathBuf; 3] {
    let file = dir.join("made-trash-file.txt");
    fs::write(&file, "file content").unwrap();
    let folder = dir.join("made-trash-folder");
    fs::create_dir_all(folder.join("nested")).unwrap();
    fs::write(folder.join("nested/inner.txt"), "inner content").unwrap();
    fs::write(folder.join("top.txt"), "top content").unwrap();
    fs::write(outside, "outside content").unwrap();
    let link = dir.join("made-trash-link");
    make_symlink(outside, &link);
    [file, folder, link]
}

#[cfg(unix)]
fn make_symlink(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

fn assert_restored(file: &Path, folder: &Path) {
    assert_eq!(fs::read(file).unwrap(), b"file content");
    assert_eq!(fs::read(folder.join("top.txt")).unwrap(), b"top content");
    assert_eq!(
        fs::read(folder.join("nested/inner.txt")).unwrap(),
        b"inner content"
    );
}

// ---------------------------------------------------------------------------
// Cross-platform
// ---------------------------------------------------------------------------

#[test]
fn a_relative_path_is_refused_before_the_platform_is_asked() {
    let error = move_to_trash(Path::new("relative/entry.txt")).unwrap_err();
    assert!(matches!(error, TrashError::InvalidPath { .. }), "{error:?}");
}

#[test]
fn a_filesystem_root_is_refused() {
    let root = if cfg!(windows) { "C:\\" } else { "/" };
    let error = move_to_trash(Path::new(root)).unwrap_err();
    assert!(matches!(error, TrashError::InvalidPath { .. }), "{error:?}");
}

#[test]
fn a_missing_entry_is_reported_and_asks_nothing_of_the_platform() {
    let (_temp, base) = canonical_temp();
    let error = move_to_trash(&base.join("gone.txt")).unwrap_err();
    assert!(matches!(error, TrashError::NotFound { .. }), "{error:?}");
    assert!(error.to_string().contains("gone.txt"));
}

#[test]
fn trashing_never_falls_back_to_permanent_deletion() {
    let source =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/trash.rs")).unwrap();
    let shipped = source.split("#[cfg(test)]").next().unwrap();
    for forbidden in [
        "remove_file",
        "remove_dir",
        "fs::rename",
        "fs::copy",
        "unlink",
    ] {
        assert!(
            !shipped.contains(forbidden),
            "trash.rs must only ask the platform trash, never delete ({forbidden})"
        );
    }
}

#[test]
fn asking_whether_the_trash_is_usable_has_no_side_effects() {
    let (_temp, base) = canonical_temp();
    let file = base.join("entry.txt");
    fs::write(&file, "content").unwrap();
    let before: Vec<_> = fs::read_dir(&base)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();

    let usability = trash_usable_for(&file);
    let _ = trash_dir_for(&file);

    assert_eq!(fs::read(&file).unwrap(), b"content", "the entry stays");
    let after: Vec<_> = fs::read_dir(&base)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(before, after, "nothing was created next to it");
    if cfg!(windows) {
        assert_eq!(usability, TrashUsability::Unknown);
    }
}

#[test]
fn an_entry_that_is_gone_has_an_unknown_trash() {
    let (_temp, base) = canonical_temp();
    assert_eq!(
        trash_usable_for(&base.join("gone.txt")),
        TrashUsability::Unknown
    );
    assert_eq!(trash_dir_for(&base.join("gone.txt")), None);
}

#[test]
fn an_unavailable_trash_error_names_the_trash_and_the_entry() {
    let error = TrashError::Unavailable {
        path: PathBuf::from("/vol/entry.txt"),
        reason: "no trash on this volume".to_owned(),
    };
    let message = error.to_string();
    assert!(message.contains("trash"), "{message}");
    assert!(message.contains("unavailable"), "{message}");
    assert!(message.contains("entry.txt"), "{message}");
    assert!(message.contains("no trash on this volume"), "{message}");
}

// ---------------------------------------------------------------------------
// Linux: freedesktop.org home trash, relocated with XDG_DATA_HOME
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
mod freedesktop {
    use super::*;

    /// Points the freedesktop.org data home at `data_home` for the guard's
    /// lifetime, restoring the previous value afterwards.
    struct DataHome {
        previous: Option<std::ffi::OsString>,
    }

    impl DataHome {
        fn set(data_home: &Path) -> Self {
            let previous = std::env::var_os("XDG_DATA_HOME");
            std::env::set_var("XDG_DATA_HOME", data_home);
            Self { previous }
        }
    }

    impl Drop for DataHome {
        fn drop(&mut self) {
            match &self.previous {
                Some(value) => std::env::set_var("XDG_DATA_HOME", value),
                None => std::env::remove_var("XDG_DATA_HOME"),
            }
        }
    }

    /// Where the specification says a trashed `name` lives, and the original
    /// path its `.trashinfo` records.
    fn trashed(data_home: &Path, name: &str) -> (PathBuf, PathBuf) {
        let stored = data_home.join("Trash/files").join(name);
        let info = fs::read_to_string(
            data_home
                .join("Trash/info")
                .join(format!("{name}.trashinfo")),
        )
        .unwrap_or_else(|error| panic!("missing trashinfo for {name}: {error}"));
        assert!(info.starts_with("[Trash Info]"), "{info}");
        assert!(info.contains("DeletionDate="), "{info}");
        let original = info
            .lines()
            .find_map(|line| line.strip_prefix("Path="))
            .map(|encoded| PathBuf::from(percent_decode(encoded)))
            .expect("Path= line");
        (stored, original)
    }

    fn percent_decode(encoded: &str) -> String {
        let bytes = encoded.as_bytes();
        let mut out = Vec::new();
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%' && index + 2 < bytes.len() {
                if let Ok(value) = u8::from_str_radix(&encoded[index + 1..index + 3], 16) {
                    out.push(value);
                    index += 3;
                    continue;
                }
            }
            out.push(bytes[index]);
            index += 1;
        }
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_file_a_non_empty_folder_and_a_symlink_go_to_the_trash_and_can_be_restored() {
        let _serial = serial();
        let (_temp, base) = canonical_temp();
        let data_home = base.join("data");
        let _env = DataHome::set(&data_home);
        let work = base.join("work");
        fs::create_dir(&work).unwrap();
        let outside = base.join("outside.txt");
        let [file, folder, link] = sample_entries(&work, &outside);

        for entry in [&file, &folder, &link] {
            move_to_trash(entry).unwrap_or_else(|error| panic!("{}: {error}", entry.display()));
            assert!(
                fs::symlink_metadata(entry).is_err(),
                "{} must leave the tree",
                entry.display()
            );
        }
        // The symlink was trashed as a link; its target is untouched.
        assert_eq!(fs::read(&outside).unwrap(), b"outside content");

        // Restore each as a file manager does: read the info file, move back.
        for (entry, name) in [
            (&file, "made-trash-file.txt"),
            (&folder, "made-trash-folder"),
            (&link, "made-trash-link"),
        ] {
            let (stored, original) = trashed(&data_home, name);
            assert_eq!(&original, entry);
            fs::rename(stored, original).unwrap();
        }
        assert_restored(&file, &folder);
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&link).unwrap(), outside);
    }

    #[test]
    fn two_entries_with_the_same_name_do_not_overwrite_each_other_in_the_trash() {
        let _serial = serial();
        let (_temp, base) = canonical_temp();
        let data_home = base.join("data");
        let _env = DataHome::set(&data_home);
        fs::create_dir_all(base.join("one")).unwrap();
        fs::create_dir_all(base.join("two")).unwrap();
        fs::write(base.join("one/same.txt"), "first").unwrap();
        fs::write(base.join("two/same.txt"), "second").unwrap();

        move_to_trash(&base.join("one/same.txt")).unwrap();
        move_to_trash(&base.join("two/same.txt")).unwrap();

        let mut contents: Vec<_> = fs::read_dir(data_home.join("Trash/files"))
            .unwrap()
            .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
            .collect();
        contents.sort();
        assert_eq!(contents, vec!["first", "second"]);
    }

    #[test]
    fn an_unusable_trash_refuses_and_removes_nothing() {
        let _serial = serial();
        let (_temp, base) = canonical_temp();
        // The data home sits below a regular file, so no trash can be created.
        let blocker = base.join("blocker");
        fs::write(&blocker, "not a directory").unwrap();
        let _env = DataHome::set(&blocker.join("data"));
        let work = base.join("work");
        fs::create_dir(&work).unwrap();
        let outside = base.join("outside.txt");
        let [file, folder, link] = sample_entries(&work, &outside);

        for entry in [&file, &folder, &link] {
            let error = move_to_trash(entry).unwrap_err();
            assert!(
                matches!(error, TrashError::Unavailable { .. }),
                "{}: {error:?}",
                entry.display()
            );
        }
        assert_restored(&file, &folder);
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&outside).unwrap(), b"outside content");
    }
}

// ---------------------------------------------------------------------------
// macOS: the per-volume trash of a throw-away disk image
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod macos_trash {
    use super::*;
    use std::process::Command;

    /// A disk image mounted at a temporary mount point, detached on drop. Its
    /// `.Trashes/<uid>` is the trash NSFileManager uses for items on it.
    struct Volume {
        mount_point: PathBuf,
    }

    impl Volume {
        fn attach(base: &Path, read_only: bool) -> Option<Self> {
            let mount_point = base.join("volume");
            let mut last_error = String::new();
            for attempt in 0..5 {
                let image = base.join(format!("volume-{attempt}.dmg"));
                let result = (|| -> Result<(), String> {
                    run(Command::new("hdiutil")
                        .args(["create", "-size", "8m", "-fs", "APFS"])
                        .args(["-volname", "madetrash"])
                        .arg(&image))?;
                    fs::create_dir_all(&mount_point).map_err(|error| error.to_string())?;
                    Ok(())
                })();
                if let Err(error) = result {
                    last_error = error;
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    continue;
                }
                if read_only {
                    // Seed the image while writable, then re-attach read-only.
                    let seeded = run(Command::new("hdiutil")
                        .args(["attach", "-nobrowse", "-mountpoint"])
                        .arg(&mount_point)
                        .arg(&image))
                    .map(|()| {
                        let _ = fs::create_dir(mount_point.join("seed"));
                        let _ = fs::write(mount_point.join("seed/keep.txt"), "keep");
                        let _ = fs::write(mount_point.join("keep.txt"), "keep");
                    });
                    let _ = run(Command::new("hdiutil").args(["detach"]).arg(&mount_point));
                    if let Err(error) = seeded {
                        last_error = error;
                        continue;
                    }
                }
                let mut attach = Command::new("hdiutil");
                attach.args(["attach", "-nobrowse"]);
                if read_only {
                    attach.arg("-readonly");
                }
                match run(attach.arg("-mountpoint").arg(&mount_point).arg(&image)) {
                    Ok(()) => return Some(Self { mount_point }),
                    Err(error) => last_error = error,
                }
            }
            eprintln!("hdiutil failed: {last_error}");
            None
        }

        fn trash_dir(&self) -> PathBuf {
            // SAFETY: `getuid` has no preconditions and cannot fail.
            let uid = unsafe { libc::getuid() };
            self.mount_point.join(".Trashes").join(uid.to_string())
        }
    }

    impl Drop for Volume {
        fn drop(&mut self) {
            let _ = Command::new("hdiutil")
                .args(["detach", "-force"])
                .arg(&self.mount_point)
                .output();
        }
    }

    fn run(command: &mut Command) -> Result<(), String> {
        let output = command.output().map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    }

    /// Where a trashed `name` can be found, ignoring the suffix the Trash adds
    /// on a name clash.
    fn find_in_trash(volume: &Volume, name: &str) -> Option<PathBuf> {
        fs::read_dir(volume.trash_dir())
            .ok()?
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .is_some_and(|found| found.to_string_lossy().starts_with(name))
            })
    }

    #[test]
    fn a_file_a_non_empty_folder_and_a_symlink_go_to_the_trash_and_can_be_restored() {
        let _serial = serial();
        let (_temp, base) = canonical_temp();
        let Some(volume) = Volume::attach(&base, false) else {
            eprintln!("skipped: cannot attach a disk image on this host");
            return;
        };
        let work = volume.mount_point.join("work");
        fs::create_dir(&work).unwrap();
        let outside = volume.mount_point.join("outside.txt");
        let [file, folder, link] = sample_entries(&work, &outside);

        for entry in [&file, &folder, &link] {
            move_to_trash(entry).unwrap_or_else(|error| panic!("{}: {error}", entry.display()));
            assert!(
                fs::symlink_metadata(entry).is_err(),
                "{} must leave the tree",
                entry.display()
            );
        }
        assert_eq!(fs::read(&outside).unwrap(), b"outside content");

        for (entry, name) in [
            (&file, "made-trash-file.txt"),
            (&folder, "made-trash-folder"),
            (&link, "made-trash-link"),
        ] {
            let stored = find_in_trash(&volume, name)
                .unwrap_or_else(|| panic!("{name} is in the volume trash"));
            fs::rename(stored, entry).unwrap();
        }
        assert_restored(&file, &folder);
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&link).unwrap(), outside);
    }

    #[test]
    fn the_probe_finds_the_volumes_own_trash_and_a_read_only_volume_unavailable() {
        let _serial = serial();
        let (_temp, base) = canonical_temp();
        let Some(volume) = Volume::attach(&base, false) else {
            eprintln!("skipped: cannot attach a disk image on this host");
            return;
        };
        let file = volume.mount_point.join("probe.txt");
        fs::write(&file, "x").unwrap();
        assert_eq!(trash_usable_for(&file), TrashUsability::Usable);
        assert_eq!(
            trash_dir_for(&file),
            Some(volume.trash_dir()),
            "the volume's own trash, not the user's"
        );
        assert!(
            !volume.trash_dir().exists() || fs::read_dir(volume.trash_dir()).unwrap().count() == 0,
            "asking moved nothing"
        );
        drop(volume);

        let Some(read_only) = Volume::attach(&base, true) else {
            eprintln!("skipped: cannot attach a read-only disk image on this host");
            return;
        };
        let seeded = read_only.mount_point.join("keep.txt");
        assert_eq!(trash_usable_for(&seeded), TrashUsability::Unavailable);
        assert_eq!(fs::read(&seeded).unwrap(), b"keep");
    }

    #[test]
    fn a_symlink_is_judged_by_the_volume_that_holds_it_not_by_its_target() {
        let _serial = serial();
        let (_temp, base) = canonical_temp();
        let (writable_base, read_only_base) = (base.join("rw"), base.join("ro"));
        fs::create_dir_all(&writable_base).unwrap();
        fs::create_dir_all(&read_only_base).unwrap();
        let Some(writable) = Volume::attach(&writable_base, false) else {
            eprintln!("skipped: cannot attach a disk image on this host");
            return;
        };
        let Some(read_only) = Volume::attach(&read_only_base, true) else {
            eprintln!("skipped: cannot attach a read-only disk image on this host");
            return;
        };
        let target = read_only.mount_point.join("keep.txt");
        assert_eq!(trash_usable_for(&target), TrashUsability::Unavailable);

        // A link on the writable volume to a file and to a folder on the
        // read-only one: the link is what is trashed, and it can be.
        let file_link = writable.mount_point.join("to-file");
        let folder_link = writable.mount_point.join("to-folder");
        std::os::unix::fs::symlink(&target, &file_link).unwrap();
        std::os::unix::fs::symlink(read_only.mount_point.join("seed"), &folder_link).unwrap();
        for link in [&file_link, &folder_link] {
            let usability = trash_usable_for(link);
            assert_ne!(usability, TrashUsability::Unavailable, "{}", link.display());
            assert_eq!(usability, TrashUsability::Usable, "{}", link.display());
            assert_eq!(
                trash_dir_for(link),
                Some(writable.trash_dir()),
                "the writable volume's own trash"
            );
        }

        // The other way round: a link on the read-only volume is not trashable.
        assert_eq!(
            trash_usable_for(&read_only.mount_point.join("keep.txt")),
            TrashUsability::Unavailable
        );
    }

    #[test]
    fn a_location_without_a_usable_trash_refuses_and_removes_nothing() {
        let _serial = serial();
        let (_temp, base) = canonical_temp();
        let Some(volume) = Volume::attach(&base, true) else {
            eprintln!("skipped: cannot attach a disk image on this host");
            return;
        };
        let file = volume.mount_point.join("keep.txt");
        let folder = volume.mount_point.join("seed");
        assert_eq!(fs::read(&file).unwrap(), b"keep");

        for entry in [&file, &folder] {
            let error = move_to_trash(entry).unwrap_err();
            assert!(
                matches!(error, TrashError::Unavailable { .. }),
                "{}: {error:?}",
                entry.display()
            );
        }
        assert_eq!(fs::read(&file).unwrap(), b"keep");
        assert_eq!(fs::read(folder.join("keep.txt")).unwrap(), b"keep");
    }
}

// ---------------------------------------------------------------------------
// Windows: the Recycle Bin, with uniquely named entries purged by the test
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
mod recycle_bin {
    use super::*;
    use trash::os_limited::{list, purge_all, restore_all};

    /// Purges whatever the test left in the Recycle Bin under `names`.
    struct Cleanup(Vec<std::ffi::OsString>);

    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Ok(items) = list() {
                let leftovers: Vec<_> = items
                    .into_iter()
                    .filter(|item| self.0.contains(&item.name))
                    .collect();
                let _ = purge_all(leftovers);
            }
        }
    }

    #[test]
    fn a_file_and_a_non_empty_folder_go_to_the_recycle_bin_and_can_be_restored() {
        let _serial = serial();
        let (_temp, base) = canonical_temp();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let unique = format!("made-trash-{}-{nanos}", std::process::id());
        let file_name = format!("{unique}.txt");
        let folder_name = format!("{unique}-folder");
        let _cleanup = Cleanup(vec![file_name.clone().into(), folder_name.clone().into()]);

        let file = base.join(&file_name);
        fs::write(&file, "file content").unwrap();
        let folder = base.join(&folder_name);
        fs::create_dir_all(folder.join("nested")).unwrap();
        fs::write(folder.join("nested/inner.txt"), "inner content").unwrap();
        fs::write(folder.join("top.txt"), "top content").unwrap();

        for entry in [&file, &folder] {
            move_to_trash(entry).unwrap_or_else(|error| panic!("{}: {error}", entry.display()));
            assert!(!entry.exists(), "{} must leave the tree", entry.display());
        }

        let items: Vec<_> = list()
            .unwrap()
            .into_iter()
            .filter(|item| item.name == file_name.as_str() || item.name == folder_name.as_str())
            .collect();
        assert_eq!(items.len(), 2, "both entries are in the Recycle Bin");
        restore_all(items).unwrap();
        assert_restored(&file, &folder);
    }
}
