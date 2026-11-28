//! Guarded save: all-or-nothing replacement, permissions, symlinks, the size
//! limit, the version check, recreation and confinement to the owning root
//! (B1.3).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use made_explorer::paths::{PathError, PathGuard};
use made_explorer::preview::PREVIEW_SIZE_LIMIT;
use made_explorer::root_switch::RootGeneration;
use made_explorer::save::{
    save_file, DiskState, FileSaver, FileVersion, SaveError, SAVE_SIZE_LIMIT,
};

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    guard: PathGuard,
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap().join("root");
    fs::create_dir_all(&root).unwrap();
    let guard = PathGuard::new(&root).unwrap();
    Fixture {
        _temp: temp,
        root,
        guard,
    }
}

fn version_of(path: &Path) -> FileVersion {
    let bytes = fs::read(path).unwrap();
    let modified = fs::metadata(path).unwrap().modified().ok();
    FileVersion::of_contents(&bytes, modified)
}

fn leftovers(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn save_replaces_the_content_and_returns_the_new_version() {
    let fixture = fixture();
    let file = fixture.root.join("note.txt");
    fs::write(&file, "old\n").unwrap();
    let expected = version_of(&file);

    let saved = save_file(&fixture.guard, &file, b"new content\n", &expected, false).unwrap();

    assert_eq!(fs::read(&file).unwrap(), b"new content\n");
    assert!(!saved.recreated);
    assert_eq!(saved.path, file);
    assert_eq!(saved.version.size(), "new content\n".len() as u64);
    assert_eq!(
        saved.version.check(&file),
        DiskState::Unchanged,
        "the returned version describes what was written"
    );
    assert_eq!(
        leftovers(&fixture.root),
        vec!["note.txt".to_owned()],
        "the temporary file is gone"
    );
}

#[test]
fn saving_the_exact_bytes_of_an_empty_document_leaves_an_empty_file() {
    let fixture = fixture();
    let file = fixture.root.join("empty.txt");
    fs::write(&file, "was something").unwrap();
    let expected = version_of(&file);

    save_file(&fixture.guard, &file, b"", &expected, false).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"");
}

#[cfg(unix)]
#[test]
fn a_failed_save_leaves_the_old_content_intact_and_no_temporary_file() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = fixture();
    let dir = fixture.root.join("locked");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("keep.txt");
    fs::write(&file, "previous\n").unwrap();
    let expected = version_of(&file);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let can_still_create = fs::write(dir.join("probe"), "x").is_ok();

    let result = save_file(&fixture.guard, &file, b"replacement\n", &expected, false);

    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    if can_still_create {
        // Running with privileges that ignore directory permissions: the
        // failure cannot be provoked this way.
        return;
    }
    let error = result.expect_err("the folder does not allow a temporary file");
    assert!(matches!(error, SaveError::Io { .. }), "{error}");
    assert_eq!(fs::read(&file).unwrap(), b"previous\n");
    assert_eq!(leftovers(&dir), vec!["keep.txt".to_owned()]);
}

#[cfg(unix)]
#[test]
fn permissions_are_kept() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = fixture();
    let file = fixture.root.join("script.sh");
    fs::write(&file, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o750)).unwrap();
    let expected = version_of(&file);

    save_file(
        &fixture.guard,
        &file,
        b"#!/bin/sh\necho hi\n",
        &expected,
        false,
    )
    .unwrap();

    let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o750);
    assert_eq!(fs::read(&file).unwrap(), b"#!/bin/sh\necho hi\n");
}

#[cfg(unix)]
#[test]
fn a_file_the_user_cannot_write_is_not_replaced_through_its_folder() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = fixture();
    let file = fixture.root.join("readonly.txt");
    fs::write(&file, "protected\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    if fs::OpenOptions::new().write(true).open(&file).is_ok() {
        // Privileges that ignore file permissions.
        return;
    }
    let expected = version_of(&file);

    let error = save_file(&fixture.guard, &file, b"changed\n", &expected, false)
        .expect_err("a read-only file has no save path");

    assert!(matches!(error, SaveError::ReadOnly(_)), "{error}");
    assert_eq!(fs::read(&file).unwrap(), b"protected\n");
}

