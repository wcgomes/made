//! Hardened change diff reads with real temporary repositories.

#[path = "../../made-app/tests/isolated_home/mod.rs"]
mod isolated_home;

use isolated_home::isolated;

use made_remote::git::{
    is_read_only_git_args, GitCommand, GitLimits, GitRunner, READ_ONLY_GIT_ARGUMENTS,
};
use made_remote::git_diff::{
    DiffContent, DiffHunk, DiffLineKind, DiffRequest, DiffSide, DiffStatus, GitDiff, GitDiffRead,
    MAX_DIFF_BYTES,
};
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

/// `main` with `a.txt` (eight lines) and `run.sh` committed.
fn init_repository(base: &Path) -> PathBuf {
    let repository = base.join("repo");
    fs::create_dir_all(&repository).unwrap();
    git_run(&repository, &["init", "-q", "-b", "main"]);
    fs::write(repository.join("a.txt"), "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\n").unwrap();
    fs::write(repository.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    git_run(&repository, &["add", "-A"]);
    git_run(&repository, &["commit", "-q", "-m", "initial"]);
    repository
}

fn request(side: DiffSide, path: &str) -> DiffRequest {
    DiffRequest {
        side,
        path: path.into(),
        original: None,
    }
}

fn ready(read: GitDiffRead) -> GitDiff {
    match read {
        GitDiffRead::Ready(diff) => diff,
        other => panic!("expected a diff, got {other:?}"),
    }
}

fn hunks(diff: &GitDiff) -> &[DiffHunk] {
    match &diff.content {
        DiffContent::Text(hunks) => hunks,
        other => panic!("expected text hunks, got {other:?}"),
    }
}

fn changed(hunk: &DiffHunk, kind: DiffLineKind) -> Vec<&str> {
    hunk.lines
        .iter()
        .filter(|line| line.kind == kind)
        .map(|line| line.text.as_str())
        .collect()
}

#[cfg(unix)]
fn script(base: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = base.join(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A script that records that it ran and passes its input (a file argument or
/// standard input) through unchanged.
#[cfg(unix)]
fn marker_script(base: &Path, name: &str) -> (PathBuf, PathBuf) {
    let marker = base.join(format!("{name}.marker"));
    let path = script(
        base,
        name,
        &format!(
            "#!/bin/sh\necho ran >> '{}'\nif [ -n \"$1\" ]; then cat \"$1\" 2>/dev/null; else cat; fi\nexit 0\n",
            marker.display()
        ),
    );
    (path, marker)
}

// --- D1.2: the closed read set ------------------------------------------

#[test]
fn diff_reads_join_the_closed_read_set_as_read_only_entries() {
    let diffs = [
        GitCommand::DiffStaged,
        GitCommand::DiffWorkingTree,
        GitCommand::DiffUntracked,
    ];
    assert_eq!(GitCommand::ALL.len(), 31);
    assert_eq!(GitCommand::ALL.len(), READ_ONLY_GIT_ARGUMENTS.len());
    for command in diffs {
        assert!(GitCommand::ALL.contains(&command));
        assert!(is_read_only_git_args(command.args()), "{}", command.label());
        assert!(command.takes_operands());
        let args = command.args();
        assert_eq!(args[0], "diff");
        for required in [
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--ignore-submodules=dirty",
            "--submodule=short",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ] {
            assert!(
                args.contains(&required),
                "{} lacks {required}",
                command.label()
            );
        }
        // File operands follow `--`; nothing that writes or runs a program.
        assert!(args.contains(&"--"));
        for forbidden in ["--ext-diff", "--textconv", "--output", "-o", "--exit-code"] {
            assert!(
                !args.contains(&forbidden),
                "{} has {forbidden}",
                command.label()
            );
        }
    }
    // The recoverability reads of a deletion are the other reads that take
    // file operands.
    let operand_reads = [GitCommand::RecoverFiles, GitCommand::RecoverStatus];
    for command in GitCommand::ALL {
        if !diffs.contains(&command) && !operand_reads.contains(&command) {
            assert!(!command.takes_operands(), "{}", command.label());
        }
    }
    assert!(GitCommand::DiffStaged.args().contains(&"--cached"));
    assert!(!GitCommand::DiffWorkingTree.args().contains(&"--cached"));
    assert!(GitCommand::DiffUntracked.args().contains(&"--no-index"));
    // Variations of the templates are not on the allowlist.
    for args in [
        &["diff"][..],
        &["diff", "--", "x"],
        &["diff", "--ext-diff", "--"],
        &["diff", "--no-ext-diff", "--"],
        &["show", "HEAD"],
        &["log", "-p"],
        &["apply", "x.patch"],
    ] {
        assert!(!is_read_only_git_args(args), "{args:?}");
    }
    // No read verb of the set writes.
    for args in READ_ONLY_GIT_ARGUMENTS {
        assert!(
            [
                "rev-parse",
                "worktree",
                "log",
                "status",
                "config",
                "diff",
                "for-each-ref",
                "symbolic-ref",
                "remote",
                "ls-files",
                "restore",
                "cat-file",
                "show-ref",
                "diff-tree"
            ]
            .contains(&args[0]),
            "{args:?}"
        );
        // The only `restore` of the read set prints usage and changes nothing.
        assert!(
            args[0] != "restore" || *args == ["restore", "-h"],
            "{args:?}"
        );
        for verb in ["add", "commit", "checkout", "switch", "reset", "branch"] {
            assert!(args[0] != verb);
        }
    }
}

// --- D1.1: per-section comparison ---------------------------------------

#[test]
fn staged_and_unstaged_changes_each_show_only_their_side() {
    if isolated("staged_and_unstaged_changes_each_show_only_their_side") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    fs::write(
        repository.join("a.txt"),
        "l1\nSTAGED\nl3\nl4\nl5\nl6\nl7\nl8\n",
    )
    .unwrap();
    git_run(&repository, &["add", "a.txt"]);
    fs::write(
        repository.join("a.txt"),
        "l1\nSTAGED\nl3\nl4\nl5\nl6\nUNSTAGED\nl8\n",
    )
    .unwrap();
    let runner = GitRunner::new();

    let staged = ready(runner.read_diff(&repository, &request(DiffSide::Staged, "a.txt")));
    let staged_hunks = hunks(&staged);
    assert_eq!(staged.status, DiffStatus::Modified);
    assert_eq!(staged_hunks.len(), 1);
    assert_eq!(changed(&staged_hunks[0], DiffLineKind::Added), ["STAGED"]);
    assert_eq!(changed(&staged_hunks[0], DiffLineKind::Removed), ["l2"]);
    assert!(!staged_hunks[0].lines.iter().any(|l| l.text == "UNSTAGED"));

    let unstaged = ready(runner.read_diff(&repository, &request(DiffSide::WorkingTree, "a.txt")));
    let unstaged_hunks = hunks(&unstaged);
    assert_eq!(unstaged_hunks.len(), 1);
    assert_eq!(
        changed(&unstaged_hunks[0], DiffLineKind::Added),
        ["UNSTAGED"]
    );
    assert_eq!(changed(&unstaged_hunks[0], DiffLineKind::Removed), ["l7"]);
    assert!(!unstaged_hunks[0]
        .lines
        .iter()
        .any(|l| l.text == "STAGED" && l.kind != DiffLineKind::Context));
}

#[test]
fn hunks_carry_context_line_numbers_and_the_no_newline_marker() {
    if isolated("hunks_carry_context_line_numbers_and_the_no_newline_marker") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    fs::write(
        repository.join("a.txt"),
        "l1\nl2\nCHANGED\nl4\nl5\nl6\nl7\nl8\nl9",
    )
    .unwrap();
    let diff =
        ready(GitRunner::new().read_diff(&repository, &request(DiffSide::WorkingTree, "a.txt")));
    let hunk = &hunks(&diff)[0];
    assert_eq!((hunk.old_start, hunk.old_lines), (1, 8));
    assert_eq!((hunk.new_start, hunk.new_lines), (1, 9));
    let removed = hunk
        .lines
        .iter()
        .find(|line| line.kind == DiffLineKind::Removed)
        .unwrap();
    assert_eq!(
        (
            removed.text.as_str(),
            removed.old_number,
            removed.new_number
        ),
        ("l3", Some(3), None)
    );
    let added = hunk
        .lines
        .iter()
        .find(|line| line.text == "CHANGED")
        .unwrap();
    assert_eq!((added.old_number, added.new_number), (None, Some(3)));
    let context = &hunk.lines[0];
    assert_eq!(context.kind, DiffLineKind::Context);
    assert_eq!(
        (
            context.text.as_str(),
            context.old_number,
            context.new_number
        ),
        ("l1", Some(1), Some(1))
    );
    let last = hunk.lines.last().unwrap();
    assert_eq!(last.text, "l9");
    assert!(last.no_newline, "no newline at end of file");
    assert!(!hunk.lines[0].no_newline);
}

#[test]
fn an_untracked_file_is_entirely_added() {
    if isolated("an_untracked_file_is_entirely_added") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    fs::write(repository.join("new.txt"), "one\ntwo\nthree\n").unwrap();
    let diff =
        ready(GitRunner::new().read_diff(&repository, &request(DiffSide::Untracked, "new.txt")));
    assert_eq!(diff.status, DiffStatus::Added);
    let hunks = hunks(&diff);
    assert_eq!(hunks.len(), 1);
    assert_eq!(
        changed(&hunks[0], DiffLineKind::Added),
        ["one", "two", "three"]
    );
    assert!(changed(&hunks[0], DiffLineKind::Removed).is_empty());
    assert!(hunks[0].lines.iter().all(|line| line.old_number.is_none()));
    assert_eq!(hunks[0].lines[2].new_number, Some(3));
}

#[test]
fn an_empty_untracked_file_is_added_without_hunks() {
    if isolated("an_empty_untracked_file_is_added_without_hunks") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    fs::write(repository.join("empty.txt"), "").unwrap();
    let diff =
        ready(GitRunner::new().read_diff(&repository, &request(DiffSide::Untracked, "empty.txt")));
    assert_eq!(diff.status, DiffStatus::Added);
    assert_eq!(diff.content, DiffContent::Text(Vec::new()));
}

#[test]
fn a_deleted_file_is_entirely_removed_staged_or_not() {
    if isolated("a_deleted_file_is_entirely_removed_staged_or_not") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    fs::remove_file(repository.join("run.sh")).unwrap();
    let runner = GitRunner::new();
    let unstaged = ready(runner.read_diff(&repository, &request(DiffSide::WorkingTree, "run.sh")));
    assert_eq!(unstaged.status, DiffStatus::Deleted);
    let hunk = &hunks(&unstaged)[0];
    assert_eq!(
        changed(hunk, DiffLineKind::Removed),
        ["#!/bin/sh", "echo hi"]
    );
    assert!(changed(hunk, DiffLineKind::Added).is_empty());
    assert!(hunk.lines.iter().all(|line| line.new_number.is_none()));

    git_run(&repository, &["rm", "-q", "--cached", "run.sh"]);
    let staged = ready(runner.read_diff(&repository, &request(DiffSide::Staged, "run.sh")));
    assert_eq!(staged.status, DiffStatus::Deleted);
    assert_eq!(changed(&hunks(&staged)[0], DiffLineKind::Removed).len(), 2);
}

#[test]
fn a_staged_rename_shows_both_paths_and_the_content_difference() {
    if isolated("a_staged_rename_shows_both_paths_and_the_content_difference") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    git_run(&repository, &["mv", "run.sh", "go.sh"]);
    fs::write(repository.join("go.sh"), "#!/bin/sh\necho hi\necho more\n").unwrap();
    git_run(&repository, &["add", "go.sh"]);
    let diff = ready(GitRunner::new().read_diff(
        &repository,
        &DiffRequest {
            side: DiffSide::Staged,
            path: "go.sh".into(),
            original: Some("run.sh".into()),
        },
    ));
    assert_eq!(
        diff.status,
        DiffStatus::Renamed {
            from: "run.sh".into(),
            to: "go.sh".into()
        }
    );
    let hunk = &hunks(&diff)[0];
    assert_eq!(changed(hunk, DiffLineKind::Added), ["echo more"]);
    assert!(changed(hunk, DiffLineKind::Removed).is_empty());
}

#[test]
fn a_pure_rename_has_both_paths_and_no_hunks() {
    if isolated("a_pure_rename_has_both_paths_and_no_hunks") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    fs::create_dir(repository.join("dir")).unwrap();
    // Windows has no quotes in names.
    let name = if cfg!(windows) {
        "dir/we ird name.sh"
    } else {
        "dir/we ird\"name.sh"
    };
    git_run(&repository, &["mv", "run.sh", name]);
    let diff = ready(GitRunner::new().read_diff(
        &repository,
        &DiffRequest {
            side: DiffSide::Staged,
            path: name.into(),
            original: Some("run.sh".into()),
        },
    ));
    assert_eq!(
        diff.status,
        DiffStatus::Renamed {
            from: "run.sh".into(),
            to: name.into()
        }
    );
    assert_eq!(diff.content, DiffContent::Text(Vec::new()));
}

#[test]
fn a_change_that_no_longer_exists_reads_as_no_changes() {
    if isolated("a_change_that_no_longer_exists_reads_as_no_changes") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    let diff =
        ready(GitRunner::new().read_diff(&repository, &request(DiffSide::WorkingTree, "a.txt")));
    assert_eq!(diff.content, DiffContent::NoChanges);
}

#[test]
fn a_repository_without_commits_diffs_staged_files_as_added() {
    if isolated("a_repository_without_commits_diffs_staged_files_as_added") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().join("fresh");
    fs::create_dir_all(&repository).unwrap();
    git_run(&repository, &["init", "-q", "-b", "main"]);
    fs::write(repository.join("first.txt"), "x\n").unwrap();
    git_run(&repository, &["add", "first.txt"]);
    let diff =
        ready(GitRunner::new().read_diff(&repository, &request(DiffSide::Staged, "first.txt")));
    assert_eq!(diff.status, DiffStatus::Added);
    assert_eq!(changed(&hunks(&diff)[0], DiffLineKind::Added), ["x"]);
}

#[test]
fn a_subdirectory_root_reads_paths_relative_to_it() {
    if isolated("a_subdirectory_root_reads_paths_relative_to_it") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    fs::create_dir(repository.join("sub")).unwrap();
    fs::write(repository.join("sub/s.txt"), "s\n").unwrap();
    git_run(&repository, &["add", "sub/s.txt"]);
    git_run(&repository, &["commit", "-q", "-m", "sub"]);
    fs::write(repository.join("sub/s.txt"), "t\n").unwrap();
    let diff = ready(GitRunner::new().read_diff(
        &repository.join("sub"),
        &request(DiffSide::WorkingTree, "s.txt"),
    ));
    assert_eq!(changed(&hunks(&diff)[0], DiffLineKind::Added), ["t"]);
}

#[test]
fn paths_are_literal_and_never_read_as_options_or_patterns() {
    if isolated("paths_are_literal_and_never_read_as_options_or_patterns") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    fs::write(repository.join("-dash.txt"), "d\n").unwrap();
    fs::write(repository.join("star[X].txt"), "s\n").unwrap();
    fs::write(repository.join("starX.txt"), "x\n").unwrap();
    git_run(&repository, &["add", "starX.txt"]);
    let runner = GitRunner::new();
    let dash = ready(runner.read_diff(&repository, &request(DiffSide::Untracked, "-dash.txt")));
    assert_eq!(changed(&hunks(&dash)[0], DiffLineKind::Added), ["d"]);
    let star = ready(runner.read_diff(&repository, &request(DiffSide::Untracked, "star[X].txt")));
    assert_eq!(changed(&hunks(&star)[0], DiffLineKind::Added), ["s"]);
    // Staged: `star[X].txt` is not staged, so a pattern reading would match
    // `starX.txt`; the literal name matches nothing.
    let staged = ready(runner.read_diff(&repository, &request(DiffSide::Staged, "star[X].txt")));
    assert_eq!(staged.content, DiffContent::NoChanges);
    for path in ["../outside.txt", "/etc/hosts", ""] {
        assert!(
            matches!(
                runner.read_diff(&repository, &request(DiffSide::Untracked, path)),
                GitDiffRead::Unavailable { .. }
            ),
            "{path:?}"
        );
    }
}

// --- special changes ------------------------------------------------------

#[test]
fn a_binary_change_keeps_no_content() {
    if isolated("a_binary_change_keeps_no_content") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    fs::write(repository.join("bin.dat"), [0u8, 1, 2, 255]).unwrap();
    git_run(&repository, &["add", "bin.dat"]);
    git_run(&repository, &["commit", "-q", "-m", "bin"]);
    fs::write(repository.join("bin.dat"), [0u8, 9, 8, 255]).unwrap();
    fs::write(repository.join("new.bin"), [0u8, 1, 2, 3]).unwrap();
    let runner = GitRunner::new();
    let tracked = ready(runner.read_diff(&repository, &request(DiffSide::WorkingTree, "bin.dat")));
    assert_eq!(tracked.content, DiffContent::Binary);
    let untracked = ready(runner.read_diff(&repository, &request(DiffSide::Untracked, "new.bin")));
    assert_eq!(untracked.content, DiffContent::Binary);
    assert_eq!(untracked.status, DiffStatus::Added);
}

#[cfg(unix)]
#[test]
fn a_mode_only_change_states_the_old_and_new_mode() {
    if isolated("a_mode_only_change_states_the_old_and_new_mode") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    fs::set_permissions(repository.join("a.txt"), fs::Permissions::from_mode(0o755)).unwrap();
    git_run(&repository, &["config", "core.fileMode", "true"]);
    let runner = GitRunner::new();
    let unstaged = ready(runner.read_diff(&repository, &request(DiffSide::WorkingTree, "a.txt")));
    assert_eq!(unstaged.content, DiffContent::ModeOnly);
    assert_eq!(unstaged.old_mode.as_deref(), Some("100644"));
    assert_eq!(unstaged.new_mode.as_deref(), Some("100755"));
    git_run(&repository, &["add", "a.txt"]);
    let staged = ready(runner.read_diff(&repository, &request(DiffSide::Staged, "a.txt")));
    assert_eq!(staged.content, DiffContent::ModeOnly);
    assert_eq!(
        (staged.old_mode.as_deref(), staged.new_mode.as_deref()),
        (Some("100644"), Some("100755"))
    );
}

#[cfg(unix)]
fn submodule_repository(base: &Path) -> (PathBuf, PathBuf, String, String) {
    let inner = base.join("inner");
    fs::create_dir_all(&inner).unwrap();
    git_run(&inner, &["init", "-q", "-b", "main"]);
    fs::write(inner.join("s.txt"), "s\n").unwrap();
    git_run(&inner, &["add", "-A"]);
    git_run(&inner, &["commit", "-q", "-m", "s1"]);
    let old = git_run(&inner, &["rev-parse", "HEAD"]);
    let outer = init_repository(base);
    git_run(
        &outer,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            inner.to_str().unwrap(),
            "sm",
        ],
    );
    git_run(&outer, &["commit", "-q", "-m", "sm"]);
    let submodule = outer.join("sm");
    fs::write(submodule.join("t.txt"), "t\n").unwrap();
    git_run(&submodule, &["add", "-A"]);
    git_run(&submodule, &["commit", "-q", "-m", "s2"]);
    let new = git_run(&submodule, &["rev-parse", "HEAD"]);
    (outer, submodule, old, new)
}

#[cfg(unix)]
#[test]
fn a_submodule_change_shows_the_previous_and_new_commit_ids() {
    if isolated("a_submodule_change_shows_the_previous_and_new_commit_ids") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let (outer, submodule, old, new) = submodule_repository(&base);
    // Uncommitted work inside the submodule is never entered or reported.
    fs::write(submodule.join("s.txt"), "dirty\n").unwrap();
    let runner = GitRunner::new();
    let unstaged = ready(runner.read_diff(&outer, &request(DiffSide::WorkingTree, "sm")));
    assert_eq!(
        unstaged.content,
        DiffContent::Submodule {
            old: Some(old.clone()),
            new: Some(new.clone())
        }
    );
    git_run(&outer, &["add", "sm"]);
    let staged = ready(runner.read_diff(&outer, &request(DiffSide::Staged, "sm")));
    assert_eq!(
        staged.content,
        DiffContent::Submodule {
            old: Some(old),
            new: Some(new)
        }
    );
}

#[test]
fn a_diff_over_two_mebibytes_is_too_large() {
    if isolated("a_diff_over_two_mebibytes_is_too_large") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    let line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
    let big = line.repeat((MAX_DIFF_BYTES as usize / line.len()) + 100);
    fs::write(repository.join("big.txt"), &big).unwrap();
    for runner in [
        GitRunner::new(),
        GitRunner::with_limits("git", GitLimits::UNBOUNDED),
    ] {
        assert_eq!(
            runner.read_diff(&repository, &request(DiffSide::Untracked, "big.txt")),
            GitDiffRead::TooLarge
        );
    }
    // Just under the bound still reads.
    let small = line.repeat(1000);
    fs::write(repository.join("ok.txt"), &small).unwrap();
    let diff =
        ready(GitRunner::new().read_diff(&repository, &request(DiffSide::Untracked, "ok.txt")));
    assert_eq!(hunks(&diff)[0].lines.len(), 1000);
}

#[cfg(unix)]
#[test]
fn a_slow_or_failing_git_makes_the_diff_unavailable() {
    if isolated("a_slow_or_failing_git_makes_the_diff_unavailable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = init_repository(&base);
    fs::write(repository.join("a.txt"), "changed\n").unwrap();
    let slow = script(&base, "slow-git", "#!/bin/sh\nsleep 5\n");
    let runner = GitRunner::with_limits(
        &slow,
        GitLimits {
            deadline: Some(std::time::Duration::from_millis(300)),
            max_output_bytes: Some(MAX_DIFF_BYTES),
        },
    );
    let started = std::time::Instant::now();
    assert!(matches!(
        runner.read_diff(&repository, &request(DiffSide::Staged, "a.txt")),
        GitDiffRead::Unavailable { .. }
    ));
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
    let failing = script(
        &base,
        "failing-git",
        "#!/bin/sh\necho 'fatal: boom' >&2\nexit 128\n",
    );
    let GitDiffRead::Unavailable { reason } = GitRunner::with_program(&failing)
        .read_diff(&repository, &request(DiffSide::Staged, "a.txt"))
    else {
        panic!("a failing git must be unavailable");
    };
    assert!(reason.contains("boom"), "{reason}");
    let missing = base.join("no-such-git");
    assert!(matches!(
        GitRunner::with_program(&missing)
            .read_diff(&repository, &request(DiffSide::Staged, "a.txt")),
        GitDiffRead::Unavailable { .. }
    ));
}

// --- no external diff or textconv ------------------------------------------

/// A repository whose config would run an external diff, a textconv driver
/// and a clean filter, each writing its own marker.
#[cfg(unix)]
struct Hostile {
    repository: PathBuf,
    external: PathBuf,
    textconv: PathBuf,
    filter: PathBuf,
}

#[cfg(unix)]
fn hostile(base: &Path) -> Hostile {
    let repository = init_repository(base);
    let (external, external_marker) = marker_script(base, "external");
    let (textconv, textconv_marker) = marker_script(base, "textconv");
    let (filter, filter_marker) = marker_script(base, "filter");
    git_run(
        &repository,
        &["config", "diff.external", external.to_str().unwrap()],
    );
    git_run(
        &repository,
        &["config", "diff.evil.textconv", textconv.to_str().unwrap()],
    );
    git_run(
        &repository,
        &["config", "filter.evil.clean", filter.to_str().unwrap()],
    );
    fs::write(
        repository.join(".git/info/attributes"),
        "*.txt diff=evil filter=evil\n",
    )
    .unwrap();
    fs::write(repository.join("a.txt"), "changed\n").unwrap();
    fs::write(repository.join("fresh.txt"), "fresh\n").unwrap();
    git_run(&repository, &["add", "fresh.txt"]);
    fs::write(repository.join("fresh.txt"), "fresh again\n").unwrap();
    fs::write(repository.join("untracked.txt"), "untracked\n").unwrap();
    Hostile {
        repository,
        external: external_marker,
        textconv: textconv_marker,
        filter: filter_marker,
    }
}

#[cfg(unix)]
impl Hostile {
    fn markers(&self) -> [&PathBuf; 3] {
        [&self.external, &self.textconv, &self.filter]
    }
    fn clear(&self) {
        for marker in self.markers() {
            let _ = fs::remove_file(marker);
        }
    }
}

#[cfg(unix)]
#[test]
fn no_external_diff_textconv_or_clean_filter_ever_runs() {
    if isolated("no_external_diff_textconv_or_clean_filter_ever_runs") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let hostile = hostile(&base);
    // Control: plain git runs the external diff and the textconv driver.
    let control = Command::new("git")
        .arg("-C")
        .arg(&hostile.repository)
        .args(["diff", "--", "a.txt"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        control.status.success(),
        "{}",
        String::from_utf8_lossy(&control.stderr)
    );
    assert!(hostile.external.exists(), "control: external diff runs");
    let control = Command::new("git")
        .arg("-C")
        .arg(&hostile.repository)
        .args(["diff", "--no-ext-diff", "--", "a.txt"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(control.status.success());
    assert!(hostile.textconv.exists(), "control: textconv runs");
    assert!(hostile.filter.exists(), "control: the clean filter runs");
    hostile.clear();

    for runner in [
        GitRunner::new(),
        GitRunner::with_limits("git", GitLimits::UNBOUNDED),
    ] {
        for (side, path) in [
            (DiffSide::WorkingTree, "a.txt"),
            (DiffSide::WorkingTree, "fresh.txt"),
            (DiffSide::Staged, "fresh.txt"),
            (DiffSide::Untracked, "untracked.txt"),
        ] {
            let read = runner.read_diff(&hostile.repository, &request(side, path));
            assert!(
                matches!(read, GitDiffRead::Ready(_)),
                "{side:?} {path}: {read:?}"
            );
        }
    }
    for marker in hostile.markers() {
        assert!(!marker.exists(), "{} ran", marker.display());
    }
    // The raw text difference shows, not a conversion of it.
    let diff = ready(
        GitRunner::new().read_diff(&hostile.repository, &request(DiffSide::Staged, "fresh.txt")),
    );
    assert_eq!(changed(&hunks(&diff)[0], DiffLineKind::Added), ["fresh"]);
}

/// Re-run this binary with the child-only test below, started with
/// variables a diff must not honor.
#[cfg(unix)]
#[test]
fn inherited_git_variables_do_not_reach_the_diff() {
    use isolated_home::bounded_child::BoundedOutput as _;

    if isolated("inherited_git_variables_do_not_reach_the_diff") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = init_repository(&base);
    fs::write(repository.join("a.txt"), "changed\n").unwrap();
    let (external, external_marker) = marker_script(&base, "env-external");
    let config = base.join("evil-config");
    fs::write(
        &config,
        format!(
            "[diff]\n\texternal = {}\n[core]\n\tfsmonitor = {}\n",
            external.display(),
            external.display()
        ),
    )
    .unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "child_reads_a_diff_with_hostile_environment",
            "--nocapture",
        ])
        .env("MADE_DIFF_CHILD", repository.as_os_str())
        .env("GIT_EXTERNAL_DIFF", &external)
        .env("GIT_DIFF_OPTS", "--output=/dev/null")
        .env("GIT_DIR", base.join("nowhere"))
        .env("GIT_WORK_TREE", base.join("nowhere"))
        .env("GIT_CONFIG_GLOBAL", &config)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "diff.external")
        .env("GIT_CONFIG_VALUE_0", &external)
        .env("GIT_GLOB_PATHSPECS", "1")
        .bounded_output(None);
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !external_marker.exists(),
        "an inherited variable ran a program"
    );
}

#[test]
fn child_reads_a_diff_with_hostile_environment() {
    let Some(repository) = std::env::var_os("MADE_DIFF_CHILD") else {
        return;
    };
    isolated_home::private_home::require();
    let repository = PathBuf::from(repository);
    let diff =
        ready(GitRunner::new().read_diff(&repository, &request(DiffSide::WorkingTree, "a.txt")));
    assert_eq!(changed(&hunks(&diff)[0], DiffLineKind::Added), ["changed"]);
    let untracked_name = repository.join("star*.txt");
    fs::write(&untracked_name, "s\n").unwrap();
    let diff =
        ready(GitRunner::new().read_diff(&repository, &request(DiffSide::Untracked, "star*.txt")));
    assert_eq!(changed(&hunks(&diff)[0], DiffLineKind::Added), ["s"]);
}

// --- filter-driver rules on working-tree diffs ------------------------------

/// Make the diff re-hash `a.txt` without changing its content.
#[cfg(unix)]
fn touch(repository: &Path, name: &str, stamp: &str) {
    assert!(Command::new("touch")
        .args(["-t", stamp])
        .arg(repository.join(name))
        .status()
        .unwrap()
        .success());
}

#[cfg(unix)]
#[test]
fn a_local_scope_clean_filter_is_not_run_for_working_tree_diffs() {
    if isolated("a_local_scope_clean_filter_is_not_run_for_working_tree_diffs") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = init_repository(&base);
    let (filter, marker) = marker_script(&base, "local-filter");
    git_run(
        &repository,
        &["config", "filter.evil.clean", filter.to_str().unwrap()],
    );
    git_run(
        &repository,
        &["config", "filter.evil.process", filter.to_str().unwrap()],
    );
    git_run(&repository, &["config", "filter.evil.required", "true"]);
    fs::write(
        repository.join(".git/info/attributes"),
        "*.txt filter=evil\n",
    )
    .unwrap();
    touch(&repository, "a.txt", "202001010000");
    let control = Command::new("git")
        .arg("-C")
        .arg(&repository)
        .args(["diff", "--exit-code", "--", "a.txt"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .unwrap();
    assert!(marker.exists(), "control: plain git runs the filter");
    let _ = control;
    fs::remove_file(&marker).unwrap();

    let runner = GitRunner::new();
    touch(&repository, "a.txt", "202001010001");
    assert!(matches!(
        runner.read_diff(&repository, &request(DiffSide::WorkingTree, "a.txt")),
        GitDiffRead::Ready(_)
    ));
    fs::write(repository.join("u.txt"), "u\n").unwrap();
    assert!(matches!(
        runner.read_diff(&repository, &request(DiffSide::Untracked, "u.txt")),
        GitDiffRead::Ready(_)
    ));
    assert!(!marker.exists(), "the repository's filter ran");
}

#[cfg(unix)]
#[test]
fn a_global_filter_driver_keeps_running_for_working_tree_diffs() {
    if isolated("a_global_filter_driver_keeps_running_for_working_tree_diffs") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let home = base.join("home");
    fs::create_dir_all(home.join("xdg")).unwrap();
    let global_marker = base.join("global-marker");
    let upper = script(
        &base,
        "upper.sh",
        &format!(
            "#!/bin/sh\necho ran >> '{}'\ntr a-z A-Z\n",
            global_marker.display()
        ),
    );
    fs::write(
        home.join(".gitconfig"),
        format!(
            "[filter \"up\"]\n\tclean = {}\n\tsmudge = cat\n\trequired = true\n",
            upper.display()
        ),
    )
    .unwrap();
    let wrapper = script(
        &base,
        "home-git.sh",
        &format!(
            "#!/bin/sh\nHOME='{home}' XDG_CONFIG_HOME='{home}/xdg' exec git \"$@\"\n",
            home = home.display()
        ),
    );
    let repository = init_repository(&base);
    fs::write(repository.join(".gitattributes"), "*.up filter=up\n").unwrap();
    fs::write(repository.join("a.up"), "abc\n").unwrap();
    for args in [
        &["add", ".gitattributes", "a.up"][..],
        &["commit", "-q", "-m", "up"],
    ] {
        let status = Command::new("git")
            .arg("-C")
            .arg(&repository)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
            .args(args)
            .env_remove("GIT_CONFIG_GLOBAL")
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join("xdg"))
            .status()
            .unwrap();
        assert!(status.success());
    }
    let _ = fs::remove_file(&global_marker);
    touch(&repository, "a.up", "202001010000");
    let runner = GitRunner::with_limits(&wrapper, GitLimits::BOUNDED);
    let diff = ready(runner.read_diff(&repository, &request(DiffSide::WorkingTree, "a.up")));
    assert_eq!(
        diff.content,
        DiffContent::NoChanges,
        "the trusted clean filter normalizes the touched file"
    );
    assert!(global_marker.exists(), "the user's global filter ran");
}

#[cfg(unix)]
#[test]
fn old_git_neutralizes_every_driver_and_unreadable_scopes_fail_closed() {
    if isolated("old_git_neutralizes_every_driver_and_unreadable_scopes_fail_closed") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = init_repository(&base);
    let (filter, marker) = marker_script(&base, "old-filter");
    git_run(
        &repository,
        &["config", "filter.evil.clean", filter.to_str().unwrap()],
    );
    fs::write(
        repository.join(".git/info/attributes"),
        "*.txt filter=evil\n",
    )
    .unwrap();
    fs::write(repository.join("a.txt"), "changed\n").unwrap();
    let log = base.join("argv.log");
    // Git before 2.26 rejects `--show-scope`; everything else is real git.
    let old_git = script(
        &base,
        "old-git.sh",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\ncase \"$*\" in *--show-scope*) echo 'error: unknown option `show-scope'\"'\"'' >&2; exit 129 ;; esac\nexec git \"$@\"\n",
            log = log.display()
        ),
    );
    let runner = GitRunner::with_limits(&old_git, GitLimits::BOUNDED);
    let diff = ready(runner.read_diff(&repository, &request(DiffSide::WorkingTree, "a.txt")));
    assert_eq!(changed(&hunks(&diff)[0], DiffLineKind::Added), ["changed"]);
    assert!(!marker.exists(), "an old git ran a driver");
    let logged = fs::read_to_string(&log).unwrap();
    let diff_line = logged
        .lines()
        .find(|line| line.contains(" diff --no-ext-diff"))
        .unwrap_or_else(|| panic!("{logged}"));
    for setting in [
        "-c filter.evil.clean= ",
        "-c filter.evil.process= ",
        "-c filter.evil.required=false ",
    ] {
        assert!(diff_line.contains(setting), "{diff_line}");
    }

    // The scope read fails for another reason: the diff does not run.
    let log = base.join("argv-failing.log");
    let failing = script(
        &base,
        "scope-fails.sh",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\ncase \"$*\" in *--get-regexp*) echo 'fatal: bad config line 3' >&2; exit 128 ;; esac\nexec git \"$@\"\n",
            log = log.display()
        ),
    );
    let runner = GitRunner::with_limits(&failing, GitLimits::BOUNDED);
    for side in [DiffSide::WorkingTree, DiffSide::Untracked] {
        assert!(
            matches!(
                runner.read_diff(&repository, &request(side, "a.txt")),
                GitDiffRead::Unavailable { .. }
            ),
            "{side:?}"
        );
    }
    let logged = fs::read_to_string(&log).unwrap();
    assert!(
        !logged.lines().any(|line| line.contains(" diff ")),
        "a diff ran after the scope read failed: {logged}"
    );
    // The staged comparison never reads the working tree, so it does not
    // depend on the driver scopes.
    assert!(matches!(
        runner.read_diff(&repository, &request(DiffSide::Staged, "a.txt")),
        GitDiffRead::Ready(_)
    ));
}

#[cfg(unix)]
#[test]
fn a_diff_never_runs_a_repository_fsmonitor_or_enters_a_submodule() {
    if isolated("a_diff_never_runs_a_repository_fsmonitor_or_enters_a_submodule") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let (outer, submodule, _, _) = submodule_repository(&base);
    let (hook, marker) = marker_script(&base, "fsmonitor");
    git_run(
        &outer,
        &["config", "core.fsmonitor", hook.to_str().unwrap()],
    );
    git_run(
        &submodule,
        &["config", "core.fsmonitor", hook.to_str().unwrap()],
    );
    git_run(&outer, &["config", "diff.submodule", "log"]);
    git_run(&outer, &["config", "submodule.sm.ignore", "none"]);
    fs::write(submodule.join("s.txt"), "dirty\n").unwrap();
    fs::write(outer.join("a.txt"), "changed\n").unwrap();
    let runner = GitRunner::new();
    let diff = ready(runner.read_diff(&outer, &request(DiffSide::WorkingTree, "a.txt")));
    assert!(matches!(diff.content, DiffContent::Text(_)));
    let sm = ready(runner.read_diff(&outer, &request(DiffSide::WorkingTree, "sm")));
    assert!(
        matches!(sm.content, DiffContent::Submodule { .. }),
        "{sm:?}"
    );
    assert!(!marker.exists(), "an fsmonitor hook ran");
}

// --- the parser, on hostile text --------------------------------------------

#[test]
fn the_parser_follows_hunk_lengths_not_line_prefixes() {
    // A removed line `-- x` and an added line `++ y` look like file headers,
    // and a context line may even read like a section start. Lengths decide,
    // and CRLF content survives.
    let text = "diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@ fn main()\n--- x\n+++ y\n diff --git a/z b/z\r\n";
    let diff = made_remote::git_diff::parse_diff(text, false);
    let DiffContent::Text(hunks) = diff.content else {
        panic!("text expected");
    };
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0].section, "fn main()");
    let texts: Vec<_> = hunks[0]
        .lines
        .iter()
        .map(|line| (line.kind, line.text.as_str()))
        .collect();
    assert_eq!(
        texts,
        vec![
            (DiffLineKind::Removed, "-- x"),
            (DiffLineKind::Added, "++ y"),
            (DiffLineKind::Context, "diff --git a/z b/z\r"),
        ]
    );
}

