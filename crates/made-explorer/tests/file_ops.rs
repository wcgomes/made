//! `Explorer File Operations` scenarios that are reachable without a UI
//! (explorer-editing-and-git-actions, C1.1).

use std::fs;
#[cfg(unix)]
use std::io;
use std::path::{Path, PathBuf};

use made_explorer::file_ops::{
    validate_name, FileOpDone, FileOpError, FileOps, NameError, NameRules,
};
use made_explorer::paths::PathGuard;
use made_explorer::root_switch::{GenerationGate, RootGeneration};
use made_explorer::tree::EntryKind;

const GENERATION: RootGeneration = RootGeneration::new(3);

/// A canonical, empty workspace root inside a temp directory.
struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    outside: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("root");
        let outside = base.join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        Self {
            _temp: temp,
            root,
            outside,
        }
    }

    fn ops(&self) -> FileOps {
        ops_for(&self.root, NameRules::Posix)
    }
}

fn ops_for(root: &Path, rules: NameRules) -> FileOps {
    FileOps::new(PathGuard::new(root).unwrap(), GENERATION, rules)
}

/// Sorted names directly inside `dir`.
fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Recursive snapshot of names and file contents, to prove a failure changed
/// nothing.
fn snapshot(dir: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, Option<Vec<u8>>)>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                out.push((path.clone(), None));
                walk(&path, out);
            } else if meta.is_file() {
                out.push((path.clone(), Some(fs::read(&path).unwrap())));
            } else {
                out.push((path, None));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    out
}

fn done(outcome: made_explorer::file_ops::FileOpOutcome) -> FileOpDone {
    assert_eq!(outcome.generation, GENERATION);
    outcome.result.expect("operation should succeed")
}

fn refused(outcome: made_explorer::file_ops::FileOpOutcome) -> FileOpError {
    assert_eq!(outcome.generation, GENERATION);
    outcome.result.expect_err("operation should be refused")
}

/// Whether the filesystem holding `dir` treats names that differ only by case
/// as the same name.
fn is_case_insensitive(dir: &Path) -> bool {
    let probe = dir.join("CaseProbe.tmp");
    fs::write(&probe, b"").unwrap();
    let insensitive = fs::symlink_metadata(dir.join("caseprobe.tmp")).is_ok();
    fs::remove_file(&probe).unwrap();
    insensitive
}

// ---------------------------------------------------------------------------
// Name validation
// ---------------------------------------------------------------------------

#[test]
fn names_that_are_not_one_component_are_refused_on_every_filesystem() {
    for rules in [NameRules::Posix, NameRules::Windows] {
        assert_eq!(validate_name("", rules), Err(NameError::Empty));
        assert_eq!(validate_name(".", rules), Err(NameError::DotOrDotDot));
        assert_eq!(validate_name("..", rules), Err(NameError::DotOrDotDot));
        assert_eq!(validate_name("a/b", rules), Err(NameError::Separator));
        assert_eq!(validate_name("../escape", rules), Err(NameError::Separator));
        assert_eq!(validate_name("/abs", rules), Err(NameError::Separator));
        assert_eq!(validate_name("a\0b", rules), Err(NameError::Nul));
        assert_eq!(validate_name("notes.md", rules), Ok(()));
        assert_eq!(validate_name("Readme (copy).md", rules), Ok(()));
        assert_eq!(validate_name(".hidden", rules), Ok(()));
        assert_eq!(validate_name("...", NameRules::Posix), Ok(()));
    }
}

#[test]
fn windows_rules_are_tested_here_and_not_applied_to_posix_filesystems() {
    let windows_only = [
        "CON",
        "con",
        "Prn",
        "AUX",
        "NUL",
        "COM1",
        "com9",
        "LPT1",
        "lpt9",
        "CON.txt",
        "nul.tar.gz",
        "COM1 .txt",
        "CONIN$",
        "CONOUT$",
        "COM\u{b9}",
        "a:b",
        "a<b",
        "a>b",
        "a\"b",
        "a|b",
        "a?b",
        "a*b",
        "a\\b",
        "tab\there",
        "ctl\u{1f}",
        "name.",
        "name ",
        "name. .",
    ];
    for name in windows_only {
        assert!(
            validate_name(name, NameRules::Windows).is_err(),
            "{name:?} must be refused on a Windows filesystem"
        );
        assert_eq!(
            validate_name(name, NameRules::Posix),
            Ok(()),
            "{name:?} must stay valid on a POSIX filesystem"
        );
    }

    for name in [
        "CONSOLE",
        "COM10",
        "COM",
        "LPT",
        "console.txt",
        "a b",
        ".git",
        "x.y",
    ] {
        assert_eq!(
            validate_name(name, NameRules::Windows),
            Ok(()),
            "{name:?} is a valid Windows name"
        );
    }

    assert_eq!(
        validate_name("CON", NameRules::Windows),
        Err(NameError::ReservedDeviceName)
    );
    assert_eq!(
        validate_name("a:b", NameRules::Windows),
        Err(NameError::InvalidCharacter(':'))
    );
    assert_eq!(
        validate_name("name.", NameRules::Windows),
        Err(NameError::TrailingDotOrSpace)
    );
}