#[cfg(unix)]
#[test]
fn a_symlink_inside_the_root_is_saved_through_to_its_target_and_the_link_stays() {
    let fixture = fixture();
    let target = fixture.root.join("real.txt");
    let link = fixture.root.join("link.txt");
    fs::write(&target, "target\n").unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let expected = version_of(&target);

    let saved = save_file(
        &fixture.guard,
        &link,
        b"edited through the link\n",
        &expected,
        false,
    )
    .unwrap();

    assert_eq!(fs::read(&target).unwrap(), b"edited through the link\n");
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the link is still a link"
    );
    assert_eq!(fs::read_link(&link).unwrap(), target);
    assert_eq!(saved.path, fs::canonicalize(&target).unwrap());
}

#[cfg(unix)]
#[test]
fn a_symlink_to_a_file_outside_the_root_is_refused() {
    let fixture = fixture();
    let outside = fixture.root.parent().unwrap().join("outside.txt");
    fs::write(&outside, "secret\n").unwrap();
    let link = fixture.root.join("escape.txt");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let expected = FileVersion::of_contents(b"secret\n", None);

    let error = save_file(&fixture.guard, &link, b"overwritten\n", &expected, true)
        .expect_err("outside the root");

    assert!(
        matches!(error, SaveError::Path(PathError::OutsideRoot { .. })),
        "{error}"
    );
    assert_eq!(fs::read(&outside).unwrap(), b"secret\n");
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
fn traversal_and_paths_outside_the_root_are_refused() {
    let fixture = fixture();
    let outside = fixture.root.parent().unwrap().join("elsewhere.txt");
    fs::write(&outside, "elsewhere\n").unwrap();
    let expected = FileVersion::of_contents(b"elsewhere\n", None);

    for requested in [
        fixture.root.join("..").join("elsewhere.txt"),
        outside.clone(),
        fixture
            .root
            .join("sub")
            .join("..")
            .join("..")
            .join("elsewhere.txt"),
    ] {
        let error = save_file(&fixture.guard, &requested, b"x", &expected, true)
            .expect_err("outside the root");
        assert!(
            matches!(error, SaveError::Path(PathError::OutsideRoot { .. })),
            "{requested:?}: {error}"
        );
    }
    assert_eq!(fs::read(&outside).unwrap(), b"elsewhere\n");
}

#[test]
fn a_directory_is_not_a_document() {
    let fixture = fixture();
    let dir = fixture.root.join("folder");
    fs::create_dir(&dir).unwrap();
    let expected = FileVersion::of_contents(b"", None);

    let error = save_file(&fixture.guard, &dir, b"x", &expected, true).unwrap_err();
    assert!(matches!(error, SaveError::NotRegularFile(_)), "{error}");
}

#[test]
fn saves_over_the_two_mib_limit_are_refused_and_the_limit_itself_is_allowed() {
    let fixture = fixture();
    assert_eq!(SAVE_SIZE_LIMIT, PREVIEW_SIZE_LIMIT);
    let file = fixture.root.join("big.txt");
    fs::write(&file, "small\n").unwrap();
    let expected = version_of(&file);

    let too_big = vec![b'x'; (PREVIEW_SIZE_LIMIT + 1) as usize];
    let error = save_file(&fixture.guard, &file, &too_big, &expected, false).unwrap_err();
    match error {
        SaveError::TooLarge { size, limit } => {
            assert_eq!(size, PREVIEW_SIZE_LIMIT + 1);
            assert_eq!(limit, PREVIEW_SIZE_LIMIT);
        }
        other => panic!("expected TooLarge, got {other}"),
    }
    assert_eq!(fs::read(&file).unwrap(), b"small\n", "nothing was written");
    assert_eq!(leftovers(&fixture.root), vec!["big.txt".to_owned()]);

    let at_limit = vec![b'y'; PREVIEW_SIZE_LIMIT as usize];
    save_file(&fixture.guard, &file, &at_limit, &expected, false).unwrap();
    assert_eq!(fs::metadata(&file).unwrap().len(), PREVIEW_SIZE_LIMIT);
}

#[test]
fn the_version_check_detects_a_change_in_size() {
    let fixture = fixture();
    let file = fixture.root.join("a.txt");
    fs::write(&file, "one\n").unwrap();
    let expected = version_of(&file);
    fs::write(&file, "one and more\n").unwrap();

    assert_eq!(expected.check(&file), DiskState::Changed);
    let error = save_file(&fixture.guard, &file, b"mine\n", &expected, false).unwrap_err();
    assert!(
        matches!(error, SaveError::Conflict(DiskState::Changed)),
        "{error}"
    );
    assert_eq!(fs::read(&file).unwrap(), b"one and more\n");
}

#[test]
fn the_version_check_detects_a_same_size_change_with_the_same_modification_time() {
    let fixture = fixture();
    let file = fixture.root.join("same.txt");
    fs::write(&file, "aaaa\n").unwrap();
    let expected = version_of(&file);
    let modified = fs::metadata(&file).unwrap().modified().unwrap();

    fs::write(&file, "bbbb\n").unwrap();
    let handle = fs::OpenOptions::new().write(true).open(&file).unwrap();
    handle.set_modified(modified).unwrap();
    drop(handle);
    let after = fs::metadata(&file).unwrap();
    assert_eq!(after.len(), expected.size());
    assert_eq!(after.modified().unwrap(), modified);

    assert_eq!(
        expected.check(&file),
        DiskState::Changed,
        "size and modification time match, the content hash does not"
    );
    let error = save_file(&fixture.guard, &file, b"mine\n", &expected, false).unwrap_err();
    assert!(matches!(error, SaveError::Conflict(_)), "{error}");
    assert_eq!(fs::read(&file).unwrap(), b"bbbb\n");
}

#[test]
fn touching_a_file_without_changing_its_content_is_not_a_change() {
    let fixture = fixture();
    let file = fixture.root.join("touched.txt");
    fs::write(&file, "same\n").unwrap();
    let expected = version_of(&file);

    let handle = fs::OpenOptions::new().write(true).open(&file).unwrap();
    handle
        .set_modified(SystemTime::now() + Duration::from_secs(3600))
        .unwrap();
    drop(handle);

    assert_eq!(
        expected.check(&file),
        DiskState::Unchanged,
        "same bytes: overwriting loses nothing, so a touch is not a conflict"
    );
}

#[test]
fn an_unchanged_file_matches_its_version_and_a_deleted_file_is_missing() {
    let fixture = fixture();
    let file = fixture.root.join("stable.txt");
    fs::write(&file, "stable\n").unwrap();
    let expected = version_of(&file);
    assert_eq!(expected.check(&file), DiskState::Unchanged);

    fs::remove_file(&file).unwrap();
    assert_eq!(expected.check(&file), DiskState::Missing);
}

#[test]
fn overwriting_after_a_conflict_writes_the_document() {
    let fixture = fixture();
    let file = fixture.root.join("conflict.txt");
    fs::write(&file, "v1\n").unwrap();
    let expected = version_of(&file);
    fs::write(&file, "v2 from another program\n").unwrap();

    save_file(&fixture.guard, &file, b"v3 mine\n", &expected, false).unwrap_err();
    let saved = save_file(&fixture.guard, &file, b"v3 mine\n", &expected, true).unwrap();

    assert_eq!(fs::read(&file).unwrap(), b"v3 mine\n");
    assert_eq!(saved.version.check(&file), DiskState::Unchanged);
}

#[test]
fn a_deleted_file_is_recreated_when_its_folder_exists() {
    let fixture = fixture();
    let dir = fixture.root.join("src");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("gone.rs");
    fs::write(&file, "fn old() {}\n").unwrap();
    let expected = version_of(&file);
    fs::remove_file(&file).unwrap();

    let saved = save_file(&fixture.guard, &file, b"fn kept() {}\n", &expected, false).unwrap();

    assert!(saved.recreated);
    assert_eq!(fs::read(&file).unwrap(), b"fn kept() {}\n");
    assert_eq!(saved.version.check(&file), DiskState::Unchanged);
}

#[test]
fn a_deleted_folder_is_not_recreated() {
    let fixture = fixture();
    let dir = fixture.root.join("gone-dir");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("file.txt");
    fs::write(&file, "x\n").unwrap();
    let expected = version_of(&file);
    fs::remove_dir_all(&dir).unwrap();

    let error = save_file(&fixture.guard, &file, b"y\n", &expected, false).unwrap_err();

    assert!(matches!(error, SaveError::FolderMissing(_)), "{error}");
    assert!(!dir.exists(), "no folder was created");
}

#[test]
fn a_retained_document_saves_under_the_guard_of_the_root_that_owned_it() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let old_root = base.join("a");
    let new_root = base.join("b");
    fs::create_dir_all(&old_root).unwrap();
    fs::create_dir_all(&new_root).unwrap();
    let kept = old_root.join("kept.txt");
    fs::write(&kept, "original\n").unwrap();
    let other = new_root.join("other.txt");
    fs::write(&other, "other\n").unwrap();
    let expected = version_of(&kept);

    // The explorer moved to /b, the document still belongs to /a.
    let owning = FileSaver::new(PathGuard::new(&old_root).unwrap(), RootGeneration::new(1));
    owning
        .save_for(
            &kept,
            b"saved to a\n",
            &expected,
            false,
            RootGeneration::new(1),
        )
        .unwrap();
    assert_eq!(fs::read(&kept).unwrap(), b"saved to a\n");
    assert!(!new_root.join("kept.txt").exists(), "nothing under /b");
    assert_eq!(fs::read(&other).unwrap(), b"other\n");

    // The owning guard refuses any other file of the new root.
    let error = owning
        .save_for(
            &other,
            b"hijacked\n",
            &FileVersion::of_contents(b"other\n", None),
            true,
            RootGeneration::new(1),
        )
        .expect_err("the old root's guard does not reach the new root");
    assert!(
        matches!(error, SaveError::Path(PathError::OutsideRoot { .. })),
        "{error}"
    );
    assert_eq!(fs::read(&other).unwrap(), b"other\n");
}

