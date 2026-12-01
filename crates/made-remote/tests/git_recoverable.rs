//! The read-only determination of whether git can restore a permanent
//! deletion (C5), with real temporary repositories.

#[path = "../../made-app/tests/isolated_home/mod.rs"]
mod isolated_home;

use isolated_home::isolated;

use made_remote::git::{
    is_read_only_git_args, GitCommand, GitLimits, GitRunner, READ_ONLY_GIT_ARGUMENTS,
};
use made_remote::git_recoverable::Recoverability;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn git_run(directory: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args([
            "-c",
            "user.name=Made Test",
            "-c",
            "user.email=made-test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

/// A repository whose first commit holds `tracked/a.txt`, `tracked/b.txt`,
/// `tracked/sub/c.txt`, `top.txt`, and a tracked symlink `link-to-top` to
/// `top.txt`, with `ignored.log` ignored by `.gitignore`.
fn repository(base: &Path) -> PathBuf {
    let repository = fs::canonicalize(base).unwrap().join("repo");
    fs::create_dir_all(&repository).unwrap();
    git_run(&repository, &["init", "-q", "-b", "main"]);
    write(&repository.join("tracked/a.txt"), "a\n");
    write(&repository.join("tracked/b.txt"), "b\n");
    write(&repository.join("tracked/sub/c.txt"), "c\n");
    write(&repository.join("top.txt"), "top\n");
    write(&repository.join(".gitignore"), "*.log\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink("top.txt", repository.join("link-to-top")).unwrap();
    git_run(&repository, &["add", "-A"]);
    git_run(&repository, &["commit", "-q", "-m", "initial"]);
    repository
}

fn runner() -> GitRunner {
    GitRunner::with_limits("git", GitLimits::UNBOUNDED)
}

fn recoverable(entry: &Path) -> bool {
    runner().recoverability(entry).is_recoverable()
}

#[cfg(unix)]
fn script(base: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = base.join(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

// --- the read set -----------------------------------------------------------

#[test]
fn the_recoverability_reads_join_the_closed_read_set_as_read_only_entries() {
    assert_eq!(GitCommand::ALL.len(), 24);
    assert_eq!(GitCommand::ALL.len(), READ_ONLY_GIT_ARGUMENTS.len());
    for command in [GitCommand::RecoverFiles, GitCommand::RecoverStatus] {
        assert!(GitCommand::ALL.contains(&command));
        assert!(is_read_only_git_args(command.args()), "{}", command.label());
        assert!(command.takes_operands(), "operands follow `--`");
        assert_eq!(command.args().last(), Some(&"--"));
    }
    assert!(GitCommand::ALL.contains(&GitCommand::SuperprojectRoot));
    assert!(is_read_only_git_args(GitCommand::SuperprojectRoot.args()));
    assert!(!GitCommand::SuperprojectRoot.takes_operands());
    assert_eq!(
        GitCommand::SuperprojectRoot.args(),
        &["rev-parse", "--show-superproject-working-tree"]
    );
    assert_eq!(
        GitCommand::RecoverFiles.args(),
        &["ls-files", "-v", "-s", "-z", "--"],
        "the flag listing reads assume-unchanged and skip-worktree"
    );
    let status = GitCommand::RecoverStatus.args();
    assert_eq!(status[0], "status");
    for required in [
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignored=matching",
        "--ignore-submodules=dirty",
    ] {
        assert!(status.contains(&required), "{required}");
    }
    // Neither read carries an option that writes or refreshes.
    for command in [GitCommand::RecoverFiles, GitCommand::RecoverStatus] {
        for forbidden in ["--refresh", "--others", "--deleted", "--add", "--force"] {
            assert!(!command.args().contains(&forbidden), "{forbidden}");
        }
    }
    // The whole set still holds only verbs that read.
    for args in READ_ONLY_GIT_ARGUMENTS {
        assert!(
            [
                "add",
                "commit",
                "checkout",
                "switch",
                "reset",
                "branch",
                "update-index"
            ]
            .iter()
            .all(|verb| args[0] != *verb),
            "{args:?}"
        );
    }
}

// --- tracked and unmodified --------------------------------------------------

#[test]
fn a_tracked_unmodified_file_folder_and_symlink_are_recoverable() {
    if isolated("a_tracked_unmodified_file_folder_and_symlink_are_recoverable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());

    assert!(recoverable(&repository.join("tracked/a.txt")));
    assert!(recoverable(&repository.join("tracked")));
    assert!(recoverable(&repository.join("tracked/sub")));
    #[cfg(unix)]
    assert!(recoverable(&repository.join("link-to-top")));
}

// --- every way an entry is not recoverable -----------------------------------

#[test]
fn untracked_ignored_modified_staged_and_conflicted_entries_are_not_recoverable() {
    if isolated("untracked_ignored_modified_staged_and_conflicted_entries_are_not_recoverable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());

    write(&repository.join("untracked.txt"), "u\n");
    assert!(!recoverable(&repository.join("untracked.txt")));
    write(&repository.join("ignored.log"), "i\n");
    assert!(!recoverable(&repository.join("ignored.log")));
    write(&repository.join("tracked/a.txt"), "changed\n");
    assert!(!recoverable(&repository.join("tracked/a.txt")));

    // Staged modification, and a staged new file.
    write(&repository.join("tracked/b.txt"), "staged\n");
    git_run(&repository, &["add", "tracked/b.txt"]);
    assert!(!recoverable(&repository.join("tracked/b.txt")));
    write(&repository.join("new.txt"), "n\n");
    git_run(&repository, &["add", "new.txt"]);
    assert!(!recoverable(&repository.join("new.txt")));
}

#[test]
fn a_conflicted_entry_is_not_recoverable() {
    if isolated("a_conflicted_entry_is_not_recoverable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());
    git_run(&repository, &["checkout", "-q", "-b", "other"]);
    write(&repository.join("top.txt"), "other\n");
    git_run(&repository, &["commit", "-q", "-am", "other"]);
    git_run(&repository, &["checkout", "-q", "main"]);
    write(&repository.join("top.txt"), "main\n");
    git_run(&repository, &["commit", "-q", "-am", "main"]);
    let merge = Command::new("git")
        .arg("-C")
        .arg(&repository)
        // Who merges, or git may not begin to on a host that has no name for
        // them.
        .args([
            "-c",
            "user.name=Made Test",
            "-c",
            "user.email=made-test@example.invalid",
            "merge",
            "other",
        ])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(!merge.status.success(), "the merge conflicts: {merge:?}");
    let unmerged = git_run(&repository, &["ls-files", "-u"]);
    assert!(!unmerged.is_empty(), "{merge:?}");

    assert!(!recoverable(&repository.join("top.txt")));
    // The conflicted file is part of nothing recoverable around it either.
    assert!(!recoverable(&repository));
}

#[test]
fn an_assume_unchanged_or_skip_worktree_file_whose_content_differs_is_not_recoverable() {
    if isolated(
        "an_assume_unchanged_or_skip_worktree_file_whose_content_differs_is_not_recoverable",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());
    git_run(
        &repository,
        &["update-index", "--assume-unchanged", "tracked/a.txt"],
    );
    git_run(
        &repository,
        &["update-index", "--skip-worktree", "tracked/b.txt"],
    );
    write(&repository.join("tracked/a.txt"), "differs\n");
    write(&repository.join("tracked/b.txt"), "differs\n");
    // Status alone calls both clean; the flags are what settles it.
    assert_eq!(
        git_run(&repository, &["status", "--porcelain", "tracked"]),
        ""
    );

    assert!(!recoverable(&repository.join("tracked/a.txt")));
    assert!(!recoverable(&repository.join("tracked/b.txt")));
    assert!(
        !recoverable(&repository.join("tracked")),
        "a folder holding a flagged file is not recoverable"
    );
    // The unflagged neighbour is still fine.
    assert!(recoverable(&repository.join("tracked/sub")));
}

#[test]
fn a_flagged_file_whose_content_matches_is_still_not_recoverable() {
    if isolated("a_flagged_file_whose_content_matches_is_still_not_recoverable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());
    git_run(
        &repository,
        &["update-index", "--assume-unchanged", "tracked/a.txt"],
    );

    assert!(!recoverable(&repository.join("tracked/a.txt")));
}

// --- a folder is recoverable only if all its contents are --------------------

#[test]
fn a_folder_with_an_untracked_or_ignored_file_or_an_empty_folder_is_not_recoverable() {
    if isolated("a_folder_with_an_untracked_or_ignored_file_or_an_empty_folder_is_not_recoverable")
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());
    assert!(recoverable(&repository.join("tracked")));

    write(&repository.join("tracked/extra.txt"), "x\n");
    assert!(
        !recoverable(&repository.join("tracked")),
        "one untracked file"
    );
    fs::remove_file(repository.join("tracked/extra.txt")).unwrap();

    write(&repository.join("tracked/noise.log"), "x\n");
    assert!(
        !recoverable(&repository.join("tracked")),
        "one ignored file"
    );
    fs::remove_file(repository.join("tracked/noise.log")).unwrap();

    fs::create_dir(repository.join("tracked/empty")).unwrap();
    assert!(
        !recoverable(&repository.join("tracked")),
        "git records no empty folder"
    );
    fs::remove_dir(repository.join("tracked/empty")).unwrap();
    assert!(recoverable(&repository.join("tracked")));
}

#[test]
fn an_empty_folder_and_a_folder_holding_only_an_empty_folder_are_not_recoverable() {
    if isolated("an_empty_folder_and_a_folder_holding_only_an_empty_folder_are_not_recoverable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());
    fs::create_dir(repository.join("empty")).unwrap();
    fs::create_dir_all(repository.join("outer/inner")).unwrap();

    assert!(!recoverable(&repository.join("empty")));
    assert!(!recoverable(&repository.join("outer")));
}

// --- outside a working tree and every failure ---------------------------------

#[test]
fn an_entry_outside_every_working_tree_is_not_recoverable() {
    if isolated("an_entry_outside_every_working_tree_is_not_recoverable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let plain = fs::canonicalize(temp.path()).unwrap().join("plain");
    write(&plain.join("file.txt"), "f\n");
    write(&plain.join("folder/inner.txt"), "i\n");

    assert!(!recoverable(&plain.join("file.txt")));
    assert!(!recoverable(&plain.join("folder")));
    assert!(!recoverable(&plain.join("missing.txt")));
}

#[test]
fn git_missing_is_not_recoverable() {
    if isolated("git_missing_is_not_recoverable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());
    let missing = temp.path().join("no-such-git");

    let answer = GitRunner::with_program(&missing).recoverability(&repository.join("top.txt"));

    assert!(!answer.is_recoverable(), "{answer:?}");
}

#[cfg(unix)]
#[test]
fn a_failed_or_timed_out_read_is_not_recoverable() {
    if isolated("a_failed_or_timed_out_read_is_not_recoverable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = repository(&base);
    let entry = repository.join("top.txt");

    // Status fails; every other read is real git.
    let status_fails = script(
        &base,
        "status-fails",
        "#!/bin/sh\ncase \"$*\" in *' status '*) echo 'fatal: boom' >&2; exit 128 ;; esac\nexec git \"$@\"\n",
    );
    assert!(!GitRunner::with_limits(&status_fails, GitLimits::UNBOUNDED)
        .recoverability(&entry)
        .is_recoverable());

    // Status never finishes within the bound.
    let status_hangs = script(
        &base,
        "status-hangs",
        "#!/bin/sh\ncase \"$*\" in *' status '*) sleep 5 ;; esac\nexec git \"$@\"\n",
    );
    let started = std::time::Instant::now();
    let answer = GitRunner::with_limits(
        &status_hangs,
        GitLimits {
            deadline: Some(std::time::Duration::from_millis(500)),
            max_output_bytes: None,
        },
    )
    .recoverability(&entry);
    assert!(!answer.is_recoverable(), "{answer:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(4));

    // Output beyond the bound settles nothing.
    let chatty = script(
        &base,
        "chatty",
        "#!/bin/sh\ncase \"$*\" in *' ls-files '*) head -c 100000 /dev/zero | tr '\\0' 'x'; exit 0 ;; esac\nexec git \"$@\"\n",
    );
    let answer = GitRunner::with_limits(
        &chatty,
        GitLimits {
            deadline: None,
            max_output_bytes: Some(1000),
        },
    )
    .recoverability(&entry);
    assert!(!answer.is_recoverable(), "{answer:?}");

    // Sanity: the same entry is recoverable with real git.
    assert!(recoverable(&entry));
}

#[cfg(unix)]
#[test]
fn a_filter_scope_that_cannot_be_read_refuses_the_determination() {
    if isolated("a_filter_scope_that_cannot_be_read_refuses_the_determination") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = repository(&base);
    let log = base.join("argv.log");
    let scope_fails = script(
        &base,
        "scope-fails",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\ncase \"$*\" in *--get-regexp*) echo 'fatal: bad config line 3' >&2; exit 128 ;; esac\nexec git \"$@\"\n",
            log = log.display()
        ),
    );

    let answer = GitRunner::with_limits(&scope_fails, GitLimits::UNBOUNDED)
        .recoverability(&repository.join("top.txt"));

    assert!(!answer.is_recoverable(), "{answer:?}");
    let logged = fs::read_to_string(&log).unwrap();
    assert!(
        !logged.lines().any(|line| line.contains(" status ")),
        "the status read ran although the scopes could not be read: {logged}"
    );
}

#[cfg(unix)]
#[test]
fn a_repository_defined_filter_cannot_make_the_determination_run_it() {
    if isolated("a_repository_defined_filter_cannot_make_the_determination_run_it") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = repository(&base);
    let marker = base.join("clean-ran");
    let filter = script(
        &base,
        "clean.sh",
        &format!("#!/bin/sh\necho ran >> '{}'\ncat\n", marker.display()),
    );
    git_run(
        &repository,
        &["config", "filter.evil.clean", filter.to_str().unwrap()],
    );
    fs::write(
        repository.join(".git/info/attributes"),
        "*.txt filter=evil\n",
    )
    .unwrap();
    // Make git re-hash the file.
    assert!(Command::new("touch")
        .args(["-t", "200001010000"])
        .arg(repository.join("top.txt"))
        .status()
        .unwrap()
        .success());

    let _ = recoverable(&repository.join("top.txt"));

    assert!(!marker.exists(), "a repository filter ran");
}

// --- submodules and nested repositories ---------------------------------------

/// A repository with a committed submodule at `deps/lib`.
fn with_submodule(base: &Path) -> PathBuf {
    let library = fs::canonicalize(base).unwrap().join("library");
    fs::create_dir_all(&library).unwrap();
    git_run(&library, &["init", "-q", "-b", "main"]);
    write(&library.join("lib.txt"), "lib\n");
    git_run(&library, &["add", "-A"]);
    git_run(&library, &["commit", "-q", "-m", "lib"]);
    let repository = repository(base);
    git_run(
        &repository,
        &[
            "submodule",
            "add",
            "-q",
            // A canonical path on Windows has a prefix that git reads as a
            // host name.
            library.to_str().unwrap().trim_start_matches(r"\\?\"),
            "deps/lib",
        ],
    );
    write(&repository.join("deps/keep.txt"), "keep\n");
    git_run(&repository, &["add", "-A"]);
    git_run(&repository, &["commit", "-q", "-m", "add submodule"]);
    repository
}

#[test]
fn submodule_content_is_never_recoverable() {
    if isolated("submodule_content_is_never_recoverable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = with_submodule(temp.path());

    // The submodule is clean, so status says nothing about it.
    assert_eq!(git_run(&repository, &["status", "--porcelain"]), "");
    assert!(!recoverable(&repository.join("deps/lib")), "is a submodule");
    assert!(!recoverable(&repository.join("deps")), "contains one");
    assert!(
        !recoverable(&repository.join("deps/lib/lib.txt")),
        "lies inside one"
    );
    assert!(recoverable(&repository.join("deps/keep.txt")));
}

#[test]
fn a_nested_repository_is_not_recoverable_from_the_one_around_it() {
    if isolated("a_nested_repository_is_not_recoverable_from_the_one_around_it") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());
    let nested = repository.join("tracked/nested");
    fs::create_dir_all(&nested).unwrap();
    git_run(&nested, &["init", "-q", "-b", "main"]);
    write(&nested.join("n.txt"), "n\n");
    git_run(&nested, &["add", "-A"]);
    git_run(&nested, &["commit", "-q", "-m", "nested"]);

    assert!(!recoverable(&nested), "the nested repository itself");
    assert!(
        !recoverable(&repository.join("tracked")),
        "a folder holding it"
    );
}

// --- what git cannot see ----------------------------------------------------

#[test]
fn anything_named_dot_git_at_or_under_the_entry_is_never_recoverable() {
    if isolated("anything_named_dot_git_at_or_under_the_entry_is_never_recoverable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());
    // Git never lists a `.git`, so status cannot say it would be removed.
    write(&repository.join("f/a"), "a\n");
    write(&repository.join("b/sub/y"), "y\n");
    write(&repository.join("c/x"), "x\n");
    write(&repository.join("cfg/z"), "z\n");
    git_run(&repository, &["add", "-A"]);
    git_run(&repository, &["commit", "-q", "-m", "more"]);
    for folder in ["f", "b", "c", "cfg"] {
        assert!(
            recoverable(&repository.join(folder)),
            "{folder} starts clean"
        );
    }

    // A non-empty `.git` folder.
    write(&repository.join("f/.git/stuff"), "s\n");
    assert!(!recoverable(&repository.join("f")), "a .git folder");
    // A plain file named `.git`, below the entry and as a direct child.
    write(&repository.join("b/sub/.git"), "not a repository\n");
    assert!(!recoverable(&repository.join("b")), "a .git file two down");
    assert!(
        !recoverable(&repository.join("b/sub")),
        "a .git file inside"
    );
    // Any letter case.
    write(&repository.join("c/.GIT"), "x\n");
    assert!(!recoverable(&repository.join("c")), "a .GIT entry");
    // A gitfile that points at another repository.
    let elsewhere = temp.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    git_run(&elsewhere, &["init", "-q", "-b", "main"]);
    write(
        &repository.join("cfg/.git"),
        &format!("gitdir: {}\n", elsewhere.join(".git").display()),
    );
    assert!(!recoverable(&repository.join("cfg")), "a gitfile");
    // The entry itself named so.
    assert!(!recoverable(&repository.join("f/.git")));
    assert!(!recoverable(&repository.join("c/.GIT")));
}

#[test]
fn an_entry_inside_a_submodule_whose_git_is_a_folder_is_not_recoverable() {
    if isolated("an_entry_inside_a_submodule_whose_git_is_a_folder_is_not_recoverable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());
    let sub = repository.join("sub");
    fs::create_dir_all(&sub).unwrap();
    git_run(&sub, &["init", "-q", "-b", "main"]);
    write(&sub.join("lib.txt"), "lib\n");
    git_run(&sub, &["add", "-A"]);
    git_run(&sub, &["commit", "-q", "-m", "lib"]);
    git_run(&repository, &["submodule", "add", "-q", "./sub", "sub"]);
    git_run(&repository, &["commit", "-q", "-m", "add the submodule"]);
    assert!(
        sub.join(".git").is_dir(),
        "the submodule keeps a .git folder"
    );

    assert!(!recoverable(&sub.join("lib.txt")), "a file inside it");
    assert!(!recoverable(&sub), "the submodule itself");
}

#[cfg(unix)]
#[test]
fn a_repository_that_ignores_file_modes_cannot_hide_a_mode_change() {
    if isolated("a_repository_that_ignores_file_modes_cannot_hide_a_mode_change") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());
    git_run(&repository, &["config", "core.filemode", "false"]);
    let file = repository.join("tracked/a.txt");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    // The repository's own setting says nothing changed.
    assert_eq!(git_run(&repository, &["status", "--porcelain"]), "");

    assert!(!recoverable(&file));
    assert!(!recoverable(&repository.join("tracked")));
}

// --- symlinks are judged as the link -------------------------------------------

#[cfg(unix)]
#[test]
fn a_symlink_is_judged_as_the_link_and_never_by_its_target() {
    if isolated("a_symlink_is_judged_as_the_link_and_never_by_its_target") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = repository(&base);
    let outside = base.join("outside");
    write(&outside.join("untracked.txt"), "outside\n");
    fs::create_dir_all(outside.join("folder")).unwrap();
    write(&outside.join("folder/x.txt"), "x\n");

    // A tracked, unmodified symlink to an untracked file outside the tree.
    std::os::unix::fs::symlink(outside.join("untracked.txt"), repository.join("to-outside"))
        .unwrap();
    // A tracked folder holding a tracked symlink to a folder outside.
    std::os::unix::fs::symlink(
        outside.join("folder"),
        repository.join("tracked/folder-link"),
    )
    .unwrap();
    git_run(&repository, &["add", "to-outside", "tracked/folder-link"]);
    git_run(&repository, &["commit", "-q", "-m", "links"]);
    assert!(recoverable(&repository.join("to-outside")));
    assert!(recoverable(&repository.join("tracked")));

    // An untracked symlink to a tracked file.
    std::os::unix::fs::symlink("top.txt", repository.join("untracked-link")).unwrap();
    assert!(!recoverable(&repository.join("untracked-link")));

    // A tracked link whose target changed is a changed link.
    fs::remove_file(repository.join("link-to-top")).unwrap();
    std::os::unix::fs::symlink("tracked/a.txt", repository.join("link-to-top")).unwrap();
    assert!(!recoverable(&repository.join("link-to-top")));

    // Modifying the target of an unmodified link does not matter to the link.
    git_run(&repository, &["checkout", "--", "link-to-top"]);
    write(&repository.join("top.txt"), "modified target\n");
    assert!(recoverable(&repository.join("link-to-top")));
    assert!(!recoverable(&repository.join("top.txt")));
}

// --- hardening shared with every read ------------------------------------------

#[cfg(unix)]
#[test]
fn the_reads_carry_the_hardening_of_every_read_and_no_write_runs() {
    if isolated("the_reads_carry_the_hardening_of_every_read_and_no_write_runs") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = repository(&base);
    let log = base.join("calls.log");
    let spy = script(
        &base,
        "spy-git",
        &format!(
            "#!/bin/sh\nprintf '%s|GIT_OPTIONAL_LOCKS=%s|GIT_DIR=%s|GIT_LITERAL_PATHSPECS=%s\\n' \"$*\" \"$GIT_OPTIONAL_LOCKS\" \"$GIT_DIR\" \"$GIT_LITERAL_PATHSPECS\" >> '{log}'\nexec git \"$@\"\n",
            log = log.display()
        ),
    );
    let answer = GitRunner::with_limits(&spy, GitLimits::UNBOUNDED)
        .recoverability(&repository.join("tracked"));
    assert!(answer.is_recoverable(), "{answer:?}");

    let logged = fs::read_to_string(&log).unwrap();
    let calls: Vec<&str> = logged.lines().collect();
    assert!(calls.len() >= 3, "{logged}");
    for call in &calls {
        // Overrides, a scrubbed environment and no optional locks.
        assert!(call.contains("-c core.fsmonitor=false"), "{call}");
        assert!(call.contains("-c protocol.allow=never"), "{call}");
        assert!(call.contains("GIT_OPTIONAL_LOCKS=0"), "{call}");
        // Hooks are a write's concern: a read never sets the hooks path.
        assert!(!call.contains("core.hooksPath"), "{call}");
        // Only commands of the closed read set.
        let verb_ok = [" rev-parse ", " ls-files ", " status ", " config "]
            .iter()
            .any(|verb| call.contains(verb));
        assert!(verb_ok, "{call}");
        for write in [
            " add ",
            " commit ",
            " checkout ",
            " switch ",
            " reset ",
            " update-index ",
            " branch ",
            " stash ",
            " rm ",
            " clean ",
        ] {
            assert!(!call.contains(write), "{call}");
        }
    }
    let files = calls
        .iter()
        .find(|call| call.contains(" ls-files "))
        .expect("the flags are read");
    assert!(files.contains("ls-files -v -s -z -- tracked"), "{files}");
    assert!(files.contains("GIT_LITERAL_PATHSPECS=1"), "{files}");
    let status = calls
        .iter()
        .find(|call| call.contains(" status "))
        .expect("the status is read");
    assert!(status.contains("--ignored=matching"), "{status}");
    assert!(status.contains("--untracked-files=all"), "{status}");
    assert!(status.contains("--ignore-submodules=dirty"), "{status}");
}

/// The determination in a child whose environment would redirect git.
#[test]
fn inherited_git_variables_do_not_reach_the_determination() {
    use isolated_home::bounded_child::BoundedOutput as _;

    if isolated("inherited_git_variables_do_not_reach_the_determination") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());
    let nowhere = temp.path().join("nowhere");
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "child_determines_with_a_hostile_environment",
            "--nocapture",
        ])
        .env("MADE_RECOVER_CHILD", repository.as_os_str())
        .env("GIT_DIR", &nowhere)
        .env("GIT_WORK_TREE", &nowhere)
        .env("GIT_INDEX_FILE", nowhere.join("index"))
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.fsmonitor")
        .env("GIT_CONFIG_VALUE_0", "/bin/false")
        .env("GIT_GLOB_PATHSPECS", "1")
        .bounded_output(None);
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn child_determines_with_a_hostile_environment() {
    let Some(repository) = std::env::var_os("MADE_RECOVER_CHILD") else {
        return;
    };
    isolated_home::private_home::require();
    let repository = PathBuf::from(repository);
    assert!(recoverable(&repository.join("tracked")));
    // As a pattern it names `a.txt`, which is recoverable.
    write(&repository.join("tracked/[a].txt"), "s\n");
    assert!(!recoverable(&repository.join("tracked")));
    assert!(
        !recoverable(&repository.join("tracked/[a].txt")),
        "a literal name, not a pattern"
    );
}

#[cfg(unix)]
#[test]
fn a_hostile_repository_cannot_make_the_determination_run_a_program() {
    if isolated("a_hostile_repository_cannot_make_the_determination_run_a_program") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = repository(&base);
    let marker = base.join("fsmonitor-ran");
    let hook = script(
        &base,
        "fsmonitor.sh",
        &format!("#!/bin/sh\necho ran >> '{}'\nexit 0\n", marker.display()),
    );
    git_run(
        &repository,
        &["config", "core.fsmonitor", hook.to_str().unwrap()],
    );

    let _ = recoverable(&repository.join("tracked"));

    assert!(!marker.exists(), "a repository fsmonitor ran");
}

#[test]
fn the_determination_changes_nothing_in_the_repository() {
    if isolated("the_determination_changes_nothing_in_the_repository") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());
    write(&repository.join("tracked/a.txt"), "dirty\n");
    let before = git_run(&repository, &["status", "--porcelain=v1", "--ignored"]);
    let index_before = fs::read(repository.join(".git/index")).unwrap();

    let _ = recoverable(&repository.join("tracked"));
    let _ = recoverable(&repository.join("top.txt"));

    assert_eq!(
        before,
        git_run(&repository, &["status", "--porcelain=v1", "--ignored"])
    );
    assert_eq!(
        index_before,
        fs::read(repository.join(".git/index")).unwrap()
    );
    assert!(repository.join("tracked/a.txt").exists(), "nothing removed");
}

// --- the answer says why --------------------------------------------------------

#[test]
fn the_answer_names_why_an_entry_is_not_recoverable() {
    if isolated("the_answer_names_why_an_entry_is_not_recoverable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = repository(temp.path());
    write(&repository.join("untracked.txt"), "u\n");

    let answer = runner().recoverability(&repository.join("untracked.txt"));

    assert!(
        matches!(answer, Recoverability::NotRecoverable(reason) if !reason.is_empty()),
        "{answer:?}"
    );
}