#[test]
fn invalid_names_write_nothing_for_create_and_rename() {
    let fx = Fixture::new();
    fs::create_dir(fx.root.join("folder")).unwrap();
    fs::write(fx.root.join("existing.txt"), "keep").unwrap();
    let before_root = snapshot(&fx.root);
    let before_outside = snapshot(&fx.outside);
    let ops = fx.ops();

    for name in ["", ".", "..", "a/b", "../escape", "a\0b"] {
        assert!(
            matches!(
                refused(ops.create_file(&fx.root.join("folder"), name)),
                FileOpError::InvalidName(_)
            ),
            "create file {name:?}"
        );
        assert!(
            matches!(
                refused(ops.create_folder(&fx.root.join("folder"), name)),
                FileOpError::InvalidName(_)
            ),
            "create folder {name:?}"
        );
        assert!(
            matches!(
                refused(ops.rename(&fx.root.join("existing.txt"), name)),
                FileOpError::InvalidName(_)
            ),
            "rename to {name:?}"
        );
    }

    assert_eq!(snapshot(&fx.root), before_root, "nothing inside the root");
    assert_eq!(snapshot(&fx.outside), before_outside, "nothing outside");
    assert!(!fx.root.parent().unwrap().join("escape").exists());
}

#[test]
fn windows_names_are_refused_before_anything_is_written() {
    let fx = Fixture::new();
    fs::write(fx.root.join("existing.txt"), "keep").unwrap();
    let before = snapshot(&fx.root);
    let ops = ops_for(&fx.root, NameRules::Windows);

    for name in ["CON", "a:b", "name."] {
        assert!(matches!(
            refused(ops.create_file(&fx.root, name)),
            FileOpError::InvalidName(_)
        ));
        assert!(matches!(
            refused(ops.create_folder(&fx.root, name)),
            FileOpError::InvalidName(_)
        ));
        assert!(matches!(
            refused(ops.rename(&fx.root.join("existing.txt"), name)),
            FileOpError::InvalidName(_)
        ));
    }
    assert_eq!(snapshot(&fx.root), before);

    // The same names are legal on a POSIX root; on Windows this one is a stream
    // of another file.
    #[cfg(unix)]
    {
        let posix = fx.ops();
        done(posix.create_file(&fx.root, "a:b"));
        assert!(fx.root.join("a:b").is_file());
    }
}

// ---------------------------------------------------------------------------
// Create
// ---------------------------------------------------------------------------

#[test]
fn create_file_and_folder_land_in_the_requested_folder() {
    let fx = Fixture::new();
    fs::create_dir(fx.root.join("sub")).unwrap();
    let ops = fx.ops();

    let created = done(ops.create_file(&fx.root.join("sub"), "notes.md"));
    assert_eq!(
        created,
        FileOpDone::Created {
            path: fx.root.join("sub").join("notes.md"),
            kind: EntryKind::File,
        }
    );
    assert_eq!(fs::read(fx.root.join("sub/notes.md")).unwrap(), b"");

    let created = done(ops.create_folder(&fx.root, "assets"));
    assert_eq!(
        created,
        FileOpDone::Created {
            path: fx.root.join("assets"),
            kind: EntryKind::Directory,
        }
    );
    assert!(fx.root.join("assets").is_dir());
    assert_eq!(listing(&fx.root), vec!["assets", "sub"]);
}

#[test]
fn create_in_a_missing_or_non_folder_parent_is_refused() {
    let fx = Fixture::new();
    fs::write(fx.root.join("file.txt"), "x").unwrap();
    let ops = fx.ops();

    assert!(matches!(
        refused(ops.create_file(&fx.root.join("missing"), "a.txt")),
        FileOpError::SourceMissing { .. }
    ));
    assert!(matches!(
        refused(ops.create_file(&fx.root.join("file.txt"), "a.txt")),
        FileOpError::NotAFolder { .. }
    ));
    assert_eq!(listing(&fx.root), vec!["file.txt"]);
}

// ---------------------------------------------------------------------------
// Collisions: no overwrite, no merge
// ---------------------------------------------------------------------------

#[test]
fn collisions_are_refused_without_overwrite_or_merge() {
    let fx = Fixture::new();
    fs::write(fx.root.join("Readme.md"), "original").unwrap();
    fs::create_dir(fx.root.join("docs")).unwrap();
    fs::write(fx.root.join("docs/inner.md"), "inner").unwrap();
    fs::create_dir(fx.root.join("target")).unwrap();
    fs::write(fx.root.join("target/Readme.md"), "in target").unwrap();
    let before = snapshot(&fx.root);
    let ops = fx.ops();

    // Create over a file and over a folder name.
    assert!(matches!(
        refused(ops.create_file(&fx.root, "Readme.md")),
        FileOpError::NameTaken { .. }
    ));
    assert!(matches!(
        refused(ops.create_folder(&fx.root, "Readme.md")),
        FileOpError::NameTaken { .. }
    ));
    assert!(matches!(
        refused(ops.create_folder(&fx.root, "docs")),
        FileOpError::NameTaken { .. }
    ));
    // Rename a folder onto a file name, and a file onto a folder name.
    assert!(matches!(
        refused(ops.rename(&fx.root.join("docs"), "Readme.md")),
        FileOpError::NameTaken { .. }
    ));
    assert!(matches!(
        refused(ops.rename(&fx.root.join("Readme.md"), "docs")),
        FileOpError::NameTaken { .. }
    ));
    // Move another Readme.md into the folder that already has one, and a folder
    // onto an existing empty-looking folder name (no merge).
    assert!(matches!(
        refused(ops.move_entry(&fx.root.join("Readme.md"), &fx.root.join("target"))),
        FileOpError::NameTaken { .. }
    ));

    assert_eq!(snapshot(&fx.root), before, "no entry overwritten or merged");
}