#[test]
fn a_save_from_an_older_root_generation_is_rejected_before_any_write() {
    let fixture = fixture();
    let file = fixture.root.join("g.txt");
    fs::write(&file, "g\n").unwrap();
    let expected = version_of(&file);
    let saver = FileSaver::new(fixture.guard.clone(), RootGeneration::new(3));

    let error = saver
        .save_for(&file, b"stale\n", &expected, false, RootGeneration::new(2))
        .expect_err("stale");

    assert!(matches!(error, SaveError::Stale(_)), "{error}");
    assert_eq!(fs::read(&file).unwrap(), b"g\n");
}

#[test]
fn save_messages_are_plain_and_name_the_reason() {
    let too_large = SaveError::TooLarge {
        size: PREVIEW_SIZE_LIMIT + 5,
        limit: PREVIEW_SIZE_LIMIT,
    };
    let message = too_large.to_string();
    assert!(message.contains("2 MiB"), "{message}");
    assert!(
        message.contains(&(PREVIEW_SIZE_LIMIT + 5).to_string()),
        "{message}"
    );
    assert!(SaveError::Conflict(DiskState::Changed)
        .to_string()
        .contains("changed on disk"));
}

#[test]
fn byte_exact_round_trip_through_the_loader_the_document_and_save() {
    use made_explorer::document::Document;
    use made_explorer::preview::PreviewLoader;

    let fixture = fixture();
    let loader = PreviewLoader::from_guard(fixture.guard.clone(), RootGeneration::INITIAL);
    let samples: [(&str, &[u8]); 6] = [
        ("bom.txt", "\u{feff}with a mark\nsecond\n".as_bytes()),
        ("crlf.txt", b"one\r\ntwo\r\nthree\r\n"),
        ("mixed.txt", b"one\r\ntwo\nthree\r\nfour\n"),
        ("tabs.txt", b"\tindented\n  trailing   \n\t\t\n"),
        ("no-final.txt", b"no final newline\r\nat all"),
        ("all.txt", "\u{feff}\tevery\r\nthing  \nat once".as_bytes()),
    ];

    for (name, bytes) in samples {
        let file = fixture.root.join(name);
        fs::write(&file, bytes).unwrap();

        // Open and save without edits: the file is byte-identical.
        let preview = loader.load(&file);
        let mut document = Document::parse(preview.text().expect("text"));
        let version = preview.version().unwrap().clone();
        let saved =
            save_file(&fixture.guard, &file, &document.to_bytes(), &version, false).unwrap();
        assert_eq!(fs::read(&file).unwrap(), bytes, "{name}: unedited save");
        document.mark_saved();

        // Change one line in the middle and save: only that line differs.
        let text = document.text_mut();
        let middle = text.find("\n").map_or(0, |index| index + 1);
        text.insert_str(middle, "EDIT ");
        save_file(
            &fixture.guard,
            &file,
            &document.to_bytes(),
            &saved.version,
            false,
        )
        .unwrap();
        let written = fs::read(&file).unwrap();
        let expected = String::from_utf8_lossy(bytes).into_owned();
        let at = expected.find('\n').map_or(0, |index| index + 1);
        let mut expected = expected;
        expected.insert_str(at, "EDIT ");
        assert_eq!(written, expected.as_bytes(), "{name}: edited save");
    }
}