#[test]
fn the_parser_unquotes_renamed_paths_and_ignores_garbage() {
    let text = "diff --git \"a/t\\tab\" \"b/\\303\\251\"\nsimilarity index 100%\nrename from \"t\\tab\"\nrename to \"\\303\\251\"\n";
    let diff = made_remote::git_diff::parse_diff(text, true);
    assert_eq!(
        diff.status,
        DiffStatus::Renamed {
            from: "t\tab".into(),
            to: "é".into()
        }
    );
    for garbage in [
        "",
        "not a diff\n",
        "@@ -x +y @@\n",
        "diff --git a b\n@@ -1 +1 @@\n",
    ] {
        let diff = made_remote::git_diff::parse_diff(garbage, false);
        assert!(
            matches!(diff.content, DiffContent::NoChanges | DiffContent::Text(_)),
            "{garbage:?}"
        );
    }
}

// --- review findings: untracked targets and errors ---------------------------------

#[cfg(unix)]
#[test]
fn an_untracked_diff_that_reports_an_error_is_unavailable_not_a_diff() {
    if isolated("an_untracked_diff_that_reports_an_error_is_unavailable_not_a_diff") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = init_repository(&base);
    fs::write(repository.join("u.txt"), "u\n").unwrap();
    // `diff --no-index` exits 1 for a difference, and also when it could not
    // read a file: stdout may hold a partial diff, stderr says why.
    let erroring = script(
        &base,
        "erroring-git.sh",
        "#!/bin/sh\ncase \"$*\" in *--no-index*) echo 'diff --git a/u.txt b/u.txt'; echo 'error: open(\"u.txt\"): Permission denied' >&2; exit 1 ;; esac\nexec git \"$@\"\n",
    );
    let runner = GitRunner::with_limits(&erroring, GitLimits::BOUNDED);
    assert!(matches!(
        runner.read_diff(&repository, &request(DiffSide::Untracked, "u.txt")),
        GitDiffRead::Unavailable { .. }
    ));
    // A real difference still reads.
    assert!(matches!(
        GitRunner::new().read_diff(&repository, &request(DiffSide::Untracked, "u.txt")),
        GitDiffRead::Ready(_)
    ));
}