#[test]
fn moving_a_folder_never_merges_into_a_same_named_folder() {
    let fx = Fixture::new();
    fs::create_dir_all(fx.root.join("a/same")).unwrap();
    fs::write(fx.root.join("a/same/one.txt"), "one").unwrap();
    fs::create_dir_all(fx.root.join("b/same")).unwrap();
    fs::write(fx.root.join("b/same/two.txt"), "two").unwrap();
    let before = snapshot(&fx.root);

    let error = refused(
        fx.ops()
            .move_entry(&fx.root.join("a/same"), &fx.root.join("b")),
    );
    assert!(matches!(error, FileOpError::NameTaken { .. }));
    assert_eq!(snapshot(&fx.root), before);
}

#[test]
fn case_differing_names_collide_exactly_when_the_filesystem_folds_case() {
    let fx = Fixture::new();
    let insensitive = is_case_insensitive(&fx.root);
    fs::write(fx.root.join("Readme.md"), "original").unwrap();
    fs::create_dir(fx.root.join("docs")).unwrap();
    let ops = fx.ops();

    let create = ops.create_file(&fx.root, "README.md");
    let rename = ops.rename(&fx.root.join("docs"), "README.MD");
    if insensitive {
        assert!(matches!(refused(create), FileOpError::NameTaken { .. }));
        assert!(matches!(refused(rename), FileOpError::NameTaken { .. }));
        assert_eq!(listing(&fx.root), vec!["Readme.md", "docs"]);
        assert_eq!(fs::read(fx.root.join("Readme.md")).unwrap(), b"original");
    } else {
        // Case-sensitive: each is a different name and is allowed.
        done(create);
        done(rename);
        assert_eq!(
            listing(&fx.root),
            vec!["README.MD", "README.md", "Readme.md"]
        );
        assert!(fx.root.join("README.MD").is_dir());
        assert_eq!(fs::read(fx.root.join("README.md")).unwrap(), b"");
        assert_eq!(fs::read(fx.root.join("Readme.md")).unwrap(), b"original");
    }
}

#[test]
fn case_only_collision_with_a_different_entry_is_refused_on_a_case_sensitive_fs_only_when_exact() {
    // `a` -> `A` while a different entry `A` exists is a plain collision on
    // every filesystem.
    let fx = Fixture::new();
    if is_case_insensitive(&fx.root) {
        // Two entries differing only by case cannot coexist here.
        return;
    }
    fs::write(fx.root.join("a"), "lower").unwrap();
    fs::write(fx.root.join("A"), "upper").unwrap();
    let error = refused(fx.ops().rename(&fx.root.join("a"), "A"));
    assert!(matches!(error, FileOpError::NameTaken { .. }));
    assert_eq!(fs::read(fx.root.join("a")).unwrap(), b"lower");
    assert_eq!(fs::read(fx.root.join("A")).unwrap(), b"upper");
}

#[test]
fn case_only_rename_succeeds_and_keeps_the_content() {
    let fx = Fixture::new();
    fs::write(fx.root.join("readme.md"), "content").unwrap();

    let result = done(fx.ops().rename(&fx.root.join("readme.md"), "README.md"));
    assert_eq!(
        result,
        FileOpDone::Moved {
            from: fx.root.join("readme.md"),
            to: fx.root.join("README.md"),
            kind: EntryKind::File,
        }
    );
    assert_eq!(listing(&fx.root), vec!["README.md"]);
    assert_eq!(fs::read(fx.root.join("README.md")).unwrap(), b"content");
}

#[test]
fn case_only_rename_of_a_folder_keeps_its_contents() {
    let fx = Fixture::new();
    fs::create_dir(fx.root.join("docs")).unwrap();
    fs::write(fx.root.join("docs/a.md"), "a").unwrap();

    done(fx.ops().rename(&fx.root.join("docs"), "Docs"));
    assert_eq!(listing(&fx.root), vec!["Docs"]);
    assert_eq!(fs::read(fx.root.join("Docs/a.md")).unwrap(), b"a");
}

#[test]
fn rename_to_the_same_name_changes_nothing() {
    let fx = Fixture::new();
    fs::write(fx.root.join("same.txt"), "x").unwrap();

    assert_eq!(
        done(fx.ops().rename(&fx.root.join("same.txt"), "same.txt")),
        FileOpDone::NoChange
    );
    assert_eq!(listing(&fx.root), vec!["same.txt"]);
}