#[cfg(unix)]
#[test]
fn a_private_file_is_never_readable_by_others_while_it_is_being_saved() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let fixture = fixture();
    let file = fixture.root.join("secret.txt");
    fs::write(&file, "private\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let expected = version_of(&file);
    let contents = vec![b'x'; (SAVE_SIZE_LIMIT - 1) as usize];

    let stop = Arc::new(AtomicBool::new(false));
    let exposed = Arc::new(AtomicBool::new(false));
    let watcher = {
        let (stop, exposed, root) = (stop.clone(), exposed.clone(), fixture.root.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                for entry in fs::read_dir(&root).unwrap().flatten() {
                    if entry.file_name().to_string_lossy().ends_with(".tmp") {
                        if let Ok(metadata) = entry.metadata() {
                            if metadata.permissions().mode() & 0o077 != 0 {
                                exposed.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                }
            }
        })
    };
    let mut expected = expected;
    for _ in 0..5 {
        expected = save_file(&fixture.guard, &file, &contents, &expected, false)
            .unwrap()
            .version;
    }
    stop.store(true, Ordering::Relaxed);
    watcher.join().unwrap();

    assert!(
        !exposed.load(Ordering::Relaxed),
        "the temporary file was readable by others while it held the content"
    );
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

/// A group of the current user other than `current`, when there is one.
#[cfg(unix)]
fn another_group_of_the_user(current: u32) -> Option<u32> {
    let output = std::process::Command::new("id").arg("-G").output().ok()?;
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .filter_map(|group| group.parse::<u32>().ok())
        .find(|group| *group != current)
}

#[cfg(unix)]
#[test]
fn the_group_of_the_file_is_kept() {
    use std::os::unix::fs::MetadataExt;

    let fixture = fixture();
    let file = fixture.root.join("shared.txt");
    fs::write(&file, "old\n").unwrap();
    let Some(group) = another_group_of_the_user(fs::metadata(&file).unwrap().gid()) else {
        eprintln!("skipped: the user belongs to a single group");
        return;
    };
    let changed = std::process::Command::new("chgrp")
        .arg(group.to_string())
        .arg(&file)
        .status();
    if !changed.is_ok_and(|status| status.success()) || fs::metadata(&file).unwrap().gid() != group
    {
        eprintln!("skipped: chgrp is not available");
        return;
    }
    let expected = version_of(&file);

    save_file(&fixture.guard, &file, b"new\n", &expected, false).unwrap();

    assert_eq!(fs::metadata(&file).unwrap().gid(), group);
}

#[test]
fn a_file_with_a_very_long_name_is_saved() {
    let fixture = fixture();
    let name = format!("{}.txt", "n".repeat(250));
    let file = fixture.root.join(&name);
    if fs::write(&file, "old\n").is_err() {
        eprintln!("skipped: the filesystem does not allow a 254-byte name");
        return;
    }
    let expected = version_of(&file);

    save_file(&fixture.guard, &file, b"new\n", &expected, false).unwrap();

    assert_eq!(fs::read(&file).unwrap(), b"new\n");
    assert_eq!(leftovers(&fixture.root), vec![name]);
}

#[test]
fn a_file_with_a_very_long_name_is_recreated_after_it_was_deleted() {
    let fixture = fixture();
    let name = format!("{}.txt", "n".repeat(250));
    let file = fixture.root.join(&name);
    if fs::write(&file, "old\n").is_err() {
        eprintln!("skipped: the filesystem does not allow a 254-byte name");
        return;
    }
    let expected = version_of(&file);
    fs::remove_file(&file).unwrap();

    let saved = save_file(&fixture.guard, &file, b"new\n", &expected, false).unwrap();

    assert!(saved.recreated);
    assert_eq!(fs::read(&file).unwrap(), b"new\n");
}
