//! Permanent delete with no usable trash, decided by what git can restore
//! (C5): the whole app asks git, with the hardened read-only reads, and shows
//! the ordinary or the permanent confirmation. The Trash is replaced by one
//! that reports itself unavailable, so the real one is never touched.

mod app_harness;
mod git_repo;
mod private_home;
mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::Key;
use made_app::app::WorkspaceId;
use made_app::explorer_file_ops::{DeleteStage, TrashFn};
use made_platform::trash::TrashError;

use app_harness::{isolated, AppHarness};
use git_repo::{git, repo, workspace};

impl AppHarness {
    fn workbench_mut(&mut self, id: WorkspaceId) -> &mut made_app::Workbench {
        self.model.workspace_mut(id).expect("workspace")
    }

    fn key(&mut self, key: Key, modifiers: eframe::egui::Modifiers) {
        for pressed in [true, false] {
            self.render_events(vec![eframe::egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            }]);
        }
    }

    fn focus(&mut self, id: eframe::egui::Id) {
        self.ctx.memory_mut(|memory| memory.request_focus(id));
        self.settle();
    }
}

fn unavailable_trash() -> TrashFn {
    Arc::new(|path: &Path| {
        Err(TrashError::Unavailable {
            path: path.to_path_buf(),
            reason: "no usable trash here".to_owned(),
        })
    })
}

/// A repository of tracked files and folders, with `*.log` ignored.
fn fixture(temp: &Path) -> PathBuf {
    repo(
        temp,
        &[
            (".gitignore", b"*.log\n"),
            ("clean.txt", b"clean\n"),
            ("folder/a.txt", b"a\n"),
            ("folder/b.txt", b"b\n"),
            ("folder/sub/c.txt", b"c\n"),
            ("other/x.txt", b"x\n"),
        ],
    )
}

/// The app on `root` with its explorer's trash replaced and its tree focused.
fn app_on(root: &Path) -> (AppHarness, WorkspaceId) {
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(root);
    app.wait_ready(id);
    app.workbench_mut(id)
        .explorer_mut()
        .expect("an explorer")
        .file_ops_mut()
        .set_trash(unavailable_trash());
    (app, id)
}

fn stage(app: &AppHarness, id: WorkspaceId) -> Option<DeleteStage> {
    app.explorer(id)
        .file_ops()
        .dialog()
        .map(made_app::explorer_file_ops::DeleteDialog::stage)
}

#[track_caller]
fn wait_for_stage(app: &mut AppHarness, id: WorkspaceId, wanted: DeleteStage) {
    app.pump_until(|app| stage(app, id) == Some(wanted));
    app.settle();
    // Longer than the delete action waits before it acts.
    for _ in 0..6 {
        app.time += 0.1;
        app.render();
    }
}

/// Select `path` with the keyboard and start its delete up to the first
/// confirmation that follows the unavailable Trash.
#[track_caller]
fn delete(app: &mut AppHarness, id: WorkspaceId, path: &Path) -> DeleteStage {
    let tree = app.explorer(id).tree_focus_id();
    app.focus(tree);
    app.key(Key::Home, eframe::egui::Modifiers::NONE);
    let mut found = false;
    for _ in 0..200 {
        if app.explorer(id).selected_path() == Some(path) {
            found = true;
            break;
        }
        app.key(Key::ArrowDown, eframe::egui::Modifiers::NONE);
    }
    assert!(found, "could not select {}", path.display());
    app.key(Key::Delete, eframe::egui::Modifiers::NONE);
    wait_for_stage(app, id, DeleteStage::Trash);
    // Move to Trash: the trash is found unavailable, nothing is removed.
    app.key(Key::Enter, eframe::egui::Modifiers::NONE);
    app.pump_until(|app| {
        matches!(
            stage(app, id),
            Some(DeleteStage::Ordinary | DeleteStage::Permanent)
        )
    });
    app.settle();
    assert!(
        path.symlink_metadata().is_ok(),
        "{} was removed before the confirmation",
        path.display()
    );
    stage(app, id).expect("a confirmation")
}

fn cancel(app: &mut AppHarness, id: WorkspaceId) {
    app.key(Key::Escape, eframe::egui::Modifiers::NONE);
    app.pump_until(|app| stage(app, id).is_none());
    app.settle();
}

fn words(app: &AppHarness, id: WorkspaceId) -> (String, Option<&'static str>) {
    let text = app
        .explorer(id)
        .file_ops()
        .dialog()
        .expect("a dialog")
        .text();
    (
        format!("{}\n{}", text.title, text.lines.join("\n")).to_lowercase(),
        text.confirm,
    )
}