// ---------------------------------------------------------------------------
// Rename and move
// ---------------------------------------------------------------------------

#[test]
fn rename_keeps_a_folder_and_its_contents() {
    let fx = Fixture::new();
    fs::create_dir_all(fx.root.join("src/nested")).unwrap();
    fs::write(fx.root.join("src/nested/lib.rs"), "fn main() {}").unwrap();

    let result = done(fx.ops().rename(&fx.root.join("src"), "source"));
    assert_eq!(
        result,
        FileOpDone::Moved {
            from: fx.root.join("src"),
            to: fx.root.join("source"),
            kind: EntryKind::Directory,
        }
    );
    assert!(!fx.root.join("src").exists());
    assert_eq!(
        fs::read(fx.root.join("source/nested/lib.rs")).unwrap(),
        b"fn main() {}"
    );
}

#[test]
fn move_places_an_entry_in_a_folder_and_in_the_root() {
    let fx = Fixture::new();
    fs::create_dir_all(fx.root.join("target/inner")).unwrap();
    fs::write(fx.root.join("file.txt"), "file").unwrap();
    fs::create_dir(fx.root.join("folder")).unwrap();
    fs::write(fx.root.join("folder/x.txt"), "x").unwrap();
    let ops = fx.ops();

    // A file into a folder.
    let moved = done(ops.move_entry(&fx.root.join("file.txt"), &fx.root.join("target")));
    assert_eq!(
        moved,
        FileOpDone::Moved {
            from: fx.root.join("file.txt"),
            to: fx.root.join("target/file.txt"),
            kind: EntryKind::File,
        }
    );
    // A folder into a folder.
    done(ops.move_entry(&fx.root.join("folder"), &fx.root.join("target/inner")));
    assert_eq!(
        fs::read(fx.root.join("target/inner/folder/x.txt")).unwrap(),
        b"x"
    );
    // An entry back to the root.
    let moved = done(ops.move_entry(&fx.root.join("target/file.txt"), &fx.root));
    assert_eq!(
        moved,
        FileOpDone::Moved {
            from: fx.root.join("target/file.txt"),
            to: fx.root.join("file.txt"),
            kind: EntryKind::File,
        }
    );
    assert_eq!(fs::read(fx.root.join("file.txt")).unwrap(), b"file");
}

#[test]
fn move_onto_the_current_folder_does_nothing() {
    let fx = Fixture::new();
    fs::create_dir_all(fx.root.join("a/b")).unwrap();
    fs::write(fx.root.join("a/file.txt"), "x").unwrap();
    let before = snapshot(&fx.root);
    let ops = fx.ops();

    assert_eq!(
        done(ops.move_entry(&fx.root.join("a/file.txt"), &fx.root.join("a"))),
        FileOpDone::NoChange
    );
    // `a/b` dropped onto its parent `a` changes nothing either.
    assert_eq!(
        done(ops.move_entry(&fx.root.join("a/b"), &fx.root.join("a"))),
        FileOpDone::NoChange
    );
    assert_eq!(snapshot(&fx.root), before);
}

#[test]
fn drop_onto_self_or_a_descendant_is_refused_and_changes_nothing() {
    let fx = Fixture::new();
    fs::create_dir_all(fx.root.join("a/b/c")).unwrap();
    fs::write(fx.root.join("a/b/c/deep.txt"), "deep").unwrap();
    let before = snapshot(&fx.root);
    let ops = fx.ops();

    for destination in ["a", "a/b", "a/b/c"] {
        let error = refused(ops.move_entry(&fx.root.join("a"), &fx.root.join(destination)));
        assert!(
            matches!(error, FileOpError::MoveIntoSelf),
            "move a into {destination}: {error:?}"
        );
    }
    // Dropping a/b onto itself and onto its own child.
    for destination in ["a/b", "a/b/c"] {
        let error = refused(ops.move_entry(&fx.root.join("a/b"), &fx.root.join(destination)));
        assert!(matches!(error, FileOpError::MoveIntoSelf), "{destination}");
    }
    // Dropping a/b onto a is the current folder: nothing to do.
    assert_eq!(
        done(ops.move_entry(&fx.root.join("a/b"), &fx.root.join("a"))),
        FileOpDone::NoChange
    );
    assert_eq!(snapshot(&fx.root), before);
}

#[test]
fn move_destination_must_be_a_folder() {
    let fx = Fixture::new();
    fs::write(fx.root.join("one.txt"), "1").unwrap();
    fs::write(fx.root.join("two.txt"), "2").unwrap();

    let error = refused(
        fx.ops()
            .move_entry(&fx.root.join("one.txt"), &fx.root.join("two.txt")),
    );
    assert!(matches!(error, FileOpError::NotAFolder { .. }));
    assert_eq!(fs::read(fx.root.join("two.txt")).unwrap(), b"2");
    assert_eq!(fs::read(fx.root.join("one.txt")).unwrap(), b"1");
}

