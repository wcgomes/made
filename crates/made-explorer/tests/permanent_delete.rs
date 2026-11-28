//! Guarded permanent delete (explorer-editing-and-git-actions, C4.1): the
//! `Permanent deletion that fails partway`, `Symlinks are judged as the link`
//! (removal half), `Path guard rejects escapes` (delete half), `The root cannot
//! be renamed, moved or deleted` and `Stale results are not applied` scenarios
//! at the explorer layer.

use std::fs;
use std::path::{Path, PathBuf};

use made_explorer::file_ops::FileOpError;
use made_explorer::paths::PathGuard;
use made_explorer::permanent_delete::{
    PermanentDelete, PermanentDeleteError, PermanentDeleteOutcome, Removed,
};
use made_explorer::root_switch::{GenerationGate, RootGeneration};

const GENERATION: RootGeneration = RootGeneration::new(5);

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

    fn deleter(&self) -> PermanentDelete {
        PermanentDelete::new(PathGuard::new(&self.root).unwrap(), GENERATION)
    }
}

fn removed(outcome: PermanentDeleteOutcome) -> Removed {
    assert_eq!(outcome.generation, GENERATION);
    outcome.result.expect("the delete should succeed")
}

fn refused(outcome: PermanentDeleteOutcome) -> FileOpError {
    assert_eq!(outcome.generation, GENERATION);
    match outcome.result.expect_err("the delete should be refused") {
        PermanentDeleteError::Refused(error) => error,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// Names and contents of everything under `dir`, links as links.
fn snapshot(dir: &Path) -> Vec<(PathBuf, String)> {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                out.push((
                    path.clone(),
                    format!("-> {}", fs::read_link(&path).unwrap().display()),
                ));
            } else if meta.is_dir() {
                out.push((path.clone(), "dir".to_owned()));
                walk(&path, out);
            } else {
                out.push((path.clone(), fs::read_to_string(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    out
}

// ---------------------------------------------------------------------------
// Files, folders and links inside the root
// ---------------------------------------------------------------------------

#[test]
fn a_file_is_removed_for_good() {
    let fx = Fixture::new();
    fs::write(fx.root.join("a.txt"), "a").unwrap();
    fs::write(fx.root.join("b.txt"), "b").unwrap();

    let done = removed(fx.deleter().delete(&fx.root.join("a.txt")));

    assert_eq!(done.path, fx.root.join("a.txt"));
    assert_eq!(done.removed, 1);
    assert!(!fx.root.join("a.txt").exists());
    assert_eq!(fs::read_to_string(fx.root.join("b.txt")).unwrap(), "b");
}

#[test]
fn a_non_empty_folder_is_removed_with_all_its_contents() {
    let fx = Fixture::new();
    fs::create_dir_all(fx.root.join("folder/deep/deeper")).unwrap();
    fs::write(fx.root.join("folder/one.txt"), "1").unwrap();
    fs::write(fx.root.join("folder/deep/two.txt"), "2").unwrap();
    fs::write(fx.root.join("folder/deep/deeper/three.txt"), "3").unwrap();
    fs::create_dir(fx.root.join("empty")).unwrap();
    fs::write(fx.root.join("keep.txt"), "keep").unwrap();

    let done = removed(fx.deleter().delete(&fx.root.join("folder")));

    // Three files, three folders: the entry counts itself.
    assert_eq!(done.removed, 6);
    assert!(!fx.root.join("folder").exists());
    assert!(fx.root.join("empty").is_dir(), "a sibling is untouched");
    assert_eq!(
        fs::read_to_string(fx.root.join("keep.txt")).unwrap(),
        "keep"
    );
}

#[test]
fn an_empty_folder_is_removed() {
    let fx = Fixture::new();
    fs::create_dir(fx.root.join("empty")).unwrap();
    assert_eq!(
        removed(fx.deleter().delete(&fx.root.join("empty"))).removed,
        1
    );
    assert!(!fx.root.join("empty").exists());
}

#[test]
fn a_relative_path_is_resolved_under_the_root() {
    let fx = Fixture::new();
    fs::write(fx.root.join("a.txt"), "a").unwrap();
    removed(fx.deleter().delete(Path::new("a.txt")));
    assert!(!fx.root.join("a.txt").exists());
}

#[test]
fn a_missing_entry_is_a_refusal_that_changes_nothing() {
    let fx = Fixture::new();
    fs::write(fx.root.join("keep.txt"), "keep").unwrap();
    let before = snapshot(&fx.root);
    assert!(matches!(
        refused(fx.deleter().delete(&fx.root.join("gone.txt"))),
        FileOpError::SourceMissing { .. }
    ));
    assert_eq!(snapshot(&fx.root), before);
}

// ---------------------------------------------------------------------------
// Outside the root, and the root itself
// ---------------------------------------------------------------------------

#[test]
fn the_root_itself_is_refused() {
    let fx = Fixture::new();
    fs::write(fx.root.join("a.txt"), "a").unwrap();
    let before = snapshot(&fx.root);
    for target in [fx.root.clone(), fx.root.join("."), PathBuf::from(".")] {
        assert!(
            matches!(
                refused(fx.deleter().delete(&target)),
                FileOpError::RootNotOperable
            ),
            "{target:?}"
        );
    }
    assert!(fx.root.is_dir());
    assert_eq!(snapshot(&fx.root), before);
}

#[test]
fn a_path_outside_the_root_or_through_dotdot_is_refused() {
    let fx = Fixture::new();
    fs::write(fx.outside.join("secret.txt"), "secret").unwrap();
    let before = snapshot(&fx.outside);
    for target in [
        fx.outside.join("secret.txt"),
        fx.root.join("../outside/secret.txt"),
        fx.outside.clone(),
    ] {
        assert!(
            matches!(
                refused(fx.deleter().delete(&target)),
                FileOpError::OutsideRoot { .. }
            ),
            "{target:?}"
        );
    }
    assert_eq!(snapshot(&fx.outside), before);
}

// ---------------------------------------------------------------------------
// Symlinks are the link, never followed
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod symlinks {
    use super::*;
    use std::os::unix::fs::symlink;

    fn outside_tree(fx: &Fixture) {
        fs::create_dir_all(fx.outside.join("dir/sub")).unwrap();
        fs::write(fx.outside.join("dir/inner.txt"), "inner").unwrap();
        fs::write(fx.outside.join("dir/sub/deep.txt"), "deep").unwrap();
        fs::write(fx.outside.join("file.txt"), "outside file").unwrap();
    }

    #[test]
    fn a_top_level_symlink_is_removed_as_a_link_and_its_target_stays() {
        let fx = Fixture::new();
        outside_tree(&fx);
        symlink(fx.outside.join("file.txt"), fx.root.join("to-file")).unwrap();
        symlink(fx.outside.join("dir"), fx.root.join("to-dir")).unwrap();
        symlink(fx.outside.join("missing"), fx.root.join("dangling")).unwrap();
        let before = snapshot(&fx.outside);

        for name in ["to-file", "to-dir", "dangling"] {
            let done = removed(fx.deleter().delete(&fx.root.join(name)));
            assert_eq!(done.removed, 1, "{name}");
            assert!(
                fs::symlink_metadata(fx.root.join(name)).is_err(),
                "{name} is gone"
            );
        }
        assert_eq!(snapshot(&fx.outside), before, "the targets are untouched");
    }

    #[test]
    fn a_symlink_inside_a_deleted_folder_is_removed_as_a_link_and_never_followed() {
        let fx = Fixture::new();
        outside_tree(&fx);
        fs::create_dir_all(fx.root.join("folder/nested")).unwrap();
        fs::write(fx.root.join("folder/own.txt"), "own").unwrap();
        symlink(fx.outside.join("file.txt"), fx.root.join("folder/to-file")).unwrap();
        symlink(fx.outside.join("dir"), fx.root.join("folder/nested/to-dir")).unwrap();
        symlink(fx.outside.join("missing"), fx.root.join("folder/dangling")).unwrap();
        let before = snapshot(&fx.outside);

        let done = removed(fx.deleter().delete(&fx.root.join("folder")));

        // Two folders, one file and three links.
        assert_eq!(done.removed, 6);
        assert!(!fx.root.join("folder").exists());
        assert_eq!(
            snapshot(&fx.outside),
            before,
            "the outside file and folder, and what is inside them, remain"
        );
    }

    #[test]
    fn a_symlink_to_a_folder_inside_the_root_is_removed_without_touching_its_target() {
        let fx = Fixture::new();
        fs::create_dir_all(fx.root.join("real")).unwrap();
        fs::write(fx.root.join("real/keep.txt"), "keep").unwrap();
        symlink(fx.root.join("real"), fx.root.join("alias")).unwrap();

        removed(fx.deleter().delete(&fx.root.join("alias")));

        assert!(fs::symlink_metadata(fx.root.join("alias")).is_err());
        assert_eq!(
            fs::read_to_string(fx.root.join("real/keep.txt")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn a_symlinked_ancestor_that_leaves_the_root_is_refused() {
        let fx = Fixture::new();
        outside_tree(&fx);
        symlink(&fx.outside, fx.root.join("escape")).unwrap();
        let before = snapshot(&fx.outside);
        for target in [
            fx.root.join("escape/file.txt"),
            fx.root.join("escape/dir"),
            fx.root.join("escape/dir/inner.txt"),
        ] {
            assert!(
                matches!(
                    refused(fx.deleter().delete(&target)),
                    FileOpError::OutsideRoot { .. }
                ),
                "{target:?}"
            );
        }
        assert_eq!(snapshot(&fx.outside), before);
    }

    #[test]
    fn a_symlinked_root_ancestor_through_the_link_itself_is_the_link() {
        let fx = Fixture::new();
        outside_tree(&fx);
        symlink(&fx.outside, fx.root.join("escape")).unwrap();
        let before = snapshot(&fx.outside);

        // The link itself is an entry of the root: it goes, its target stays.
        removed(fx.deleter().delete(&fx.root.join("escape")));

        assert!(fs::symlink_metadata(fx.root.join("escape")).is_err());
        assert_eq!(snapshot(&fx.outside), before);
    }
}

// ---------------------------------------------------------------------------
// A partial failure leaves the rest and says so
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod partial {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A folder whose contents cannot be removed, and a guard that restores it
    /// so the temp directory can be cleaned up.
    struct Locked(PathBuf);

    impl Locked {
        fn new(dir: &Path) -> Self {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o500)).unwrap();
            Self(dir.to_path_buf())
        }
    }

    impl Drop for Locked {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
        }
    }

    /// Whether this process can remove files from a read-only folder (root).
    fn permissions_are_ignored() -> bool {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("probe");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("f"), "x").unwrap();
        let _locked = Locked::new(&dir);
        fs::remove_file(dir.join("f")).is_ok()
    }

    #[test]
    fn a_child_that_cannot_be_removed_leaves_the_rest_and_reports_that_part_remains() {
        if permissions_are_ignored() {
            return;
        }
        let fx = Fixture::new();
        fs::create_dir_all(fx.root.join("folder/locked")).unwrap();
        fs::write(fx.root.join("folder/a.txt"), "a").unwrap();
        fs::write(fx.root.join("folder/b.txt"), "b").unwrap();
        fs::write(fx.root.join("folder/locked/stuck.txt"), "stuck").unwrap();
        fs::create_dir(fx.root.join("folder/free")).unwrap();
        fs::write(fx.root.join("folder/free/c.txt"), "c").unwrap();
        let _locked = Locked::new(&fx.root.join("folder/locked"));

        let outcome = fx.deleter().delete(&fx.root.join("folder"));

        assert_eq!(outcome.generation, GENERATION);
        let PermanentDeleteError::Partial(partial) = outcome.result.expect_err("partial") else {
            panic!("expected a partial failure");
        };
        assert_eq!(partial.path, fx.root.join("folder"));
        assert_eq!(partial.removed, 4, "a, b, c and the free folder");
        assert!(!partial.failures.is_empty());
        assert_eq!(
            partial.failures[0].path,
            fx.root.join("folder/locked/stuck.txt")
        );
        assert_eq!(partial.more_failures, 0);
        assert!(
            partial.to_string().contains("remains"),
            "{partial} says part of the entry remains"
        );

        // What could go is gone, the rest stays where it was.
        assert!(!fx.root.join("folder/a.txt").exists());
        assert!(!fx.root.join("folder/b.txt").exists());
        assert!(!fx.root.join("folder/free").exists());
        assert_eq!(
            fs::read_to_string(fx.root.join("folder/locked/stuck.txt")).unwrap(),
            "stuck"
        );
    }

    #[test]
    fn an_entry_in_a_read_only_folder_is_a_refusal_with_nothing_removed() {
        if permissions_are_ignored() {
            return;
        }
        let fx = Fixture::new();
        fs::create_dir(fx.root.join("locked")).unwrap();
        fs::write(fx.root.join("locked/file.txt"), "kept").unwrap();
        let _locked = Locked::new(&fx.root.join("locked"));

        let outcome = fx.deleter().delete(&fx.root.join("locked/file.txt"));

        // Nothing was removed, so this is a plain failure with its reason,
        // not a partial deletion.
        match outcome.result.expect_err("fails") {
            PermanentDeleteError::Refused(FileOpError::Io { path, .. }) => {
                assert_eq!(path, fx.root.join("locked/file.txt"));
            }
            other => panic!("expected a plain failure, got {other:?}"),
        }
        assert_eq!(
            fs::read_to_string(fx.root.join("locked/file.txt")).unwrap(),
            "kept"
        );
    }

    #[test]
    fn the_failure_list_is_bounded() {
        if permissions_are_ignored() {
            return;
        }
        let fx = Fixture::new();
        fs::create_dir_all(fx.root.join("folder/locked")).unwrap();
        fs::write(fx.root.join("folder/free.txt"), "x").unwrap();
        for index in 0..40 {
            fs::write(fx.root.join(format!("folder/locked/f{index}")), "x").unwrap();
        }
        let _locked = Locked::new(&fx.root.join("folder/locked"));

        let PermanentDeleteError::Partial(partial) = fx
            .deleter()
            .delete(&fx.root.join("folder"))
            .result
            .expect_err("partial")
        else {
            panic!("expected a partial failure");
        };
        assert!(partial.failures.len() < 40, "the list is bounded");
        assert_eq!(partial.failures.len() + partial.more_failures, 40);
    }
}

// ---------------------------------------------------------------------------
// Generations and git
// ---------------------------------------------------------------------------

#[test]
fn results_are_tagged_and_a_stale_result_is_not_applied() {
    let fx = Fixture::new();
    fs::write(fx.root.join("late.txt"), "x").unwrap();
    let deleter = fx.deleter();
    assert_eq!(deleter.generation(), GENERATION);

    let in_flight = deleter.delete(&fx.root.join("late.txt"));
    assert_eq!(in_flight.generation, GENERATION);

    let mut gate = GenerationGate::new(GENERATION);
    gate.advance();
    let stale = in_flight.accept(gate).unwrap_err();
    assert_eq!(stale.received, GENERATION);
    assert_eq!(stale.expected, GENERATION.next());

    fs::write(fx.root.join("current.txt"), "x").unwrap();
    let current = deleter.delete(&fx.root.join("current.txt"));
    assert!(current
        .accept(GenerationGate::new(GENERATION))
        .expect("current generation")
        .is_ok());
}

#[test]
fn failures_are_tagged_with_the_generation_too() {
    let fx = Fixture::new();
    let failed = fx.deleter().delete(&fx.root.join("missing"));
    assert_eq!(failed.generation, GENERATION);
    let mut gate = GenerationGate::new(GENERATION);
    gate.advance();
    assert!(failed.accept(gate).is_err());
}

#[test]
fn deleting_never_invokes_git_or_touches_the_index() {
    let fx = Fixture::new();
    fs::create_dir_all(fx.root.join(".git")).unwrap();
    fs::write(fx.root.join(".git/index"), b"DIRC-index-bytes").unwrap();
    fs::create_dir(fx.root.join("src")).unwrap();
    fs::write(fx.root.join("src/lib.rs"), "fn main() {}").unwrap();

    removed(fx.deleter().delete(&fx.root.join("src")));

    assert_eq!(
        fs::read(fx.root.join(".git/index")).unwrap(),
        b"DIRC-index-bytes"
    );
    let source =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/permanent_delete.rs"))
            .unwrap();
    let shipped = source.split("#[cfg(test)]").next().unwrap();
    for forbidden in ["std::process", "Command::new", "\"git\""] {
        assert!(
            !shipped.contains(forbidden),
            "permanent deletion must not spawn processes ({forbidden})"
        );
    }
}