#[test]
fn a_clean_tracked_file_needs_the_ordinary_confirmation_and_an_untracked_one_the_permanent() {
    if isolated(
        "a_clean_tracked_file_needs_the_ordinary_confirmation_and_an_untracked_one_the_permanent",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture(temp.path());
    fs::write(root.join("untracked.txt"), "u\n").unwrap();
    let (mut app, id) = app_on(&root);

    // Ordinary: no statement of permanence, no Trash.
    assert_eq!(
        delete(&mut app, id, &root.join("clean.txt")),
        DeleteStage::Ordinary
    );
    let (text, confirm) = words(&app, id);
    assert_eq!(confirm, Some("Delete"));
    assert!(
        !text.contains("permanent") && !text.contains("trash") && !text.contains("undone"),
        "{text}"
    );
    cancel(&mut app, id);
    assert!(root.join("clean.txt").is_file(), "Escape cancelled");

    // Permanent: says so, and offers Delete Permanently.
    assert_eq!(
        delete(&mut app, id, &root.join("untracked.txt")),
        DeleteStage::Permanent
    );
    let (text, confirm) = words(&app, id);
    assert_eq!(confirm, Some("Delete Permanently"));
    assert!(
        text.contains("permanently") && text.contains("cannot be undone"),
        "{text}"
    );
    assert!(!text.contains("trash"), "{text}");
    cancel(&mut app, id);
    assert!(
        root.join("untracked.txt").is_file(),
        "cancelling changed nothing"
    );
}

#[test]
fn every_entry_git_cannot_restore_needs_the_permanent_confirmation() {
    if isolated("every_entry_git_cannot_restore_needs_the_permanent_confirmation") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture(temp.path());
    // An ignored file, an unstaged and a staged modification, a conflicted
    // file, and files flagged assume-unchanged and skip-worktree.
    fs::write(root.join("ignored.log"), "i\n").unwrap();
    fs::write(root.join("folder/a.txt"), "modified\n").unwrap();
    fs::write(root.join("other/x.txt"), "staged\n").unwrap();
    git(&root, &["add", "other/x.txt"]);
    git(
        &root,
        &["update-index", "--assume-unchanged", "folder/b.txt"],
    );
    git(
        &root,
        &["update-index", "--skip-worktree", "folder/sub/c.txt"],
    );
    fs::write(root.join("folder/b.txt"), "differs\n").unwrap();
    fs::write(root.join("folder/sub/c.txt"), "differs\n").unwrap();
    let (mut app, id) = app_on(&root);

    // Open the two folders so their files are rows.
    for folder in ["folder", "other"] {
        let path = root.join(folder);
        let tree = app.explorer(id).tree_focus_id();
        app.focus(tree);
        app.key(Key::Home, eframe::egui::Modifiers::NONE);
        for _ in 0..200 {
            if app.explorer(id).selected_path() == Some(path.as_path()) {
                break;
            }
            app.key(Key::ArrowDown, eframe::egui::Modifiers::NONE);
        }
        app.key(Key::ArrowRight, eframe::egui::Modifiers::NONE);
        app.pump_until(|app| {
            app.workbench_mut(id).explorer_mut().is_some_and(|pane| {
                pane.visible_row_paths()
                    .iter()
                    .any(|row| row.parent() == Some(path.as_path()))
            })
        });
        app.settle();
    }

    for entry in [
        "ignored.log",
        "folder/a.txt",
        "other/x.txt",
        "folder/b.txt",
        "folder",
    ] {
        assert_eq!(
            delete(&mut app, id, &root.join(entry)),
            DeleteStage::Permanent,
            "{entry} cannot be restored by git"
        );
        assert_eq!(words(&app, id).1, Some("Delete Permanently"), "{entry}");
        cancel(&mut app, id);
        assert!(root.join(entry).exists(), "{entry} is still there");
    }
}

#[test]
fn a_change_between_the_check_and_the_deletion_shows_the_permanent_confirmation_instead() {
    if isolated(
        "a_change_between_the_check_and_the_deletion_shows_the_permanent_confirmation_instead",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture(temp.path());
    let (mut app, id) = app_on(&root);

    assert_eq!(
        delete(&mut app, id, &root.join("clean.txt")),
        DeleteStage::Ordinary
    );
    // The file is modified outside Made while the confirmation is open.
    fs::write(root.join("clean.txt"), "changed meanwhile\n").unwrap();
    let confirm =
        made_app::explorer_file_ops::dialog_action_id(app.explorer(id).ui_scope(), "confirm");
    app.click(confirm);
    wait_for_stage(&mut app, id, DeleteStage::Permanent);

    assert_eq!(
        fs::read_to_string(root.join("clean.txt")).unwrap(),
        "changed meanwhile\n",
        "nothing was removed"
    );
    let (text, confirm) = words(&app, id);
    assert!(text.contains("cannot be undone"), "{text}");
    assert_eq!(confirm, Some("Delete Permanently"));
}

#[test]
fn a_recoverable_delete_removes_the_whole_folder_and_leaves_gits_index_alone() {
    if isolated("a_recoverable_delete_removes_the_whole_folder_and_leaves_gits_index_alone") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture(temp.path());
    let index_before = fs::read(root.join(".git/index")).unwrap();
    let (mut app, id) = app_on(&root);

    assert_eq!(
        delete(&mut app, id, &root.join("folder")),
        DeleteStage::Ordinary
    );
    let confirm =
        made_app::explorer_file_ops::dialog_action_id(app.explorer(id).ui_scope(), "confirm");
    app.click(confirm);
    app.pump_until(|app| stage(app, id).is_none());
    app.settle();

    assert!(!root.join("folder").exists(), "the whole folder is gone");
    let status = git(&root, &["status", "--porcelain"]);
    assert!(
        status
            .lines()
            .all(|line| line.trim_start().starts_with("D ")),
        "git reports the files as deleted: {status}"
    );
    assert_eq!(
        git(&root, &["show", "HEAD:folder/a.txt"]),
        "a",
        "the committed content is intact"
    );
    assert_eq!(
        fs::read(root.join(".git/index")).unwrap(),
        index_before,
        "git's index is unchanged by Made"
    );
}

#[cfg(unix)]
#[test]
fn symlinks_are_judged_as_the_link_and_only_links_are_removed() {
    if isolated("symlinks_are_judged_as_the_link_and_only_links_are_removed") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture(temp.path());
    let outside = temp.path().join("outside");
    fs::create_dir_all(outside.join("folder")).unwrap();
    fs::write(outside.join("untracked.txt"), "outside\n").unwrap();
    fs::write(outside.join("folder/x.txt"), "x\n").unwrap();
    // A tracked link to an untracked outside file, a tracked folder holding a
    // tracked link to an outside folder, and an untracked link to a tracked file.
    std::os::unix::fs::symlink(outside.join("untracked.txt"), root.join("tracked-link")).unwrap();
    std::os::unix::fs::symlink(outside.join("folder"), root.join("other/folder-link")).unwrap();
    git(&root, &["add", "tracked-link", "other/folder-link"]);
    git(&root, &["commit", "-q", "-m", "links"]);
    std::os::unix::fs::symlink("clean.txt", root.join("untracked-link")).unwrap();
    let (mut app, id) = app_on(&root);

    assert_eq!(
        delete(&mut app, id, &root.join("tracked-link")),
        DeleteStage::Ordinary
    );
    let confirm =
        made_app::explorer_file_ops::dialog_action_id(app.explorer(id).ui_scope(), "confirm");
    app.click(confirm);
    app.pump_until(|app| stage(app, id).is_none());
    app.settle();
    assert!(
        root.join("tracked-link").symlink_metadata().is_err(),
        "the link is gone"
    );
    assert!(
        outside.join("untracked.txt").is_file(),
        "its target is not touched"
    );

    assert_eq!(
        delete(&mut app, id, &root.join("other")),
        DeleteStage::Ordinary,
        "a tracked folder holding a tracked link to an outside folder"
    );
    app.click(confirm);
    app.pump_until(|app| stage(app, id).is_none());
    app.settle();
    assert!(!root.join("other").exists());
    assert!(
        outside.join("folder/x.txt").is_file(),
        "the outside folder is not touched"
    );

    assert_eq!(
        delete(&mut app, id, &root.join("untracked-link")),
        DeleteStage::Permanent,
        "an untracked link to a tracked file is judged as the link"
    );
    cancel(&mut app, id);
}

#[test]
fn outside_a_repository_or_with_git_missing_every_delete_is_confirmed_as_permanent() {
    if isolated("outside_a_repository_or_with_git_missing_every_delete_is_confirmed_as_permanent") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    // No repository at all.
    let plain = workspace(temp.path(), "plain", &[("f.txt", b"f\n")]);
    {
        let (mut app, id) = app_on(&plain);
        assert_eq!(
            delete(&mut app, id, &plain.join("f.txt")),
            DeleteStage::Permanent
        );
        cancel(&mut app, id);
    }
    // A clean tracked file, but git cannot be run.
    let root = fixture(temp.path());
    std::env::set_var(made_app::GIT_PROGRAM_ENV, temp.path().join("no-such-git"));
    let (mut app, id) = app_on(&root);
    assert_eq!(
        delete(&mut app, id, &root.join("clean.txt")),
        DeleteStage::Permanent,
        "an undetermined recoverability is never taken as recoverable"
    );
    cancel(&mut app, id);
}