#[test]
fn a_vanished_source_is_reported_and_nothing_changes() {
    let fx = Fixture::new();
    fs::create_dir(fx.root.join("target")).unwrap();
    let before = snapshot(&fx.root);
    let ops = fx.ops();

    assert!(matches!(
        refused(ops.rename(&fx.root.join("gone.txt"), "new.txt")),
        FileOpError::SourceMissing { .. }
    ));
    assert!(matches!(
        refused(ops.move_entry(&fx.root.join("gone.txt"), &fx.root.join("target"))),
        FileOpError::SourceMissing { .. }
    ));
    assert!(matches!(
        refused(ops.delete_with(&fx.root.join("gone.txt"), |_| Ok::<(), String>(()))),
        FileOpError::SourceMissing { .. }
    ));
    assert_eq!(snapshot(&fx.root), before);
}

/// The filesystem error mapping behind the cross-filesystem refusal: the move
/// must surface as its own refusal, never as a generic failure, and the module
/// must contain no copy fallback.
#[test]
fn a_rename_that_crosses_devices_maps_to_the_cross_filesystem_refusal() {
    let source =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/file_ops.rs")).unwrap();
    let shipped = source.split("#[cfg(test)]").next().unwrap();
    assert!(shipped.contains("ErrorKind::CrossesDevices"));
    for forbidden in ["fs::copy", "io::copy", "copy_dir", "remove_dir_all"] {
        assert!(
            !shipped.contains(forbidden),
            "file_ops must refuse cross-filesystem moves, not copy ({forbidden})"
        );
    }
}

// ---------------------------------------------------------------------------
// Cross-filesystem move against a real second filesystem
// ---------------------------------------------------------------------------

/// A second filesystem mounted inside the root, where the host lets an
/// unprivileged test create one (a disk image on macOS).
#[cfg(target_os = "macos")]
mod second_filesystem {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    pub struct Mounted {
        mount_point: PathBuf,
    }