#[cfg(unix)]
#[test]
fn untracked_targets_that_are_not_regular_files_or_symlinks_never_reach_git() {
    if isolated("untracked_targets_that_are_not_regular_files_or_symlinks_never_reach_git") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = init_repository(&base);
    assert!(Command::new("mkfifo")
        .arg(repository.join("pipe"))
        .status()
        .unwrap()
        .success());
    fs::create_dir(repository.join("folder")).unwrap();
    std::os::unix::fs::symlink("a.txt", repository.join("link")).unwrap();
    let log = base.join("argv.log");
    let logging = script(
        &base,
        "logging-git",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n",
            log.display()
        ),
    );
    // A FIFO would block git until the deadline.
    let runner = GitRunner::with_limits(
        &logging,
        GitLimits {
            deadline: Some(std::time::Duration::from_secs(4)),
            max_output_bytes: Some(MAX_DIFF_BYTES),
        },
    );
    for name in ["pipe", "folder"] {
        let started = std::time::Instant::now();
        assert!(
            matches!(
                runner.read_diff(&repository, &request(DiffSide::Untracked, name)),
                GitDiffRead::Unavailable { .. }
            ),
            "{name}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "{name} was handed to git"
        );
    }
    assert!(
        !log.exists() || !fs::read_to_string(&log).unwrap().contains("--no-index"),
        "git was started for a target that is not a file"
    );
    // A symlink is diffed as the link.
    assert!(matches!(
        runner.read_diff(&repository, &request(DiffSide::Untracked, "link")),
        GitDiffRead::Ready(_)
    ));
}

#[test]
fn an_untracked_file_that_vanished_is_no_changes() {
    if isolated("an_untracked_file_that_vanished_is_no_changes") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = init_repository(temp.path());
    fs::write(repository.join("gone.txt"), "g\n").unwrap();
    fs::remove_file(repository.join("gone.txt")).unwrap();
    let diff =
        ready(GitRunner::new().read_diff(&repository, &request(DiffSide::Untracked, "gone.txt")));
    assert_eq!(diff.content, DiffContent::NoChanges);
}