    impl Mounted {
        /// Creates and attaches a throw-away disk image at `mount_point`.
        /// `hdiutil` occasionally fails when several images are created at
        /// once, so a failed attempt is retried before the caller skips.
        pub fn attach(image_dir: &Path, mount_point: &Path, case_sensitive: bool) -> Option<Self> {
            let mut last_error = String::new();
            for attempt in 0..5 {
                match Self::try_attach(image_dir, mount_point, case_sensitive, attempt) {
                    Ok(mounted) => return Some(mounted),
                    Err(error) => last_error = error,
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            eprintln!("hdiutil failed: {last_error}");
            None
        }

        fn try_attach(
            image_dir: &Path,
            mount_point: &Path,
            case_sensitive: bool,
            attempt: u32,
        ) -> Result<Self, String> {
            let image = image_dir.join(format!("second-{attempt}.dmg"));
            let filesystem = if case_sensitive {
                "Case-sensitive APFS"
            } else {
                "APFS"
            };
            let run = |command: &mut Command| -> Result<(), String> {
                let output = command.output().map_err(|error| error.to_string())?;
                if output.status.success() {
                    Ok(())
                } else {
                    Err(String::from_utf8_lossy(&output.stderr).into_owned())
                }
            };
            run(Command::new("hdiutil")
                .args(["create", "-size", "8m", "-fs", filesystem])
                .args(["-volname", "madetest"])
                .arg(&image))?;
            std::fs::create_dir_all(mount_point).map_err(|error| error.to_string())?;
            run(Command::new("hdiutil")
                .args(["attach", "-nobrowse", "-mountpoint"])
                .arg(mount_point)
                .arg(&image))?;
            Ok(Self {
                mount_point: mount_point.to_path_buf(),
            })
        }
    }

    impl Drop for Mounted {
        fn drop(&mut self) {
            let _ = Command::new("hdiutil")
                .args(["detach", "-force"])
                .arg(&self.mount_point)
                .output();
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn moving_onto_another_filesystem_is_refused_and_copies_nothing() {
    let fx = Fixture::new();
    let images = tempfile::tempdir().unwrap();
    let mount_point = fx.root.join("mnt");
    let Some(_mounted) = second_filesystem::Mounted::attach(images.path(), &mount_point, false)
    else {
        eprintln!("skipped: cannot attach a disk image on this host");
        return;
    };
    fs::write(fx.root.join("file.txt"), "payload").unwrap();
    fs::create_dir(fx.root.join("folder")).unwrap();
    fs::write(fx.root.join("folder/inner.txt"), "inner").unwrap();
    let ops = fx.ops();

    for entry in ["file.txt", "folder"] {
        let error = refused(ops.move_entry(&fx.root.join(entry), &mount_point));
        assert!(
            matches!(error, FileOpError::CrossesFilesystem),
            "{entry}: {error:?}"
        );
    }

    assert_eq!(fs::read(fx.root.join("file.txt")).unwrap(), b"payload");
    assert_eq!(
        fs::read(fx.root.join("folder/inner.txt")).unwrap(),
        b"inner"
    );
    let on_other_volume: Vec<_> = fs::read_dir(&mount_point)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name == "file.txt" || name == "folder")
        .collect();
    assert!(
        on_other_volume.is_empty(),
        "nothing was copied: {on_other_volume:?}"
    );
}

/// Case folding is a property of the filesystem, so the collision rules are
/// also exercised on a case-sensitive volume where the host default is not.
#[cfg(target_os = "macos")]
#[test]
fn collisions_follow_the_case_sensitivity_of_a_case_sensitive_volume() {
    let fx = Fixture::new();
    let images = tempfile::tempdir().unwrap();
    let mount_point = fx.root.join("cs");
    let Some(_mounted) = second_filesystem::Mounted::attach(images.path(), &mount_point, true)
    else {
        eprintln!("skipped: cannot attach a disk image on this host");
        return;
    };
    assert!(!is_case_insensitive(&mount_point));
    fs::write(mount_point.join("Readme.md"), "original").unwrap();
    let ops = fx.ops();

    // Exact name collides, a differently cased name does not.
    assert!(matches!(
        refused(ops.create_file(&mount_point, "Readme.md")),
        FileOpError::NameTaken { .. }
    ));
    done(ops.create_file(&mount_point, "README.md"));
    assert_eq!(listing(&mount_point), vec!["README.md", "Readme.md"]);
    // `a` -> `A` over an existing `A` is refused.
    fs::write(mount_point.join("a"), "lower").unwrap();
    fs::write(mount_point.join("A"), "upper").unwrap();
    assert!(matches!(
        refused(ops.rename(&mount_point.join("a"), "A")),
        FileOpError::NameTaken { .. }
    ));
    assert_eq!(fs::read(mount_point.join("A")).unwrap(), b"upper");
}

// ---------------------------------------------------------------------------
// Path guard
// ---------------------------------------------------------------------------

#[test]
fn paths_outside_the_root_are_refused() {
    let fx = Fixture::new();
    fs::write(fx.outside.join("secret.txt"), "secret").unwrap();
    fs::create_dir(fx.root.join("folder")).unwrap();
    let before_outside = snapshot(&fx.outside);
    let ops = fx.ops();

    assert!(matches!(
        refused(ops.create_file(&fx.outside, "planted.txt")),
        FileOpError::OutsideRoot { .. }
    ));
    assert!(matches!(
        refused(ops.rename(&fx.outside.join("secret.txt"), "taken.txt")),
        FileOpError::OutsideRoot { .. }
    ));
    assert!(matches!(
        refused(ops.move_entry(&fx.outside.join("secret.txt"), &fx.root.join("folder"))),
        FileOpError::OutsideRoot { .. }
    ));
    assert!(matches!(
        refused(ops.move_entry(
            &fx.root.join("folder"),
            &fx.root.join("folder/../../outside")
        )),
        FileOpError::OutsideRoot { .. }
    ));
    assert!(matches!(
        refused(ops.delete_with(&fx.outside.join("secret.txt"), |_| Ok::<(), String>(()))),
        FileOpError::OutsideRoot { .. }
    ));
    assert_eq!(snapshot(&fx.outside), before_outside);
}

#[test]
fn the_root_cannot_be_renamed_moved_or_deleted() {
    let fx = Fixture::new();
    fs::create_dir(fx.root.join("folder")).unwrap();
    let ops = fx.ops();
    let mut trashed = false;

    assert!(matches!(
        refused(ops.rename(&fx.root, "renamed")),
        FileOpError::RootNotOperable
    ));
    assert!(matches!(
        refused(ops.move_entry(&fx.root, &fx.root.join("folder"))),
        FileOpError::RootNotOperable
    ));
    assert!(matches!(
        refused(ops.delete_with(&fx.root, |_| {
            trashed = true;
            Ok::<(), String>(())
        })),
        FileOpError::RootNotOperable
    ));
    // The root spelled with a trailing dot component is still the root.
    assert!(matches!(
        refused(ops.rename(&fx.root.join("."), "renamed")),
        FileOpError::RootNotOperable
    ));
    assert!(!trashed, "the trash was never asked to remove the root");
    assert!(fx.root.join("folder").is_dir());
    assert!(!fx.root.with_file_name("renamed").exists());
}

#[cfg(unix)]
mod symlinks {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_symlinked_folder_that_leaves_the_root_is_refused_for_create_and_move() {
        let fx = Fixture::new();
        symlink(&fx.outside, fx.root.join("escape")).unwrap();
        fs::write(fx.root.join("file.txt"), "inside").unwrap();
        fs::create_dir(fx.root.join("folder")).unwrap();
        let before_root = snapshot(&fx.root);
        let before_outside = snapshot(&fx.outside);
        let ops = fx.ops();

        // Create in the symlinked folder.
        assert!(matches!(
            refused(ops.create_file(&fx.root.join("escape"), "planted.txt")),
            FileOpError::OutsideRoot { .. }
        ));
        assert!(matches!(
            refused(ops.create_folder(&fx.root.join("escape"), "planted")),
            FileOpError::OutsideRoot { .. }
        ));
        // Drag a file and a folder onto it.
        assert!(matches!(
            refused(ops.move_entry(&fx.root.join("file.txt"), &fx.root.join("escape"))),
            FileOpError::OutsideRoot { .. }
        ));
        assert!(matches!(
            refused(ops.move_entry(&fx.root.join("folder"), &fx.root.join("escape"))),
            FileOpError::OutsideRoot { .. }
        ));

        assert_eq!(snapshot(&fx.outside), before_outside, "nothing outside");
        assert_eq!(snapshot(&fx.root), before_root);
    }

    #[test]
    fn a_symlinked_ancestor_of_the_source_is_refused() {
        let fx = Fixture::new();
        fs::write(fx.outside.join("secret.txt"), "secret").unwrap();
        symlink(&fx.outside, fx.root.join("escape")).unwrap();
        fs::create_dir(fx.root.join("folder")).unwrap();
        let before_outside = snapshot(&fx.outside);
        let ops = fx.ops();
        let through_link = fx.root.join("escape/secret.txt");

        assert!(matches!(
            refused(ops.rename(&through_link, "renamed.txt")),
            FileOpError::OutsideRoot { .. }
        ));
        assert!(matches!(
            refused(ops.move_entry(&through_link, &fx.root.join("folder"))),
            FileOpError::OutsideRoot { .. }
        ));
        assert!(matches!(
            refused(ops.delete_with(&through_link, |_| Ok::<(), String>(()))),
            FileOpError::OutsideRoot { .. }
        ));
        assert_eq!(snapshot(&fx.outside), before_outside);
    }

    #[test]
    fn rename_move_and_delete_act_on_the_link_and_never_follow_it() {
        let fx = Fixture::new();
        fs::write(fx.outside.join("secret.txt"), "secret").unwrap();
        symlink(fx.outside.join("secret.txt"), fx.root.join("file-link")).unwrap();
        symlink(&fx.outside, fx.root.join("folder-link")).unwrap();
        fs::create_dir(fx.root.join("target")).unwrap();
        let before_outside = snapshot(&fx.outside);
        let ops = fx.ops();

        // Rename the file symlink.
        let renamed = done(ops.rename(&fx.root.join("file-link"), "renamed-link"));
        assert_eq!(
            renamed,
            FileOpDone::Moved {
                from: fx.root.join("file-link"),
                to: fx.root.join("renamed-link"),
                kind: EntryKind::Symlink,
            }
        );
        assert!(fs::symlink_metadata(fx.root.join("renamed-link"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read_link(fx.root.join("renamed-link")).unwrap(),
            fx.outside.join("secret.txt")
        );
        // Move a symlink to an outside folder into a folder: the link moves.
        done(ops.move_entry(&fx.root.join("folder-link"), &fx.root.join("target")));
        assert!(fs::symlink_metadata(fx.root.join("target/folder-link"))
            .unwrap()
            .file_type()
            .is_symlink());

        // Delete hands the trash the link itself, never the target.
        let mut seen: Option<PathBuf> = None;
        let deleted = done(ops.delete_with(&fx.root.join("renamed-link"), |path| {
            seen = Some(path.to_path_buf());
            fs::remove_file(path).map_err(|error| error.to_string())
        }));
        assert_eq!(
            seen.as_deref(),
            Some(fx.root.join("renamed-link").as_path())
        );
        assert_eq!(
            deleted,
            FileOpDone::Trashed {
                path: fx.root.join("renamed-link")
            }
        );
        assert!(!fx.root.join("renamed-link").exists());

        assert_eq!(
            snapshot(&fx.outside),
            before_outside,
            "the outside file and folder are untouched"
        );
        assert_eq!(fs::read(fx.outside.join("secret.txt")).unwrap(), b"secret");
    }

    #[test]
    fn a_symlink_to_a_folder_inside_the_root_creates_in_the_real_folder() {
        let fx = Fixture::new();
        fs::create_dir(fx.root.join("real")).unwrap();
        symlink(fx.root.join("real"), fx.root.join("alias")).unwrap();

        let created = done(fx.ops().create_file(&fx.root.join("alias"), "new.txt"));
        assert_eq!(
            created,
            FileOpDone::Created {
                path: fx.root.join("real/new.txt"),
                kind: EntryKind::File,
            }
        );
    }

    #[test]
    fn dropping_a_symlink_onto_itself_is_refused() {
        let fx = Fixture::new();
        fs::create_dir(fx.root.join("real")).unwrap();
        symlink(fx.root.join("real"), fx.root.join("alias")).unwrap();
        let before = snapshot(&fx.root);

        let error = refused(
            fx.ops()
                .move_entry(&fx.root.join("alias"), &fx.root.join("alias")),
        );
        assert!(matches!(error, FileOpError::MoveIntoSelf), "{error:?}");
        assert_eq!(snapshot(&fx.root), before);
    }

    /// A failed create must leave the disk unchanged and the tree usable.
    #[test]
    fn a_folder_without_write_permission_fails_and_leaves_the_disk_unchanged() {
        use std::os::unix::fs::PermissionsExt;

        let fx = Fixture::new();
        let locked = fx.root.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("keep.txt"), "keep").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        // Root (or a permissive filesystem) ignores the mode: nothing to test.
        let can_still_write = fs::write(locked.join("probe"), b"").is_ok();
        if can_still_write {
            let _ = fs::remove_file(locked.join("probe"));
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            eprintln!("skipped: permissions are not enforced for this user");
            return;
        }
        let before = snapshot(&fx.root);
        let ops = fx.ops();

        let error = refused(ops.create_file(&locked, "new.txt"));
        assert!(
            matches!(&error, FileOpError::Io { source, .. }
                if source.kind() == io::ErrorKind::PermissionDenied),
            "{error:?}"
        );
        assert!(matches!(
            refused(ops.create_folder(&locked, "dir")),
            FileOpError::Io { .. }
        ));
        assert!(matches!(
            refused(ops.rename(&locked.join("keep.txt"), "renamed.txt")),
            FileOpError::Io { .. }
        ));
        assert_eq!(snapshot(&fx.root), before);

        // The tree is still usable afterwards.
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        done(ops.create_file(&locked, "new.txt"));
    }
}

// ---------------------------------------------------------------------------
// Delete: guarded hand-off to the trash
// ---------------------------------------------------------------------------

#[test]
fn delete_hands_the_guarded_path_to_the_trash_and_reports_it() {
    let fx = Fixture::new();
    fs::create_dir_all(fx.root.join("folder/inner")).unwrap();
    fs::write(fx.root.join("folder/inner/a.txt"), "a").unwrap();
    fs::write(fx.root.join("file.txt"), "f").unwrap();
    // A stand-in trash that moves, never deletes, so restore is checkable.
    let bin = fx.outside.join("bin");
    fs::create_dir(&bin).unwrap();
    let ops = fx.ops();

    for entry in ["file.txt", "folder"] {
        let mut seen = None;
        let result = done(ops.delete_with(&fx.root.join(entry), |path| {
            seen = Some(path.to_path_buf());
            fs::rename(path, bin.join(path.file_name().unwrap()))
        }));
        assert_eq!(seen, Some(fx.root.join(entry)));
        assert_eq!(
            result,
            FileOpDone::Trashed {
                path: fx.root.join(entry)
            }
        );
    }
    assert!(listing(&fx.root).is_empty());
    assert_eq!(fs::read(bin.join("folder/inner/a.txt")).unwrap(), b"a");
}

#[test]
fn a_refused_trash_leaves_the_entry_in_place() {
    let fx = Fixture::new();
    fs::create_dir(fx.root.join("folder")).unwrap();
    fs::write(fx.root.join("folder/a.txt"), "a").unwrap();
    let before = snapshot(&fx.root);

    let error = refused(fx.ops().delete_with(&fx.root.join("folder"), |_| {
        Err("the trash is unavailable here")
    }));
    match error {
        FileOpError::Trash { reason } => assert_eq!(reason, "the trash is unavailable here"),
        other => panic!("expected a trash refusal, got {other:?}"),
    }
    assert_eq!(snapshot(&fx.root), before, "nothing removed");
}

// ---------------------------------------------------------------------------
// Generations and git
// ---------------------------------------------------------------------------

#[test]
fn results_are_tagged_and_a_stale_result_is_not_applied() {
    let fx = Fixture::new();
    let ops = fx.ops();
    assert_eq!(ops.generation(), GENERATION);

    let in_flight = ops.create_file(&fx.root, "late.txt");
    assert_eq!(in_flight.generation, GENERATION);

    // Shell follow switches the root while the operation was running.
    let mut gate = GenerationGate::new(GENERATION);
    gate.advance();
    let stale = in_flight.accept(gate).unwrap_err();
    assert_eq!(stale.received, GENERATION);
    assert_eq!(stale.expected, GENERATION.next());

    // The same result is accepted by a gate still on its generation.
    let current = ops.create_file(&fx.root, "current.txt");
    let applied = current
        .accept(GenerationGate::new(GENERATION))
        .expect("current generation")
        .expect("operation succeeded");
    assert!(matches!(applied, FileOpDone::Created { .. }));
}

#[test]
fn failures_are_tagged_with_the_generation_too() {
    let fx = Fixture::new();
    let failed = fx.ops().rename(&fx.root.join("missing"), "x");
    assert_eq!(failed.generation, GENERATION);
    assert!(failed.result.is_err());
    let mut gate = GenerationGate::new(GENERATION);
    gate.advance();
    assert!(failed.accept(gate).is_err());
}

#[test]
fn operations_never_invoke_git_or_touch_the_index() {
    let fx = Fixture::new();
    fs::create_dir_all(fx.root.join(".git")).unwrap();
    fs::write(fx.root.join(".git/index"), b"DIRC-index-bytes").unwrap();
    fs::write(fx.root.join("tracked.rs"), "fn main() {}").unwrap();
    fs::create_dir(fx.root.join("src")).unwrap();
    let ops = fx.ops();

    done(ops.rename(&fx.root.join("tracked.rs"), "renamed.rs"));
    done(ops.move_entry(&fx.root.join("renamed.rs"), &fx.root.join("src")));
    done(ops.create_file(&fx.root.join("src"), "new.rs"));

    assert_eq!(
        fs::read(fx.root.join(".git/index")).unwrap(),
        b"DIRC-index-bytes"
    );
    let source =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/file_ops.rs")).unwrap();
    let shipped = source.split("#[cfg(test)]").next().unwrap();
    for forbidden in ["std::process", "Command::new", "\"git\""] {
        assert!(
            !shipped.contains(forbidden),
            "file operations must not spawn processes ({forbidden})"
        );
    }
}
