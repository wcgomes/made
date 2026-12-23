//! Branch reads and the hardened branch writes with real temporary repositories.

#[path = "../../made-app/tests/isolated_home/mod.rs"]
mod isolated_home;

use isolated_home::isolated;

#[cfg(unix)]
use made_remote::git::GitLimits;
use made_remote::git::{is_read_only_git_args, GitCommand, GitRunner, READ_ONLY_GIT_ARGUMENTS};
use made_remote::git_branch::{
    is_branch_write_args, BranchList, BranchListRead, BranchOutcome, BranchWrite,
    BRANCH_WRITE_ARGUMENTS, MAX_MESSAGE_CHARS,
};
#[cfg(unix)]
use made_remote::git_branch::{WriteControl, FILE_FILTERS_MESSAGE};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
#[cfg(unix)]
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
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
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_CONFIG_COUNT")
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

/// Succeeds or not, returning the exit state and combined output.
#[cfg(unix)]
fn git_try(directory: &Path, args: &[&str]) -> (bool, String) {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    (
        output.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
}

/// `main` (current, tracking `origin/main`), `fix-b` (merged) and
/// `feature/a` (one commit ahead, changing `b.txt`); remote-tracking refs
/// `origin/HEAD`, `origin/main`, `origin/rfeature` (at `feature/a`),
/// `upstream/rfeature` and `upstream/fix-b`, none of which was ever fetched.
fn fixture(base: &Path) -> PathBuf {
    let repository = base.join("repo");
    fs::create_dir_all(&repository).unwrap();
    git_run(&repository, &["init", "-q", "-b", "main"]);
    // Whatever the configuration of the host says.
    git_run(&repository, &["config", "core.autocrlf", "false"]);
    fs::write(repository.join("a.txt"), "one\n").unwrap();
    fs::write(repository.join("b.txt"), "two\n").unwrap();
    git_run(&repository, &["add", "-A"]);
    git_run(&repository, &["commit", "-q", "-m", "first"]);
    git_run(&repository, &["branch", "fix-b"]);
    git_run(&repository, &["switch", "-q", "-c", "feature/a"]);
    fs::write(repository.join("b.txt"), "feature\n").unwrap();
    git_run(&repository, &["commit", "-q", "-am", "feature work"]);
    git_run(&repository, &["switch", "-q", "main"]);
    for remote in ["origin", "upstream"] {
        git_run(
            &repository,
            &[
                "config",
                &format!("remote.{remote}.url"),
                "https://example.invalid/never-contacted.git",
            ],
        );
        git_run(
            &repository,
            &[
                "config",
                &format!("remote.{remote}.fetch"),
                &format!("+refs/heads/*:refs/remotes/{remote}/*"),
            ],
        );
    }
    let main = git_run(&repository, &["rev-parse", "main"]);
    let feature = git_run(&repository, &["rev-parse", "feature/a"]);
    for (name, commit) in [
        ("origin/main", &main),
        ("origin/rfeature", &feature),
        ("upstream/rfeature", &feature),
        ("upstream/fix-b", &main),
    ] {
        git_run(
            &repository,
            &["update-ref", &format!("refs/remotes/{name}"), commit],
        );
    }
    git_run(
        &repository,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    git_run(
        &repository,
        &["branch", "--set-upstream-to=origin/main", "main"],
    );
    repository
}

fn list(runner: &GitRunner, repository: &Path) -> BranchList {
    match runner.read_branches(repository) {
        BranchListRead::Ready(list) => list,
        other => panic!("expected the branch list, got {other:?}"),
    }
}

fn local_names(list: &BranchList) -> Vec<&str> {
    list.locals
        .iter()
        .map(|branch| branch.name.as_str())
        .collect()
}

fn remote_names(list: &BranchList) -> Vec<String> {
    list.remotes
        .iter()
        .map(|branch| format!("{}/{}", branch.remote, branch.name))
        .collect()
}

fn switch(name: &str) -> BranchWrite {
    BranchWrite::Switch { name: name.into() }
}
fn create(name: &str) -> BranchWrite {
    BranchWrite::Create { name: name.into() }
}
fn delete(name: &str) -> BranchWrite {
    BranchWrite::Delete { name: name.into() }
}
fn remote(remote: &str, name: &str) -> BranchWrite {
    BranchWrite::SwitchRemote {
        remote: remote.into(),
        name: name.into(),
    }
}

fn head(repository: &Path) -> String {
    git_run(repository, &["rev-parse", "--abbrev-ref", "HEAD"])
}

fn branches(repository: &Path) -> String {
    git_run(
        repository,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads",
        ],
    )
}

fn refused_message(outcome: BranchOutcome) -> String {
    match outcome {
        BranchOutcome::Refused { message } => message,
        other => panic!("expected git's refusal, got {other:?}"),
    }
}

#[cfg(unix)]
fn script(base: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = base.join(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A program that records that it ran and fails. It never reads its input, so
/// a transport, editor or prompt that wrongly starts cannot hang a test.
#[cfg(unix)]
fn marker_script(base: &Path, name: &str) -> (PathBuf, PathBuf) {
    let marker = base.join(format!("{name}.marker"));
    let path = script(
        base,
        name,
        &format!("#!/bin/sh\necho ran >> '{}'\nexit 1\n", marker.display()),
    );
    (path, marker)
}

/// A filter driver that records that it ran and passes its input through.
#[cfg(unix)]
fn filter_script(base: &Path, name: &str) -> (PathBuf, PathBuf) {
    let marker = base.join(format!("{name}.marker"));
    let path = script(
        base,
        name,
        &format!("#!/bin/sh\necho ran >> '{}'\ncat\n", marker.display()),
    );
    (path, marker)
}

// --- the closed sets -----------------------------------------------------------

#[test]
fn the_branch_reads_join_the_closed_read_set_and_stay_read_only() {
    assert_eq!(GitCommand::ALL.len(), 31);
    assert_eq!(GitCommand::ALL.len(), READ_ONLY_GIT_ARGUMENTS.len());
    for command in [
        GitCommand::BranchList,
        GitCommand::BranchCurrent,
        GitCommand::RemoteList,
        GitCommand::HookConfig,
    ] {
        assert!(GitCommand::ALL.contains(&command));
        assert!(is_read_only_git_args(command.args()), "{}", command.label());
        assert!(!command.takes_operands());
    }
    assert_eq!(
        GitCommand::BranchCurrent.args(),
        &["symbolic-ref", "--short", "-q", "HEAD"]
    );
    assert_eq!(GitCommand::BranchList.args()[0], "for-each-ref");
    assert_eq!(GitCommand::RemoteList.args(), &["remote"]);
    assert_eq!(
        GitCommand::HookConfig.args(),
        &["config", "--name-only", "--get-regexp", r"^hook\."]
    );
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
        // A read never carries an option that writes a ref.
        for forbidden in ["-d", "-D", "--delete", "-m", "-c", "-C", "--create"] {
            assert!(
                !(args[0] == "symbolic-ref" && args.contains(&forbidden)),
                "{args:?}"
            );
        }
    }
}

#[test]
fn the_write_set_is_exactly_switch_create_and_delete() {
    assert_eq!(BRANCH_WRITE_ARGUMENTS.len(), 5);
    let verbs: Vec<_> = BRANCH_WRITE_ARGUMENTS.iter().map(|args| args[0]).collect();
    assert_eq!(verbs, ["switch", "switch", "switch", "branch", "branch"]);
    for args in BRANCH_WRITE_ARGUMENTS {
        assert!(is_branch_write_args(args));
        assert!(!is_read_only_git_args(args), "{args:?} is also a read");
        for forbidden in [
            "--force",
            "-f",
            "-C",
            "--discard-changes",
            "--merge",
            "-m",
            "--orphan",
            "--detach",
            "--recurse-submodules",
            "--delete",
            "--move",
            "--copy",
            "--set-upstream-to",
            "--unset-upstream",
            "--edit-description",
        ] {
            assert!(!args.contains(&forbidden), "{args:?} contains {forbidden}");
        }
        // `git switch` of git 2.24 to 2.43 does not take `--end-of-options`:
        // names are validated not to start with a dash instead. Only `branch`
        // keeps the separator.
        assert_eq!(
            args.contains(&"--end-of-options"),
            args[0] == "branch",
            "{args:?}"
        );
        assert!(args.contains(&"--quiet") || args[0] == "branch");
    }
    assert!(BRANCH_WRITE_ARGUMENTS
        .iter()
        .any(|args| *args == ["branch", "-d", "--end-of-options"]));
    assert!(BRANCH_WRITE_ARGUMENTS
        .iter()
        .any(|args| *args == ["branch", "-D", "--end-of-options"]));
    assert!(BRANCH_WRITE_ARGUMENTS
        .iter()
        .all(|args| !args.contains(&"--no-recurse-submodules") || args[0] == "switch"));
    // Nothing else is a branch write.
    for args in [
        &["branch", "-D", "x"][..],
        &["branch", "--force", "x"],
        &["branch", "-d", "x"],
        &["switch", "--force", "x"],
        &["switch", "--discard-changes", "x"],
        &["checkout", "x"],
        &["reset", "--hard"],
        &["commit", "-m", "x"],
        &["stash"],
        &["fetch"],
        &["push"],
        &["add", "."],
        &["worktree", "add", "/tmp/x"],
        &["tag", "x"],
    ] {
        assert!(!is_branch_write_args(args), "{args:?}");
    }
}

// --- the branch list --------------------------------------------------------------

#[test]
fn the_list_has_local_and_remote_tracking_branches_without_fetching() {
    if isolated("the_list_has_local_and_remote_tracking_branches_without_fetching") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let list = list(&GitRunner::new(), &repository);
    assert_eq!(list.current.as_deref(), Some("main"));
    assert_eq!(local_names(&list), ["main", "feature/a", "fix-b"]);
    assert_eq!(
        remote_names(&list),
        [
            "origin/main",
            "origin/rfeature",
            "upstream/fix-b",
            "upstream/rfeature"
        ],
        "the symbolic origin/HEAD is excluded"
    );
    let main = &list.locals[0];
    assert_eq!(main.upstream.as_deref(), Some("refs/remotes/origin/main"));
    assert_eq!(list.locals[1].upstream, None);
    assert_eq!(list.remotes[1].remote, "origin");
    assert_eq!(list.remotes[1].name, "rfeature");
}

#[test]
fn a_detached_head_marks_no_branch_current_and_an_unborn_one_is_listed() {
    if isolated("a_detached_head_marks_no_branch_current_and_an_unborn_one_is_listed") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    git_run(&repository, &["switch", "-q", "--detach", "HEAD"]);
    let detached = list(&GitRunner::new(), &repository);
    assert_eq!(detached.current, None);
    assert_eq!(local_names(&detached), ["feature/a", "fix-b", "main"]);

    let fresh = temp.path().join("fresh");
    fs::create_dir_all(&fresh).unwrap();
    git_run(&fresh, &["init", "-q", "-b", "trunk"]);
    let unborn = list(&GitRunner::new(), &fresh);
    assert_eq!(unborn.current.as_deref(), Some("trunk"));
    assert_eq!(local_names(&unborn), ["trunk"]);
    // Git refuses to switch away from a branch that has no commit.
    let outcome = GitRunner::new().write_branch(&fresh, &switch("trunk"));
    assert!(
        !matches!(outcome, BranchOutcome::Unavailable { .. }),
        "{outcome:?}"
    );
}

#[test]
fn the_current_branch_leads_the_list_even_when_it_sorts_last() {
    if isolated("the_current_branch_leads_the_list_even_when_it_sorts_last") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    git_run(&repository, &["switch", "-q", "fix-b"]);
    let list = list(&GitRunner::new(), &repository);
    assert_eq!(local_names(&list), ["fix-b", "feature/a", "main"]);
}

#[test]
fn a_failed_list_read_is_unavailable() {
    if isolated("a_failed_list_read_is_unavailable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let plain = temp.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    assert!(matches!(
        GitRunner::new().read_branches(&plain),
        BranchListRead::Unavailable { .. }
    ));
    assert!(matches!(
        GitRunner::with_program(temp.path().join("no-such-git")).read_branches(&plain),
        BranchListRead::Unavailable { .. }
    ));
}

#[cfg(unix)]
#[test]
fn listing_never_fetches_or_runs_a_repository_program() {
    if isolated("listing_never_fetches_or_runs_a_repository_program") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let (hook, marker) = marker_script(&base, "list-hook");
    git_run(
        &repository,
        &["config", "core.fsmonitor", hook.to_str().unwrap()],
    );
    git_run(
        &repository,
        &["config", "remote.origin.uploadpack", hook.to_str().unwrap()],
    );
    git_run(
        &repository,
        &["config", "core.sshCommand", hook.to_str().unwrap()],
    );
    let log = base.join("argv.log");
    let logging = script(
        &base,
        "logging-git",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n",
            log.display()
        ),
    );
    let before = git_run(&repository, &["for-each-ref"]);
    let runner = GitRunner::with_limits(&logging, GitLimits::BOUNDED);
    let list = list(&runner, &repository);
    assert_eq!(local_names(&list).len(), 3);
    assert!(!marker.exists(), "a repository program ran for the list");
    let logged = fs::read_to_string(&log).unwrap();
    for verb in [" fetch", " pull", " ls-remote", " remote update"] {
        assert!(!logged.contains(verb), "{logged}");
    }
    for line in logged.lines() {
        let (_, rest) = line.split_once(" -C ").expect(line);
        assert!(
            READ_ONLY_GIT_ARGUMENTS
                .iter()
                .any(|args| rest.ends_with(&format!(" {}", args.join(" ")))),
            "{line}"
        );
    }
    assert_eq!(
        git_run(&repository, &["for-each-ref"]),
        before,
        "no ref moved"
    );
}

// --- switch -------------------------------------------------------------------------

/// The line endings the user chose are part of a file's content on disk.
#[test]
fn a_switch_writes_the_line_endings_the_user_chose() {
    if isolated("a_switch_writes_the_line_endings_the_user_chose") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    git_run(&repository, &["config", "core.autocrlf", "true"]);
    assert_eq!(
        GitRunner::new().write_branch(&repository, &switch("feature/a")),
        BranchOutcome::Done
    );
    assert_eq!(
        fs::read_to_string(repository.join("b.txt")).unwrap(),
        "feature\r\n"
    );
    assert_eq!(git_run(&repository, &["status", "--porcelain"]), "");
}

#[test]
fn switching_updates_the_head_and_the_working_tree() {
    if isolated("switching_updates_the_head_and_the_working_tree") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let runner = GitRunner::new();
    assert_eq!(
        runner.write_branch(&repository, &switch("feature/a")),
        BranchOutcome::Done
    );
    assert_eq!(head(&repository), "feature/a");
    assert_eq!(
        fs::read_to_string(repository.join("b.txt")).unwrap(),
        "feature\n"
    );
    assert_eq!(
        runner.write_branch(&repository, &switch("main")),
        BranchOutcome::Done
    );
    assert_eq!(
        fs::read_to_string(repository.join("b.txt")).unwrap(),
        "two\n"
    );
}

#[test]
fn a_dirty_tree_is_never_forced_stashed_or_discarded() {
    if isolated("a_dirty_tree_is_never_forced_stashed_or_discarded") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let runner = GitRunner::new();
    // `b.txt` differs on feature/a, so git refuses; `a.txt` does not.
    fs::write(repository.join("b.txt"), "local edit\n").unwrap();
    let before = branches(&repository);
    let message = refused_message(runner.write_branch(&repository, &switch("feature/a")));
    assert!(
        message.contains("local changes") && message.contains("b.txt"),
        "{message}"
    );
    assert!(message.chars().count() <= MAX_MESSAGE_CHARS);
    assert!(!message.contains('\n') && !message.contains('\t'));
    assert_eq!(head(&repository), "main");
    assert_eq!(
        fs::read_to_string(repository.join("b.txt")).unwrap(),
        "local edit\n"
    );
    assert_eq!(branches(&repository), before);
    assert_eq!(
        git_run(&repository, &["stash", "list"]),
        "",
        "nothing stashed"
    );

    // Changes git can carry across succeed and stay.
    fs::write(repository.join("b.txt"), "two\n").unwrap();
    fs::write(repository.join("a.txt"), "carried\n").unwrap();
    assert_eq!(
        runner.write_branch(&repository, &switch("feature/a")),
        BranchOutcome::Done
    );
    assert_eq!(
        fs::read_to_string(repository.join("a.txt")).unwrap(),
        "carried\n"
    );
}

#[test]
fn a_branch_checked_out_in_another_worktree_is_refused_for_switch_and_delete() {
    if isolated("a_branch_checked_out_in_another_worktree_is_refused_for_switch_and_delete") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let linked = temp.path().join("linked");
    git_run(
        &repository,
        &[
            "worktree",
            "add",
            "-q",
            linked.to_str().unwrap(),
            "feature/a",
        ],
    );
    let runner = GitRunner::new();
    let before = branches(&repository);
    let switched = refused_message(runner.write_branch(&repository, &switch("feature/a")));
    assert!(switched.contains("feature/a"), "{switched}");
    let deleted = refused_message(runner.write_branch(&repository, &delete("feature/a")));
    assert!(deleted.contains("feature/a"), "{deleted}");
    assert_eq!(branches(&repository), before);
    assert_eq!(head(&repository), "main");
}

#[test]
fn switching_to_a_name_that_is_not_a_local_branch_creates_nothing() {
    if isolated("switching_to_a_name_that_is_not_a_local_branch_creates_nothing") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let before = branches(&repository);
    let runner = GitRunner::new();
    // `--no-guess`: `rfeature` exists only as origin/rfeature.
    assert!(matches!(
        runner.write_branch(&repository, &switch("rfeature")),
        BranchOutcome::Refused { .. }
    ));
    assert_eq!(branches(&repository), before);
}

// --- delete ---------------------------------------------------------------------------

#[test]
fn only_a_merged_branch_is_deleted_and_never_forced() {
    if isolated("only_a_merged_branch_is_deleted_and_never_forced") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let runner = GitRunner::new();
    assert_eq!(
        runner.write_branch(&repository, &delete("fix-b")),
        BranchOutcome::Done
    );
    assert!(!local_names(&list(&runner, &repository)).contains(&"fix-b"));
    let message = refused_message(runner.write_branch(&repository, &delete("feature/a")));
    assert!(message.contains("not fully merged"), "{message}");
    assert!(local_names(&list(&runner, &repository)).contains(&"feature/a"));
    // The current branch is refused by git, not deleted.
    let current = refused_message(runner.write_branch(&repository, &delete("main")));
    assert!(current.contains("main"), "{current}");
    assert!(local_names(&list(&runner, &repository)).contains(&"main"));
    assert_eq!(head(&repository), "main");
}

// --- create -----------------------------------------------------------------------------

#[test]
fn create_makes_the_branch_at_head_and_keeps_uncommitted_changes() {
    if isolated("create_makes_the_branch_at_head_and_keeps_uncommitted_changes") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let runner = GitRunner::new();
    fs::write(repository.join("a.txt"), "uncommitted\n").unwrap();
    let main = git_run(&repository, &["rev-parse", "HEAD"]);
    assert_eq!(
        runner.write_branch(&repository, &create("topic")),
        BranchOutcome::Done
    );
    assert_eq!(head(&repository), "topic");
    assert_eq!(git_run(&repository, &["rev-parse", "topic"]), main);
    assert_eq!(
        fs::read_to_string(repository.join("a.txt")).unwrap(),
        "uncommitted\n"
    );
    // No upstream is invented for a branch made at the current commit.
    let created = list(&runner, &repository);
    assert_eq!(
        created
            .locals
            .iter()
            .find(|b| b.name == "topic")
            .unwrap()
            .upstream,
        None
    );

    git_run(&repository, &["switch", "-q", "--detach", "feature/a"]);
    assert_eq!(
        runner.write_branch(&repository, &create("topic-2")),
        BranchOutcome::Done
    );
    assert_eq!(head(&repository), "topic-2");
    assert_eq!(
        git_run(&repository, &["rev-parse", "topic-2"]),
        git_run(&repository, &["rev-parse", "feature/a"])
    );
    assert_eq!(
        fs::read_to_string(repository.join("a.txt")).unwrap(),
        "uncommitted\n"
    );
}

#[test]
fn invalid_branch_names_are_refused_with_nothing_written() {
    if isolated("invalid_branch_names_are_refused_with_nothing_written") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let runner = GitRunner::new();
    let before = branches(&repository);
    for name in [
        "",
        "bad..name",
        "-x",
        "--force",
        "a b",
        "x~1",
        "main",
        "end.lock",
        "/lead",
    ] {
        let outcome = runner.write_branch(&repository, &create(name));
        assert!(
            matches!(
                outcome,
                BranchOutcome::Invalid { .. } | BranchOutcome::Refused { .. }
            ),
            "{name:?}: {outcome:?}"
        );
        assert_eq!(branches(&repository), before, "{name:?}");
        assert_eq!(head(&repository), "main", "{name:?}");
    }
    // Names that begin with `-` never reach git as options, for any write.
    for write in [switch("-x"), delete("--force"), remote("origin", "-x")] {
        assert!(
            matches!(
                runner.write_branch(&repository, &write),
                BranchOutcome::Invalid { .. } | BranchOutcome::Refused { .. }
            ),
            "{write:?}"
        );
    }
    assert_eq!(branches(&repository), before);
}

#[cfg(unix)]
#[test]
fn hostile_names_are_passed_literally_and_each_operation_acts_on_that_branch() {
    if isolated("hostile_names_are_passed_literally_and_each_operation_acts_on_that_branch") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let marker = base.join("owned");
    let runner = GitRunner::new();
    let names = [
        format!("x;touch-{}", marker.display()).replace('/', "_"),
        "$(touch-owned)".to_owned(),
        "`touch-owned`".to_owned(),
        "a&b|c>d".to_owned(),
        "caf\u{e9}-\u{4e2d}\u{6587}".to_owned(),
        "rtl-\u{202e}gnp".to_owned(),
        "n".repeat(200),
        "feature/a-sub".to_owned(),
    ];
    for name in &names {
        assert_eq!(
            runner.write_branch(&repository, &create(name)),
            BranchOutcome::Done,
            "{name:?}"
        );
        assert_eq!(head(&repository), *name);
        assert_eq!(
            runner.write_branch(&repository, &switch("main")),
            BranchOutcome::Done
        );
        assert!(local_names(&list(&runner, &repository)).contains(&name.as_str()));
        assert_eq!(
            runner.write_branch(&repository, &switch(name)),
            BranchOutcome::Done,
            "{name:?}"
        );
        assert_eq!(head(&repository), *name);
        assert_eq!(
            runner.write_branch(&repository, &switch("main")),
            BranchOutcome::Done
        );
        assert_eq!(
            runner.write_branch(&repository, &delete(name)),
            BranchOutcome::Done,
            "{name:?}"
        );
        assert!(!local_names(&list(&runner, &repository)).contains(&name.as_str()));
    }
    assert!(!marker.exists());
    assert!(!base.join("repo/owned").exists());
    assert_eq!(
        local_names(&list(&runner, &repository)),
        ["main", "feature/a", "fix-b"]
    );
}

// --- remote-tracking choices --------------------------------------------------------------

#[test]
fn choosing_a_remote_tracking_branch_acts_on_the_local_branch_of_that_name() {
    if isolated("choosing_a_remote_tracking_branch_acts_on_the_local_branch_of_that_name") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let runner = GitRunner::new();
    // No local `rfeature`: create it at origin/rfeature, tracking it, and switch.
    assert_eq!(
        runner.write_branch(&repository, &remote("origin", "rfeature")),
        BranchOutcome::Done
    );
    assert_eq!(head(&repository), "rfeature");
    assert_eq!(
        git_run(&repository, &["rev-parse", "rfeature"]),
        git_run(&repository, &["rev-parse", "origin/rfeature"])
    );
    assert_eq!(
        git_run(
            &repository,
            &["rev-parse", "--abbrev-ref", "rfeature@{upstream}"]
        ),
        "origin/rfeature"
    );
    assert_eq!(
        fs::read_to_string(repository.join("b.txt")).unwrap(),
        "feature\n"
    );

    // `main` tracks origin/main: switch to it without moving it, and a
    // second choice while it is current changes nothing.
    let main = git_run(&repository, &["rev-parse", "main"]);
    git_run(
        &repository,
        &["update-ref", "refs/remotes/origin/main", "rfeature"],
    );
    assert_eq!(
        runner.write_branch(&repository, &remote("origin", "main")),
        BranchOutcome::Done
    );
    assert_eq!(head(&repository), "main");
    assert_eq!(
        git_run(&repository, &["rev-parse", "main"]),
        main,
        "main was not moved"
    );
    assert_eq!(
        runner.write_branch(&repository, &remote("origin", "main")),
        BranchOutcome::Unchanged
    );

    // `fix-b` exists and tracks nothing: refused with the exact message.
    let before = branches(&repository);
    let message = refused_message(runner.write_branch(&repository, &remote("upstream", "fix-b")));
    assert_eq!(
        message,
        "A local branch named fix-b already exists and does not track upstream/fix-b."
    );
    assert_eq!(branches(&repository), before);
    assert_eq!(head(&repository), "main");
}

#[test]
fn a_local_branch_that_shares_the_commit_but_not_the_upstream_is_still_refused() {
    if isolated("a_local_branch_that_shares_the_commit_but_not_the_upstream_is_still_refused") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    // `fix-b` and `upstream/fix-b` point at the same commit, yet fix-b does
    // not track it; `feature/a` tracks `origin/main` of another commit.
    git_run(
        &repository,
        &["branch", "--set-upstream-to=origin/main", "fix-b"],
    );
    let message =
        refused_message(GitRunner::new().write_branch(&repository, &remote("upstream", "fix-b")));
    assert!(
        message.starts_with("A local branch named fix-b already exists"),
        "{message}"
    );
    assert_eq!(head(&repository), "main");
}

#[test]
fn a_refused_remote_tracking_switch_leaves_no_new_branch() {
    if isolated("a_refused_remote_tracking_switch_leaves_no_new_branch") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let runner = GitRunner::new();
    fs::write(repository.join("b.txt"), "local edit\n").unwrap();
    let before = branches(&repository);
    let message = refused_message(runner.write_branch(&repository, &remote("origin", "rfeature")));
    assert!(message.contains("b.txt"), "{message}");
    assert_eq!(branches(&repository), before, "no local `rfeature` remains");
    assert_eq!(head(&repository), "main");
    assert_eq!(
        fs::read_to_string(repository.join("b.txt")).unwrap(),
        "local edit\n"
    );
    assert_eq!(git_run(&repository, &["stash", "list"]), "");
    // A remote branch the repository does not know is refused, not guessed.
    assert!(matches!(
        runner.write_branch(&repository, &remote("origin", "missing")),
        BranchOutcome::Invalid { .. }
    ));
    assert_eq!(branches(&repository), before);
}

// --- hooks, environment, locks, bounds ----------------------------------------------------------

/// Hooks in the hooks directory and in a locally configured hooks path, each
/// writing `marker`.
#[cfg(unix)]
fn install_hooks(repository: &Path, base: &Path, marker: &Path) -> PathBuf {
    let body = format!("#!/bin/sh\necho \"$0\" >> '{}'\nexit 0\n", marker.display());
    let configured = base.join("configured-hooks");
    fs::create_dir_all(&configured).unwrap();
    for directory in [repository.join(".git/hooks"), configured.clone()] {
        fs::create_dir_all(&directory).unwrap();
        for hook in ["post-checkout", "reference-transaction", "pre-commit"] {
            script(&directory, hook, &body);
        }
    }
    configured
}

#[cfg(unix)]
#[test]
fn repository_hooks_never_run_for_any_branch_write() {
    if isolated("repository_hooks_never_run_for_any_branch_write") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let marker = base.join("hook.marker");
    let configured = install_hooks(&repository, &base, &marker);
    let runner = GitRunner::new();

    // Control: plain git runs the hooks directory's hooks.
    assert!(git_try(&repository, &["switch", "-q", "feature/a"]).0);
    assert!(marker.exists(), "control: plain git runs post-checkout");
    fs::remove_file(&marker).unwrap();
    assert!(git_try(&repository, &["switch", "-q", "main"]).0);
    fs::remove_file(&marker).unwrap();

    for configured_path in [false, true] {
        if configured_path {
            git_run(
                &repository,
                &["config", "core.hooksPath", configured.to_str().unwrap()],
            );
        }
        for write in [
            switch("feature/a"),
            switch("main"),
            create("topic"),
            switch("main"),
            delete("topic"),
            remote("origin", "rfeature"),
            switch("main"),
            delete("rfeature"),
        ] {
            let outcome = runner.write_branch(&repository, &write);
            assert!(
                matches!(outcome, BranchOutcome::Done | BranchOutcome::Refused { .. }),
                "{write:?}: {outcome:?}"
            );
            assert!(
                !marker.exists(),
                "a hook ran for {write:?} (configured hooks path: {configured_path})"
            );
        }
    }
    assert_eq!(head(&repository), "main");
}

/// Runs in a child process started with variables a write must not honor.
#[cfg(unix)]
#[test]
fn inherited_variables_never_reach_a_branch_write() {
    use isolated_home::bounded_child::BoundedOutput as _;

    if isolated("inherited_variables_never_reach_a_branch_write") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let marker = base.join("env.marker");
    let (program, _) = marker_script(&base, "env-program");
    let hooks = base.join("global-hooks");
    fs::create_dir_all(&hooks).unwrap();
    script(
        &hooks,
        "post-checkout",
        &format!("#!/bin/sh\necho hook >> '{}'\n", marker.display()),
    );
    let config = base.join("global-config");
    fs::write(
        &config,
        format!(
            "[core]\n\thooksPath = {}\n\teditor = {}\n\taskPass = {}\n",
            hooks.display(),
            program.display(),
            program.display()
        ),
    )
    .unwrap();
    let ran = base.join("env-program.marker");
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "child_runs_branch_writes_with_hostile_environment",
            "--nocapture",
        ])
        .env("MADE_BRANCH_CHILD", &repository)
        .env("GIT_DIR", base.join("nowhere"))
        .env("GIT_WORK_TREE", base.join("nowhere"))
        .env("GIT_INDEX_FILE", base.join("nowhere-index"))
        .env("GIT_CONFIG_GLOBAL", &config)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.hooksPath")
        .env("GIT_CONFIG_VALUE_0", &hooks)
        .env("GIT_ASKPASS", &program)
        .env("SSH_ASKPASS", &program)
        .env("GIT_SSH_COMMAND", &program)
        .env("GIT_SEQUENCE_EDITOR", &program)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .bounded_output(None);
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!marker.exists(), "an inherited hooks path ran a hook");
    assert!(
        !ran.exists(),
        "an inherited program ran (prompt, editor or transport)"
    );
}

#[test]
fn child_runs_branch_writes_with_hostile_environment() {
    let Some(repository) = std::env::var_os("MADE_BRANCH_CHILD") else {
        return;
    };
    isolated_home::private_home::require();
    let repository = PathBuf::from(repository);
    let runner = GitRunner::new();
    for write in [
        create("topic"),
        switch("feature/a"),
        switch("main"),
        delete("topic"),
        remote("origin", "rfeature"),
        switch("main"),
    ] {
        assert_eq!(
            runner.write_branch(&repository, &write),
            BranchOutcome::Done,
            "{write:?}"
        );
    }
    assert_eq!(head(&repository), "main");
}

#[cfg(unix)]
#[test]
fn writes_take_the_normal_locks_and_reads_do_not() {
    if isolated("writes_take_the_normal_locks_and_reads_do_not") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let runner = GitRunner::new();
    // Another git process holds the index lock.
    fs::write(repository.join(".git/index.lock"), "").unwrap();
    let message = refused_message(runner.write_branch(&repository, &switch("feature/a")));
    assert!(message.contains("index.lock"), "{message}");
    assert_eq!(head(&repository), "main");
    // Reads and the list keep working under the lock.
    assert_eq!(list(&runner, &repository).current.as_deref(), Some("main"));
}

#[cfg(unix)]
#[test]
fn a_write_runs_with_the_write_hardening_and_the_normal_environment() {
    if isolated("a_write_runs_with_the_write_hardening_and_the_normal_environment") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let log = base.join("writes.log");
    let logging = script(
        &base,
        "logging-git",
        &format!(
            "#!/bin/sh\nprintf '%s|locks=%s|editor=%s|prompt=%s|lazy=%s\\n' \"$*\" \"$GIT_OPTIONAL_LOCKS\" \"$GIT_EDITOR\" \"$GIT_TERMINAL_PROMPT\" \"$GIT_NO_LAZY_FETCH\" >> '{}'\nexec git \"$@\"\n",
            log.display()
        ),
    );
    let runner = GitRunner::with_limits(&logging, GitLimits::BOUNDED);
    for write in [
        create("topic"),
        switch("main"),
        delete("topic"),
        remote("origin", "rfeature"),
    ] {
        assert_eq!(
            runner.write_branch(&repository, &write),
            BranchOutcome::Done
        );
    }
    let logged = fs::read_to_string(&log).unwrap();
    let mut writes = 0;
    for line in logged.lines() {
        let Some((settings, rest)) = line.split_once(" -C ") else {
            panic!("{line}");
        };
        if !(rest.contains(" switch ") || rest.contains(" branch ")) {
            continue;
        }
        writes += 1;
        for setting in [
            "-c core.fsmonitor=false",
            "-c log.showSignature=false",
            "-c protocol.allow=never",
            "-c protocol.ssh.allow=never",
            "-c core.hooksPath=/dev/null",
            "-c submodule.recurse=false",
        ] {
            assert!(settings.contains(setting), "{line}");
        }
        if rest.contains(" branch ") {
            assert!(rest.contains("--end-of-options"), "{line}");
        } else {
            assert!(!rest.contains("--end-of-options"), "{line}");
        }
        assert!(
            line.ends_with("|locks=1|editor=:|prompt=0|lazy=1"),
            "normal locks, no editor, no prompt, no lazy fetch: {line}"
        );
    }
    assert!(writes >= 4, "{logged}");
    for forbidden in [
        " -D ", " --force", " -f ", " fetch", " pull", " push", " stash", " reset",
    ] {
        assert!(!logged.contains(forbidden), "{logged}");
    }
}

#[cfg(unix)]
#[test]
fn a_write_is_bounded_in_time_and_output() {
    if isolated("a_write_is_bounded_in_time_and_output") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let slow = script(&base, "slow-git", "#!/bin/sh\nsleep 5\n");
    let runner = GitRunner::with_limits(
        &slow,
        GitLimits {
            deadline: Some(Duration::from_millis(300)),
            max_output_bytes: Some(4096),
        },
    );
    let started = Instant::now();
    assert!(matches!(
        runner.write_branch(&repository, &switch("feature/a")),
        BranchOutcome::Unavailable { .. }
    ));
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(matches!(
        runner.read_branches(&repository),
        BranchListRead::Unavailable { .. }
    ));

    // A chatty git is neither killed nor allowed to flood the message.
    let noisy = script(
        &base,
        "noisy-git",
        "#!/bin/sh\ncase \"$*\" in *' config '*) exit 1 ;; esac\nyes 'error: noise noise noise noise noise noise' | head -c 3000000 >&2\nexit 1\n",
    );
    let runner = GitRunner::with_limits(&noisy, GitLimits::BOUNDED);
    let message = refused_message(runner.write_branch(&repository, &delete("fix-b")));
    assert!(
        message.chars().count() <= MAX_MESSAGE_CHARS,
        "{}",
        message.len()
    );
    let runner = GitRunner::with_limits(&noisy, GitLimits::UNBOUNDED);
    let message = refused_message(runner.write_branch(&repository, &delete("fix-b")));
    assert!(message.chars().count() <= MAX_MESSAGE_CHARS);

    let missing = GitRunner::with_program(base.join("no-such-git"));
    assert!(matches!(
        missing.write_branch(&repository, &delete("fix-b")),
        BranchOutcome::Unavailable { .. }
    ));
}

#[cfg(unix)]
#[test]
fn a_partial_clone_switch_fails_without_a_transport_and_a_submodule_is_left_alone() {
    if isolated("a_partial_clone_switch_fails_without_a_transport_and_a_submodule_is_left_alone") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let (program, marker) = marker_script(&base, "transport");
    for (key, value) in [
        ("core.repositoryformatversion", "1"),
        ("extensions.partialClone", "origin"),
        ("remote.origin.url", "ssh://example.invalid/repo"),
        ("remote.origin.promisor", "true"),
        ("remote.origin.uploadpack", program.to_str().unwrap()),
        ("core.sshCommand", program.to_str().unwrap()),
        ("protocol.ssh.allow", "always"),
    ] {
        git_run(&repository, &["config", key, value]);
    }
    let blob = git_run(&repository, &["rev-parse", "feature/a:b.txt"]);
    fs::remove_file(
        repository
            .join(".git/objects")
            .join(&blob[..2])
            .join(&blob[2..]),
    )
    .unwrap();
    // Control: plain git tries to fetch the missing blob lazily.
    let _ = Command::new("git")
        .arg("-C")
        .arg(&repository)
        .args(["switch", "-q", "feature/a"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(marker.exists(), "control: plain git starts the transport");
    fs::remove_file(&marker).unwrap();
    git_run(&repository, &["switch", "-q", "--force", "main"]);

    // Git reports the unreadable object but exits 0 and carries on: HEAD
    // moved, so Made reports success with git's message; no transport starts.
    let BranchOutcome::DoneWithWarning { message } =
        GitRunner::new().write_branch(&repository, &switch("feature/a"))
    else {
        panic!("expected success with git's warning");
    };
    assert_eq!(head(&repository), "feature/a");
    assert!(
        message.contains("unable to read") || message.contains("lazy fetching disabled"),
        "{message}"
    );
    assert!(!marker.exists(), "a transport command started");
}

#[cfg(unix)]
#[test]
fn submodules_are_not_fetched_updated_or_checked_out_by_a_switch() {
    if isolated("submodules_are_not_fetched_updated_or_checked_out_by_a_switch") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let inner = base.join("inner");
    fs::create_dir_all(&inner).unwrap();
    git_run(&inner, &["init", "-q", "-b", "main"]);
    fs::write(inner.join("s.txt"), "s\n").unwrap();
    git_run(&inner, &["add", "-A"]);
    git_run(&inner, &["commit", "-q", "-m", "s1"]);
    let outer = fixture(&base.join("o"));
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
    let first = git_run(&submodule, &["rev-parse", "HEAD"]);
    git_run(&outer, &["switch", "-q", "-c", "newer"]);
    fs::write(submodule.join("t.txt"), "t\n").unwrap();
    git_run(&submodule, &["add", "-A"]);
    git_run(&submodule, &["commit", "-q", "-m", "s2"]);
    git_run(&outer, &["add", "sm"]);
    git_run(&outer, &["commit", "-q", "-m", "bump"]);
    git_run(&outer, &["switch", "-q", "main"]);
    git_run(&submodule, &["checkout", "-q", &first]);
    git_run(&outer, &["config", "submodule.recurse", "true"]);
    git_run(&outer, &["config", "fetch.recurseSubmodules", "true"]);

    // Control: with `submodule.recurse` plain git moves the submodule.
    assert!(git_try(&outer, &["switch", "-q", "newer"]).0);
    let moved = git_run(&submodule, &["rev-parse", "HEAD"]);
    assert_ne!(moved, first, "control: plain git updated the submodule");
    git_run(&outer, &["config", "submodule.recurse", "false"]);
    git_run(&outer, &["switch", "-q", "main"]);
    git_run(&submodule, &["checkout", "-q", &first]);
    git_run(&outer, &["config", "submodule.recurse", "true"]);

    let outcome = GitRunner::new().write_branch(&outer, &switch("newer"));
    assert_eq!(outcome, BranchOutcome::Done);
    assert_eq!(head(&outer), "newer");
    assert_eq!(
        git_run(&submodule, &["rev-parse", "HEAD"]),
        first,
        "the submodule was not updated"
    );
}

// --- the filter-driver gate ------------------------------------------------------------------------

/// Make `b.txt` use a smudge driver defined at `scope` (`local` config).
#[cfg(unix)]
fn local_smudge(repository: &Path, base: &Path) -> PathBuf {
    let (program, marker) = filter_script(base, "smudge");
    git_run(
        repository,
        &["config", "filter.evil.smudge", program.to_str().unwrap()],
    );
    fs::write(
        repository.join(".git/info/attributes"),
        "b.txt filter=evil\n",
    )
    .unwrap();
    marker
}

#[cfg(unix)]
#[test]
fn a_repository_filter_refuses_the_switch_and_the_remote_choice_but_not_create_or_delete() {
    if isolated(
        "a_repository_filter_refuses_the_switch_and_the_remote_choice_but_not_create_or_delete",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let marker = local_smudge(&repository, &base);
    let runner = GitRunner::new();
    let before = branches(&repository);
    let tree = fs::read_to_string(repository.join("b.txt")).unwrap();

    for write in [switch("feature/a"), remote("origin", "rfeature")] {
        assert_eq!(
            runner.write_branch(&repository, &write),
            BranchOutcome::FileFilters,
            "{write:?}"
        );
    }
    assert!(FILE_FILTERS_MESSAGE.contains("file filters"));
    assert!(FILE_FILTERS_MESSAGE.contains("terminal"));
    assert!(!marker.exists(), "the smudge command ran");
    assert_eq!(branches(&repository), before, "no branch was left behind");
    assert_eq!(head(&repository), "main");
    assert_eq!(fs::read_to_string(repository.join("b.txt")).unwrap(), tree);

    // Create changes no file and delete checks nothing out: both go through.
    assert_eq!(
        runner.write_branch(&repository, &create("topic")),
        BranchOutcome::Done
    );
    assert_eq!(head(&repository), "topic");
    assert_eq!(
        runner.write_branch(
            &repository,
            &BranchWrite::Create {
                name: "topic-2".into()
            }
        ),
        BranchOutcome::Done
    );
    git_run(&repository, &["switch", "-q", "main"]);
    assert_eq!(
        runner.write_branch(&repository, &delete("fix-b")),
        BranchOutcome::Done
    );
    assert_eq!(
        runner.write_branch(&repository, &delete("topic")),
        BranchOutcome::Done
    );
    assert!(!marker.exists(), "create or delete ran the smudge command");
}

#[cfg(unix)]
#[test]
fn create_and_delete_run_no_repository_filter_even_on_a_touched_file() {
    if isolated("create_and_delete_run_no_repository_filter_even_on_a_touched_file") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let (clean, marker) = filter_script(&base, "clean");
    git_run(
        &repository,
        &["config", "filter.evil.clean", clean.to_str().unwrap()],
    );
    fs::write(
        repository.join(".git/info/attributes"),
        "*.txt filter=evil\n",
    )
    .unwrap();
    assert!(Command::new("touch")
        .args(["-t", "202001010000"])
        .arg(repository.join("a.txt"))
        .status()
        .unwrap()
        .success());
    let runner = GitRunner::new();
    assert_eq!(
        runner.write_branch(&repository, &create("topic")),
        BranchOutcome::Done
    );
    assert!(Command::new("touch")
        .args(["-t", "202001010001"])
        .arg(repository.join("a.txt"))
        .status()
        .unwrap()
        .success());
    assert_eq!(
        runner.write_branch(&repository, &delete("fix-b")),
        BranchOutcome::Done
    );
    assert!(!marker.exists(), "a repository clean filter ran");
}

/// A user home whose global configuration defines a smudge driver `up` that
/// logs to `marker` and passes content through, plus a git wrapper using it.
#[cfg(unix)]
fn trusted_home(base: &Path) -> (PathBuf, PathBuf) {
    let home = base.join("home");
    fs::create_dir_all(home.join("xdg")).unwrap();
    let marker = base.join("global.marker");
    let driver = script(
        base,
        "driver.sh",
        &format!("#!/bin/sh\necho ran >> '{}'\ncat\n", marker.display()),
    );
    fs::write(
        home.join(".gitconfig"),
        format!(
            "[filter \"up\"]\n\tclean = cat\n\tsmudge = {}\n\trequired = true\n",
            driver.display()
        ),
    )
    .unwrap();
    let wrapper = script(
        base,
        "home-git.sh",
        &format!(
            "#!/bin/sh\nHOME='{home}' XDG_CONFIG_HOME='{home}/xdg' exec git \"$@\"\n",
            home = home.display()
        ),
    );
    (wrapper, marker)
}

#[cfg(unix)]
#[test]
fn a_global_filter_driver_runs_and_the_switch_works() {
    if isolated("a_global_filter_driver_runs_and_the_switch_works") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let (wrapper, marker) = trusted_home(&base);
    fs::write(repository.join(".git/info/attributes"), "b.txt filter=up\n").unwrap();
    let runner = GitRunner::with_limits(&wrapper, GitLimits::BOUNDED);
    assert_eq!(
        runner.write_branch(&repository, &switch("feature/a")),
        BranchOutcome::Done
    );
    assert_eq!(
        fs::read_to_string(repository.join("b.txt")).unwrap(),
        "feature\n"
    );
    assert!(marker.exists(), "the user's global driver ran");
    // The same driver redefined by the repository is refused.
    let (program, _) = marker_script(&base, "redefinition");
    git_run(
        &repository,
        &["config", "filter.up.process", program.to_str().unwrap()],
    );
    assert_eq!(
        runner.write_branch(&repository, &switch("main")),
        BranchOutcome::FileFilters
    );
    assert_eq!(head(&repository), "feature/a");
}

/// Real git-lfs configured only globally, when it is installed.
#[cfg(unix)]
#[test]
fn global_git_lfs_switches_with_real_content() {
    if isolated("global_git_lfs_switches_with_real_content") {
        return;
    }
    let installed = Command::new("git")
        .args(["lfs", "version"])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    if !installed {
        eprintln!("SKIPPED global_git_lfs_switches_with_real_content: git-lfs is not installed");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let home = base.join("home");
    fs::create_dir_all(home.join("xdg")).unwrap();
    let with_home = |args: &[&str], directory: &Path| {
        let output = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
            .args(args)
            .env_remove("GIT_CONFIG_GLOBAL")
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join("xdg"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    with_home(&["lfs", "install", "--skip-repo"], &base);
    let repository = base.join("repo");
    fs::create_dir_all(&repository).unwrap();
    with_home(&["init", "-q", "-b", "main"], &repository);
    fs::write(
        repository.join(".gitattributes"),
        "*.bin filter=lfs diff=lfs merge=lfs -text\n",
    )
    .unwrap();
    fs::write(repository.join("a.txt"), "a\n").unwrap();
    with_home(&["add", "-A"], &repository);
    with_home(&["commit", "-q", "-m", "base"], &repository);
    with_home(&["switch", "-q", "-c", "lfs"], &repository);
    fs::write(repository.join("big.bin"), "real content\n").unwrap();
    with_home(&["add", "big.bin"], &repository);
    with_home(&["commit", "-q", "-m", "lfs"], &repository);
    with_home(&["switch", "-q", "main"], &repository);
    let wrapper = script(
        &base,
        "home-git.sh",
        &format!(
            "#!/bin/sh\nHOME='{home}' XDG_CONFIG_HOME='{home}/xdg' exec git \"$@\"\n",
            home = home.display()
        ),
    );
    let runner = GitRunner::with_limits(&wrapper, GitLimits::BOUNDED);
    assert_eq!(
        runner.write_branch(&repository, &switch("lfs")),
        BranchOutcome::Done
    );
    assert_eq!(
        fs::read_to_string(repository.join("big.bin")).unwrap(),
        "real content\n"
    );
}

#[cfg(unix)]
#[test]
fn old_git_and_unreadable_scopes_refuse_the_switch_as_specified() {
    if isolated("old_git_and_unreadable_scopes_refuse_the_switch_as_specified") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let (home_git, _) = trusted_home(&base);
    let repository = fixture(&base);
    fs::write(repository.join(".git/info/attributes"), "b.txt filter=up\n").unwrap();
    // Git before 2.26 rejects `--show-scope`; everything else is the user's git
    // with the global `up` driver.
    let old_git = script(
        &base,
        "old-git.sh",
        &format!(
            "#!/bin/sh\ncase \"$*\" in *--show-scope*) echo 'error: unknown option `show-scope'\"'\"'' >&2; exit 129 ;; esac\nexec '{}' \"$@\"\n",
            home_git.display()
        ),
    );
    let runner = GitRunner::with_limits(&old_git, GitLimits::BOUNDED);
    // A global driver is configured: an old git cannot tell it is trusted.
    assert_eq!(
        runner.write_branch(&repository, &switch("feature/a")),
        BranchOutcome::FileFilters
    );
    assert_eq!(head(&repository), "main");

    // The same old git with no driver configured switches normally; the system
    // configuration of this host may define one.
    let plain_old = script(
        &base,
        "plain-old-git.sh",
        "#!/bin/sh\nexport GIT_CONFIG_NOSYSTEM=1\ncase \"$*\" in *--show-scope*) echo 'error: unknown option `show-scope'\"'\"'' >&2; exit 129 ;; esac\nexec git \"$@\"\n",
    );
    let clean = fixture(&base.join("clean"));
    let runner = GitRunner::with_limits(&plain_old, GitLimits::BOUNDED);
    assert_eq!(
        runner.write_branch(&clean, &switch("feature/a")),
        BranchOutcome::Done
    );
    assert_eq!(head(&clean), "feature/a");

    // A scope read that fails another way refuses, and writes nothing.
    let failing = script(
        &base,
        "scope-fails.sh",
        "#!/bin/sh\ncase \"$*\" in *--get-regexp*filter*) echo 'fatal: bad config line 3' >&2; exit 128 ;; esac\nexec git \"$@\"\n",
    );
    let other = fixture(&base.join("other"));
    let runner = GitRunner::with_limits(&failing, GitLimits::BOUNDED);
    let before = branches(&other);
    for write in [switch("feature/a"), remote("origin", "rfeature")] {
        assert_eq!(
            runner.write_branch(&other, &write),
            BranchOutcome::FileFilters,
            "{write:?}"
        );
    }
    assert_eq!(branches(&other), before);
    assert_eq!(head(&other), "main");
    // Create and delete do not read the scopes at all.
    assert_eq!(
        runner.write_branch(&other, &create("topic")),
        BranchOutcome::Done
    );
    git_run(&other, &["switch", "-q", "main"]);
    assert_eq!(
        runner.write_branch(&other, &delete("topic")),
        BranchOutcome::Done
    );
}

#[test]
fn a_name_git_cannot_create_beside_an_existing_branch_is_refused_with_nothing_left() {
    if isolated("a_name_git_cannot_create_beside_an_existing_branch_is_refused_with_nothing_left") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    // `feature/a` exists, so git cannot also create a branch named `feature`.
    let commit = git_run(&repository, &["rev-parse", "main"]);
    git_run(
        &repository,
        &["update-ref", "refs/remotes/origin/feature", &commit],
    );
    let before = branches(&repository);
    let message =
        refused_message(GitRunner::new().write_branch(&repository, &remote("origin", "feature")));
    assert!(message.contains("feature"), "{message}");
    assert_eq!(branches(&repository), before);
    assert_eq!(head(&repository), "main");
}

#[test]
fn remote_names_are_resolved_exactly_by_the_longest_configured_name() {
    if isolated("remote_names_are_resolved_exactly_by_the_longest_configured_name") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    // Remotes `a` and `a/b` coexist; `refs/remotes/a/b/topic` belongs to the
    // longer one, `refs/remotes/a/d/e` to `a`, and a ref under no configured
    // remote is not listed.
    // (`a` maps only `c`, as git refuses to set up tracking where two
    // remotes' refspecs overlap.)
    for (remote, refspec) in [
        ("a", "+refs/heads/c:refs/remotes/a/c"),
        ("a/b", "+refs/heads/*:refs/remotes/a/b/*"),
    ] {
        git_run(
            &repository,
            &[
                "config",
                &format!("remote.{remote}.url"),
                "https://example.invalid/never-contacted.git",
            ],
        );
        git_run(
            &repository,
            &["config", &format!("remote.{remote}.fetch"), refspec],
        );
    }
    let commit = git_run(&repository, &["rev-parse", "feature/a"]);
    for name in ["a/b/topic", "a/d/e", "a/c", "stray/x"] {
        git_run(
            &repository,
            &["update-ref", &format!("refs/remotes/{name}"), &commit],
        );
    }
    let runner = GitRunner::new();
    let listed = remote_names(&list(&runner, &repository));
    assert!(listed.contains(&"a/b/topic".to_owned()));
    assert!(listed.contains(&"a/d/e".to_owned()));
    assert!(listed.contains(&"a/c".to_owned()));
    assert!(
        !listed.iter().any(|name| name.starts_with("stray")),
        "{listed:?}"
    );
    let pairs: Vec<_> = list(&runner, &repository)
        .remotes
        .into_iter()
        .filter(|branch| branch.remote.starts_with('a'))
        .map(|branch| (branch.remote, branch.name))
        .collect();
    assert_eq!(
        pairs,
        [
            ("a".to_owned(), "c".to_owned()),
            ("a".to_owned(), "d/e".to_owned()),
            ("a/b".to_owned(), "topic".to_owned()),
        ]
    );
    // A choice acts on the exact remote: the local branch `topic` tracks
    // `a/b/topic`.
    assert_eq!(
        runner.write_branch(&repository, &remote("a/b", "topic")),
        BranchOutcome::Done
    );
    assert_eq!(head(&repository), "topic");
    assert_eq!(
        git_run(
            &repository,
            &["rev-parse", "--abbrev-ref", "topic@{upstream}"]
        ),
        "a/b/topic"
    );
    // The same split names are unknown for the wrong remote.
    assert!(matches!(
        runner.write_branch(&repository, &remote("a", "topic")),
        BranchOutcome::Invalid { .. }
    ));
    assert!(matches!(
        runner.write_branch(&repository, &remote("stray", "x")),
        BranchOutcome::Invalid { .. }
    ));
}

// --- review findings: config hooks, soft deadline, argv, names, environment ---------

/// A program that records that it ran and succeeds, so a hook that runs does not
/// block the operation it hangs on.
#[cfg(unix)]
fn passing_marker(base: &Path, name: &str) -> (PathBuf, PathBuf) {
    let marker = base.join(format!("{name}.marker"));
    let path = script(
        base,
        name,
        &format!("#!/bin/sh\necho ran >> '{}'\nexit 0\n", marker.display()),
    );
    (path, marker)
}

#[cfg(unix)]
fn run_hook_writes(runner: &GitRunner, repository: &Path, marker: &Path, label: &str) {
    for write in [
        switch("feature/a"),
        create("topic"),
        switch("main"),
        delete("topic"),
        remote("origin", "rfeature"),
        switch("main"),
        delete("rfeature"),
    ] {
        let outcome = runner.write_branch(repository, &write);
        assert!(
            matches!(outcome, BranchOutcome::Done | BranchOutcome::Refused { .. }),
            "{label} {write:?}: {outcome:?}"
        );
        assert!(!marker.exists(), "{label}: a config hook ran for {write:?}");
    }
}

/// Hooks defined in configuration (`hook.<name>.command` and `.event`, git 2.54
/// and later) are not covered by `core.hooksPath`.
#[cfg(unix)]
#[test]
fn config_defined_hooks_never_run_for_any_branch_write() {
    if isolated("config_defined_hooks_never_run_for_any_branch_write") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let (hook, marker) = passing_marker(&base, "config-hook");
    for event in ["post-checkout", "reference-transaction"] {
        git_run(&repository, &["config", "--add", "hook.evil.event", event]);
    }
    git_run(
        &repository,
        &["config", "hook.evil.command", hook.to_str().unwrap()],
    );
    // Control: plain git runs the configured hook (only git with config hooks).
    assert!(git_try(&repository, &["switch", "-q", "feature/a"]).0);
    if !marker.exists() {
        eprintln!("SKIPPED config_defined_hooks_never_run_for_any_branch_write: this git has no config hooks");
        return;
    }
    git_run(&repository, &["switch", "-q", "main"]);
    fs::remove_file(&marker).unwrap();
    let runner = GitRunner::new();
    run_hook_writes(&runner, &repository, &marker, "local config");

    // The same hook defined through an include.
    git_run(&repository, &["config", "--unset-all", "hook.evil.event"]);
    git_run(&repository, &["config", "--unset", "hook.evil.command"]);
    let included = base.join("included.cfg");
    fs::write(
        &included,
        format!(
            "[hook \"evil2\"]\n\tcommand = {}\n\tevent = post-checkout\n\tevent = reference-transaction\n",
            hook.display()
        ),
    )
    .unwrap();
    git_run(
        &repository,
        &["config", "include.path", included.to_str().unwrap()],
    );
    assert!(git_try(&repository, &["switch", "-q", "feature/a"]).0);
    assert!(
        marker.exists(),
        "control: the included hook runs in plain git"
    );
    git_run(&repository, &["switch", "-q", "main"]);
    fs::remove_file(&marker).unwrap();
    run_hook_writes(&runner, &repository, &marker, "include");
}

#[cfg(unix)]
#[test]
fn an_unreadable_or_unsafe_hook_configuration_refuses_the_write_before_it_runs() {
    if isolated("an_unreadable_or_unsafe_hook_configuration_refuses_the_write_before_it_runs") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let log = base.join("argv.log");
    let failing = script(
        &base,
        "hook-read-fails.sh",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$*\" in *--get-regexp*hook*) echo 'fatal: bad config line 3' >&2; exit 128 ;; esac\nexec git \"$@\"\n",
            log.display()
        ),
    );
    let runner = GitRunner::with_limits(&failing, GitLimits::BOUNDED);
    let before = branches(&repository);
    for write in [create("topic"), delete("fix-b"), switch("feature/a")] {
        let message = refused_message(runner.write_branch(&repository, &write));
        assert!(message.contains("hooks"), "{write:?}: {message}");
    }
    assert_eq!(branches(&repository), before);
    let logged = fs::read_to_string(&log).unwrap();
    assert!(
        !logged
            .lines()
            .any(|line| line.contains(" switch ") || line.contains(" branch ")),
        "a write ran after the hook read failed: {logged}"
    );

    // A hook name `-c` cannot express exactly is refused too.
    git_run(&repository, &["config", "hook.a=b.command", "true"]);
    let message = refused_message(GitRunner::new().write_branch(&repository, &create("topic")));
    assert!(message.contains("hooks"), "{message}");
    assert_eq!(branches(&repository), before);
}

/// Sets `abort` once `file` says that what it is about has started, or in the
/// end anyway, and says when.
#[cfg(unix)]
fn abort_after(
    file: &Path,
    abort: &std::sync::Arc<AtomicBool>,
) -> std::thread::JoinHandle<Instant> {
    let (file, abort) = (file.to_path_buf(), std::sync::Arc::clone(abort));
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !fs::read_to_string(&file).is_ok_and(|text| !text.trim().is_empty())
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        abort.store(true, Ordering::SeqCst);
        Instant::now()
    })
}

#[cfg(unix)]
fn pid_is_gone(pid_file: &Path) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !pid_file.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let pid = fs::read_to_string(pid_file).unwrap().trim().to_owned();
    while Instant::now() < deadline {
        let alive = Command::new("kill")
            .args(["-0", &pid])
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
        if !alive {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// A user home whose global smudge driver `slow` sleeps `seconds` in a
/// background child, recording its pid, then passes content through.
#[cfg(unix)]
fn slow_home(base: &Path, seconds: u32) -> (PathBuf, PathBuf) {
    let home = base.join("slow-home");
    fs::create_dir_all(home.join("xdg")).unwrap();
    let pid_file = base.join("slow.pid");
    let driver = script(
        base,
        "slow-driver.sh",
        &format!(
            "#!/bin/sh\nsleep {seconds} &\necho $! > '{}'\nwait\ncat\n",
            pid_file.display()
        ),
    );
    fs::write(
        home.join(".gitconfig"),
        format!(
            "[filter \"slow\"]\n\tclean = cat\n\tsmudge = {}\n",
            driver.display()
        ),
    )
    .unwrap();
    let wrapper = script(
        base,
        "slow-home-git.sh",
        &format!(
            "#!/bin/sh\nHOME='{home}' XDG_CONFIG_HOME='{home}/xdg' exec git \"$@\"\n",
            home = home.display()
        ),
    );
    (wrapper, pid_file)
}

#[cfg(unix)]
#[test]
fn a_started_write_is_never_killed_for_taking_long_and_is_reported_pending() {
    if isolated("a_started_write_is_never_killed_for_taking_long_and_is_reported_pending") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let (wrapper, _) = slow_home(&base, 2);
    fs::write(
        repository.join(".git/info/attributes"),
        "b.txt filter=slow\n",
    )
    .unwrap();
    let pending = AtomicBool::new(false);
    let on_pending = || pending.store(true, Ordering::SeqCst);

    // The soft deadline is a parameter of the call.
    let runner = GitRunner::with_limits(&wrapper, GitLimits::UNBOUNDED);
    let control = WriteControl {
        soft_deadline: Some(Duration::from_millis(300)),
        on_pending: Some(&on_pending),
        abort: None,
    };
    let started = Instant::now();
    let outcome = runner.write_branch_with(&repository, &switch("feature/a"), &control);
    assert_eq!(outcome, BranchOutcome::Done);
    assert!(
        pending.load(Ordering::SeqCst),
        "the write was not reported pending"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(1500),
        "git was cut short"
    );
    assert!(
        !repository.join(".git/index.lock").exists(),
        "git was killed mid-checkout"
    );
    assert_eq!(head(&repository), "feature/a");
    assert_eq!(
        fs::read_to_string(repository.join("b.txt")).unwrap(),
        "feature\n"
    );

    // Without one, the runner's own deadline is only the soft deadline.
    pending.store(false, Ordering::SeqCst);
    let runner = GitRunner::with_limits(
        &wrapper,
        GitLimits {
            deadline: Some(Duration::from_millis(800)),
            max_output_bytes: Some(4096),
        },
    );
    let control = WriteControl {
        on_pending: Some(&on_pending),
        ..WriteControl::default()
    };
    assert_eq!(
        runner.write_branch_with(&repository, &switch("main"), &control),
        BranchOutcome::Done
    );
    assert!(pending.load(Ordering::SeqCst));
    assert!(!repository.join(".git/index.lock").exists());
    assert_eq!(head(&repository), "main");
}

/// What a write prints past the cap is read and dropped: git is never cut by a
/// full or a closed pipe.
#[cfg(unix)]
#[test]
fn a_write_that_prints_past_the_cap_is_not_cut() {
    if isolated("a_write_that_prints_past_the_cap_is_not_cut") {
        return;
    }
    for limits in [GitLimits::BOUNDED, GitLimits::UNBOUNDED] {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let repository = fixture(&base);
        let chatty = script(
            &base,
            "chatty-git.sh",
            "#!/bin/sh\ncase \"$*\" in *' branch '*) head -c 9000000 /dev/zero || exit 9; head -c 9000000 /dev/zero >&2 || exit 9 ;; esac\nexec git \"$@\"\n",
        );
        let runner = GitRunner::with_limits(&chatty, limits);
        assert_eq!(
            runner.write_branch(&repository, &delete("fix-b")),
            BranchOutcome::Done
        );
        assert!(!branches(&repository).contains("fix-b"));
    }
}

/// What a write leaves in its group has a moment to end by itself before it is
/// swept.
#[cfg(unix)]
#[test]
fn a_write_s_leftover_gets_a_moment_to_end_by_itself() {
    if isolated("a_write_s_leftover_gets_a_moment_to_end_by_itself") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let ended = base.join("ended");
    let leaving = script(
        &base,
        "leaving-git.sh",
        &format!(
            "#!/bin/sh\ncase \"$*\" in *' branch '*) (sleep 0.1; : > '{}') & ;; esac\nexec git \"$@\"\n",
            ended.display()
        ),
    );
    let runner = GitRunner::with_limits(&leaving, GitLimits::BOUNDED);
    // On a busy host the moment may be too short for once.
    let waited_for = (0..6).any(|_| {
        assert_eq!(
            runner.write_branch(&repository, &delete("fix-b")),
            BranchOutcome::Done
        );
        git_run(&repository, &["branch", "fix-b"]);
        ended.exists()
    });
    assert!(waited_for, "the leftover was not waited for");
}

/// A write past its soft deadline is reported once, however long it goes on.
#[cfg(unix)]
#[test]
fn a_write_past_its_soft_deadline_is_reported_once() {
    if isolated("a_write_past_its_soft_deadline_is_reported_once") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let slow = script(
        &base,
        "talking-git.sh",
        "#!/bin/sh\ncase \"$*\" in *' branch '*) for n in 1 2 3 4 5 6 7 8; do echo $n; sleep 0.1; done ;; esac\nexec git \"$@\"\n",
    );
    let reported = std::cell::Cell::new(0);
    let on_pending = || reported.set(reported.get() + 1);
    let control = WriteControl {
        soft_deadline: Some(Duration::from_millis(100)),
        on_pending: Some(&on_pending),
        abort: None,
    };
    let runner = GitRunner::with_limits(&slow, GitLimits::BOUNDED);
    assert_eq!(
        runner.write_branch_with(&repository, &delete("fix-b"), &control),
        BranchOutcome::Done
    );
    assert_eq!(reported.get(), 1);
}

/// A caller that panics while a write runs leaves nothing that stops git: its
/// output is still read, more of it than a pipe holds included.
#[cfg(unix)]
#[test]
fn a_write_whose_caller_panics_is_not_cut_short_by_its_output() {
    if isolated("a_write_whose_caller_panics_is_not_cut_short_by_its_output") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let chatty = script(
        &base,
        "chatty-git.sh",
        "#!/bin/sh\ncase \"$*\" in *' branch '*) sleep 0.6; head -c 300000 /dev/zero || exit 9; head -c 300000 /dev/zero >&2 || exit 9 ;; esac\nexec git \"$@\"\n",
    );
    let runner = GitRunner::with_limits(&chatty, GitLimits::UNBOUNDED);
    let on_pending = || panic!("the caller fails");
    let control = WriteControl {
        soft_deadline: Some(Duration::from_millis(200)),
        on_pending: Some(&on_pending),
        abort: None,
    };
    let written = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runner.write_branch_with(&repository, &delete("fix-b"), &control)
    }));
    assert!(written.is_err(), "{written:?}");
    assert!(
        !branches(&repository).contains("fix-b"),
        "git was cut short"
    );
}

#[cfg(unix)]
#[test]
fn shutdown_abandons_a_running_write_by_killing_its_whole_process_group() {
    if isolated("shutdown_abandons_a_running_write_by_killing_its_whole_process_group") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let (wrapper, pid_file) = slow_home(&base, 30);
    fs::write(
        repository.join(".git/info/attributes"),
        "b.txt filter=slow\n",
    )
    .unwrap();
    let abort = std::sync::Arc::new(AtomicBool::new(false));
    let stopper = abort_after(&pid_file, &abort);
    let runner = GitRunner::with_limits(&wrapper, GitLimits::BOUNDED);
    let control = WriteControl {
        abort: Some(&abort),
        ..WriteControl::default()
    };
    let outcome = runner.write_branch_with(&repository, &switch("feature/a"), &control);
    let aborted = stopper.join().unwrap();
    assert!(
        matches!(outcome, BranchOutcome::Unavailable { .. }),
        "{outcome:?}"
    );
    assert!(
        aborted.elapsed() < Duration::from_secs(8),
        "abort was not honored"
    );
    assert!(
        pid_is_gone(&pid_file),
        "the filter's child outlived the abort"
    );
}

#[cfg(unix)]
#[test]
fn a_read_past_its_deadline_kills_the_whole_process_group() {
    if isolated("a_read_past_its_deadline_kills_the_whole_process_group") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let pid_file = base.join("read.pid");
    let slow = script(
        &base,
        "slow-read-git.sh",
        &format!(
            "#!/bin/sh\nsleep 30 &\necho $! > '{}'\nwait\n",
            pid_file.display()
        ),
    );
    let runner = GitRunner::with_limits(
        &slow,
        GitLimits {
            deadline: Some(Duration::from_millis(300)),
            max_output_bytes: Some(4096),
        },
    );
    assert!(matches!(
        runner.read_branches(&repository),
        BranchListRead::Unavailable { .. }
    ));
    assert!(
        pid_is_gone(&pid_file),
        "a child of the read outlived its deadline"
    );
}

#[cfg(unix)]
#[test]
fn switch_argv_never_carries_end_of_options_and_dash_names_never_spawn() {
    if isolated("switch_argv_never_carries_end_of_options_and_dash_names_never_spawn") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let log = base.join("argv.log");
    let logging = script(
        &base,
        "logging-git",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n",
            log.display()
        ),
    );
    let runner = GitRunner::with_limits(&logging, GitLimits::BOUNDED);
    for write in [
        create("topic"),
        switch("main"),
        delete("topic"),
        switch("feature/a"),
        remote("origin", "rfeature"),
    ] {
        assert_eq!(
            runner.write_branch(&repository, &write),
            BranchOutcome::Done,
            "{write:?}"
        );
    }
    let logged = fs::read_to_string(&log).unwrap();
    let mut switches = 0;
    for line in logged.lines().filter(|line| line.contains(" switch ")) {
        switches += 1;
        assert!(!line.contains("--end-of-options"), "{line}");
    }
    assert_eq!(switches, 4);
    assert!(
        logged
            .lines()
            .any(|line| line.contains(" branch -d --end-of-options topic")),
        "{logged}"
    );
    // The create-from-remote start point is a full ref, never an option.
    assert!(logged.contains(" refs/remotes/origin/rfeature"), "{logged}");

    fs::remove_file(&log).unwrap();
    for write in [
        switch("-x"),
        create("--force"),
        delete("-D"),
        remote("origin", "-x"),
        remote("-o", "x"),
    ] {
        assert!(
            matches!(
                runner.write_branch(&repository, &write),
                BranchOutcome::Invalid { .. }
            ),
            "{write:?}"
        );
    }
    assert!(
        !log.exists(),
        "git was started for a name that begins with a dash"
    );
}

#[cfg(unix)]
#[test]
fn revision_syntax_in_a_name_is_refused_before_git_runs() {
    if isolated("revision_syntax_in_a_name_is_refused_before_git_runs") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let log = base.join("argv.log");
    let logging = script(
        &base,
        "logging-git",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n",
            log.display()
        ),
    );
    let runner = GitRunner::with_limits(&logging, GitLimits::BOUNDED);
    for name in ["@", "@{-1}", "@{u}", "a@{1}", "feature/a@{0}"] {
        for write in [switch(name), create(name), delete(name)] {
            assert!(
                matches!(
                    runner.write_branch(&repository, &write),
                    BranchOutcome::Invalid { .. }
                ),
                "{write:?}"
            );
        }
    }
    assert!(!log.exists(), "git was started for a revision expression");
    // A plain `@` inside a name is fine.
    assert_eq!(
        runner.write_branch(&repository, &create("me@home")),
        BranchOutcome::Done
    );
}

#[cfg(unix)]
#[test]
fn a_switch_that_errors_but_does_not_move_head_is_refused() {
    if isolated("a_switch_that_errors_but_does_not_move_head_is_refused") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    // Exits 0 with an error on stderr and changes nothing.
    let lying = script(
        &base,
        "lying-git.sh",
        "#!/bin/sh\ncase \"$*\" in *' switch '*) echo 'error: unable to read sha1 file of b.txt' >&2; exit 0 ;; esac\nexec git \"$@\"\n",
    );
    let runner = GitRunner::with_limits(&lying, GitLimits::BOUNDED);
    let message = refused_message(runner.write_branch(&repository, &switch("feature/a")));
    assert!(message.contains("unable to read"), "{message}");
    assert_eq!(head(&repository), "main");
}

/// Variables that would redirect, trace or confine discovery are not inherited.
#[cfg(unix)]
#[test]
fn trace_and_discovery_variables_never_reach_a_read_or_a_write() {
    use isolated_home::bounded_child::BoundedOutput as _;

    if isolated("trace_and_discovery_variables_never_reach_a_read_or_a_write") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    fs::create_dir(repository.join("sub")).unwrap();
    fs::write(repository.join("sub/inner.txt"), "i\n").unwrap();
    let traces: Vec<PathBuf> = [
        "GIT_TRACE",
        "GIT_TRACE2",
        "GIT_TRACE2_EVENT",
        "GIT_TRACE_SETUP",
        "GIT_TRACE_PERFORMANCE",
    ]
    .iter()
    .map(|name| base.join(format!("{name}.out")))
    .collect();
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            "child_works_with_trace_and_discovery_variables",
            "--nocapture",
        ])
        .env("MADE_TRACE_CHILD", &repository)
        .env("GIT_CEILING_DIRECTORIES", &repository)
        .env("GIT_DISCOVERY_ACROSS_FILESYSTEM", "0")
        .env("GIT_REPLACE_REF_BASE", "refs/nowhere/");
    for (name, trace) in [
        "GIT_TRACE",
        "GIT_TRACE2",
        "GIT_TRACE2_EVENT",
        "GIT_TRACE_SETUP",
        "GIT_TRACE_PERFORMANCE",
    ]
    .iter()
    .zip(&traces)
    {
        child.env(name, trace);
    }
    let output = child.bounded_output(None);
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for trace in &traces {
        assert!(!trace.exists(), "git traced to {}", trace.display());
    }
}

#[test]
fn child_works_with_trace_and_discovery_variables() {
    let Some(repository) = std::env::var_os("MADE_TRACE_CHILD") else {
        return;
    };
    isolated_home::private_home::require();
    let repository = PathBuf::from(repository);
    let inner = repository.join("sub");
    let runner = GitRunner::new();
    // A ceiling at the repository would stop discovery from `sub`.
    assert!(matches!(
        runner.read_branches(&inner),
        BranchListRead::Ready(_)
    ));
    assert_eq!(
        runner.write_branch(&inner, &create("topic")),
        BranchOutcome::Done
    );
    assert_eq!(
        runner.write_branch(&inner, &switch("main")),
        BranchOutcome::Done
    );
    assert_eq!(
        runner.write_branch(&inner, &delete("topic")),
        BranchOutcome::Done
    );
    let diff = runner.read_diff(
        &inner,
        &made_remote::git_diff::DiffRequest {
            side: made_remote::git_diff::DiffSide::Untracked,
            path: "inner.txt".into(),
            original: None,
        },
    );
    assert!(
        matches!(diff, made_remote::git_diff::GitDiffRead::Ready(_)),
        "{diff:?}"
    );
}

/// A bare repository inside the working tree is not discovered implicitly.
#[test]
fn an_embedded_bare_repository_is_not_used_for_reads_or_writes() {
    if isolated("an_embedded_bare_repository_is_not_used_for_reads_or_writes") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let embedded = repository.join("embedded.git");
    fs::create_dir_all(&embedded).unwrap();
    git_run(&embedded, &["init", "-q", "--bare", "-b", "trunk"]);
    // The same with an empty `.git` in it, which git passes over, and one that
    // names its objects elsewhere.
    let bare = |folder: PathBuf| {
        fs::create_dir_all(&folder).unwrap();
        git_run(&folder, &["init", "-q", "--bare", "-b", "trunk"]);
        folder
    };
    let passed_over = bare(repository.join("passed-over.git"));
    fs::create_dir(passed_over.join(".git")).unwrap();
    let elsewhere = repository.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("HEAD"), "ref: refs/heads/trunk\n").unwrap();
    fs::write(elsewhere.join("commondir"), "../embedded.git\n").unwrap();
    let inside = embedded.join("inside");
    fs::create_dir(&inside).unwrap();
    // A `.git` in it that git finds no repository in: what its `HEAD` names is
    // no ref, or its objects are where nothing is.
    let pretends = |name: &str| {
        let pretended = bare(repository.join(name)).join(".git");
        for folder in ["objects", "refs"] {
            fs::create_dir_all(pretended.join(folder)).unwrap();
        }
        fs::write(pretended.join("HEAD"), "ref: refs/heads/trunk\n").unwrap();
        pretended
    };
    let no_ref = pretends("no-ref.git");
    fs::write(no_ref.join("HEAD"), "ref: nowhere\n").unwrap();
    let no_common = pretends("no-common.git");
    fs::write(no_common.join("commondir"), "nowhere\n").unwrap();
    let detached = bare(repository.join("detached.git"));
    let commit = git_run(&repository, &["rev-parse", "HEAD"]);
    fs::write(detached.join("HEAD"), format!("{commit}\n")).unwrap();
    // In a worktree that lies in the `.git` of another: only what git itself
    // keeps there is its own.
    let hidden = repository.join(".git/hidden");
    git_run(
        &repository,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "hidden",
            hidden.to_str().unwrap(),
        ],
    );
    let in_hidden = bare(hidden.join("embedded.git"));
    // The git directory of a submodule, where git keeps it.
    fs::create_dir(repository.join(".git/modules")).unwrap();
    let kept = "--separate-git-dir=.git/modules/sub";
    git_run(&repository, &["init", "-q", kept, "sub"]);
    let refused = vec![
        embedded.clone(),
        inside,
        passed_over,
        elsewhere,
        no_ref.parent().unwrap().to_path_buf(),
        // Git passes over it and finds the one around it.
        no_ref,
        no_common.parent().unwrap().to_path_buf(),
        detached,
        in_hidden,
    ];
    #[cfg(unix)]
    let (refused, _locked) = {
        use std::os::unix::fs::{symlink, PermissionsExt};
        /// A folder locked by its mode, which could not be removed.
        struct Locked(PathBuf);
        impl Drop for Locked {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
            }
        }
        let mut refused = refused;
        let linked_head = bare(repository.join("linked-head.git"));
        fs::remove_file(linked_head.join("HEAD")).unwrap();
        symlink("refs/heads/trunk", linked_head.join("HEAD")).unwrap();
        refused.push(linked_head);
        // Reached through a link from a folder of the enclosing tree.
        let way = repository.join("way");
        symlink(embedded.join("refs/heads"), &way).unwrap();
        refused.push(way);
        // A `.git` that is neither a folder nor a file, and one git may not
        // look into, where the mode denies it.
        let pipe = bare(repository.join("pipe.git"));
        assert!(Command::new("mkfifo")
            .arg(pipe.join(".git"))
            .status()
            .unwrap()
            .success());
        refused.push(pipe);
        let locked = pretends("locked.git");
        let objects = Locked(locked.join("objects"));
        fs::set_permissions(&objects.0, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::metadata(objects.0.join(".")).is_err() {
            refused.push(locked.parent().unwrap().to_path_buf());
        }
        // A link whose `HEAD` names no ref is no repository either.
        let wrong = pretends("wrong-link.git");
        fs::remove_file(wrong.join("HEAD")).unwrap();
        symlink("nowhere", wrong.join("HEAD")).unwrap();
        refused.push(wrong.parent().unwrap().to_path_buf());
        (refused, objects)
    };
    // A folder that only looks like one is a folder of the enclosing tree.
    let notes = repository.join("notes");
    for folder in ["objects", "refs"] {
        fs::create_dir_all(notes.join(folder)).unwrap();
        // One of them alone does not make a repository.
        let half = repository.join(format!("only-{folder}"));
        fs::create_dir_all(half.join(folder)).unwrap();
        fs::write(half.join("HEAD"), "ref: refs/heads/trunk\n").unwrap();
    }
    fs::write(notes.join("HEAD"), "of the department\n").unwrap();
    let enclosed = [
        notes,
        repository.join("only-objects"),
        repository.join("only-refs"),
    ];
    let runner = GitRunner::new();
    #[cfg(unix)]
    let runners = {
        // A git before 2.38, which does not know `safe.bareRepository`.
        let old = script(
            temp.path(),
            "old-bare-git.sh",
            "#!/bin/sh\nfor argument; do shift; [ \"$argument\" = safe.bareRepository=explicit ] && argument=safe.bareRepository=all; set -- \"$@\" \"$argument\"; done\nexec git \"$@\"\n",
        );
        [
            runner.clone(),
            GitRunner::with_limits(&old, GitLimits::BOUNDED),
        ]
    };
    #[cfg(not(unix))]
    let runners = [runner.clone()];
    for runner in &runners {
        for folder in &refused {
            assert!(
                matches!(
                    runner.read_branches(folder),
                    BranchListRead::Unavailable { .. }
                ),
                "{}",
                folder.display()
            );
            for write in [create("topic"), switch("trunk")] {
                assert!(
                    !matches!(
                        runner.write_branch(folder, &write),
                        BranchOutcome::Done | BranchOutcome::Unchanged
                    ),
                    "{write:?}"
                );
            }
        }
        assert!(!embedded.join("refs/heads/topic").exists());
        for folder in &enclosed {
            assert!(
                matches!(runner.read_branches(folder), BranchListRead::Ready(_)),
                "{}",
                folder.display()
            );
        }
    }
    // The folder of a repository's own data is left to git, which uses it.
    #[cfg(unix)]
    for folder in [
        ".git",
        ".git/refs",
        ".git/worktrees/hidden",
        ".git/modules/sub",
    ] {
        let found = runners[1].read_branches(&repository.join(folder));
        assert!(
            matches!(found, BranchListRead::Ready(_)),
            "{folder}: {found:?}"
        );
    }
    // The enclosing working tree and its linked worktrees are unaffected.
    assert!(matches!(
        runner.read_branches(&repository),
        BranchListRead::Ready(_)
    ));
    let linked = temp.path().join("linked-wt");
    git_run(
        &repository,
        &["worktree", "add", "-q", linked.to_str().unwrap(), "fix-b"],
    );
    assert!(matches!(
        runner.read_branches(&linked),
        BranchListRead::Ready(_)
    ));
    assert_eq!(
        runner.write_branch(&linked, &create("from-linked")),
        BranchOutcome::Done
    );
    // A linked worktree inside a bare repository has a `.git` of its own.
    let within = embedded.join("tree");
    git_run(
        &repository,
        &[
            "worktree",
            "add",
            "-q",
            within.to_str().unwrap(),
            "feature/a",
        ],
    );
    assert!(matches!(
        runner.read_branches(&within),
        BranchListRead::Ready(_)
    ));
}

// --- round two: hook configuration shapes, pipes held by descendants ----------------

/// A repository whose configuration defines hooks of the given names for
/// `post-checkout` and `reference-transaction`, with the program they run.
#[cfg(unix)]
fn configure_hooks(repository: &Path, hook: &Path, names: &[&str]) {
    for name in names {
        git_run(
            repository,
            &[
                "config",
                &format!("hook.{name}.command"),
                hook.to_str().unwrap(),
            ],
        );
        for event in ["post-checkout", "reference-transaction"] {
            git_run(
                repository,
                &["config", "--add", &format!("hook.{name}.event"), event],
            );
        }
    }
}

/// Whether `program` (plain git by default) runs configured hooks at all, with
/// the marker removed again and HEAD back on `main`.
#[cfg(unix)]
fn git_runs_config_hooks(repository: &Path, marker: &Path, program: &str) -> bool {
    let switch = |branch: &str| {
        Command::new(program)
            .arg("-C")
            .arg(repository)
            .args(["switch", "-q", branch])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("GIT_CONFIG_SYSTEM")
            .output()
            .unwrap()
            .status
            .success()
    };
    let _ = fs::remove_file(marker);
    assert!(switch("feature/a"));
    let ran = marker.exists();
    assert!(switch("main"));
    let _ = fs::remove_file(marker);
    ran
}

#[cfg(unix)]
#[test]
fn dotted_and_quoted_hook_names_and_a_top_level_hook_key_are_handled() {
    if isolated("dotted_and_quoted_hook_names_and_a_top_level_hook_key_are_handled") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let (hook, marker) = passing_marker(&base, "shape-hook");
    configure_hooks(&repository, &hook, &["my.hook", "a b", "q\"uoted"]);
    // A key with no subsection is a setting, not a hook.
    git_run(&repository, &["config", "hook.jobs", "4"]);
    if !git_runs_config_hooks(&repository, &marker, "git") {
        eprintln!("SKIPPED dotted_and_quoted_hook_names: this git has no config hooks");
        return;
    }
    let runner = GitRunner::new();
    run_hook_writes(&runner, &repository, &marker, "dotted and quoted");
    // The setting alone never refuses a write.
    assert_eq!(
        runner.write_branch(&repository, &create("after")),
        BranchOutcome::Done
    );
}

#[cfg(unix)]
#[test]
fn a_top_level_hook_key_alone_does_not_refuse_a_write() {
    if isolated("a_top_level_hook_key_alone_does_not_refuse_a_write") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    git_run(&repository, &["config", "hook.jobs", "4"]);
    assert_eq!(
        GitRunner::new().write_branch(&repository, &create("topic")),
        BranchOutcome::Done
    );
}

#[cfg(unix)]
#[test]
fn hooks_from_an_include_if_and_from_the_global_scope_never_run() {
    if isolated("hooks_from_an_include_if_and_from_the_global_scope_never_run") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let (hook, marker) = passing_marker(&base, "scoped-hook");

    // includeIf: the included file defines the hook for this repository only.
    let included = base.join("conditional.cfg");
    fs::write(
        &included,
        format!(
            "[hook \"cond\"]\n\tcommand = {}\n\tevent = post-checkout\n\tevent = reference-transaction\n",
            hook.display()
        ),
    )
    .unwrap();
    git_run(
        &repository,
        &[
            "config",
            &format!("includeIf.gitdir:{}/.git.path", repository.display()),
            included.to_str().unwrap(),
        ],
    );
    if !git_runs_config_hooks(&repository, &marker, "git") {
        eprintln!("SKIPPED hooks_from_an_include_if: this git has no config hooks");
        return;
    }
    let runner = GitRunner::new();
    run_hook_writes(&runner, &repository, &marker, "includeIf");

    // The user's global configuration.
    let home = base.join("hook-home");
    fs::create_dir_all(home.join("xdg")).unwrap();
    fs::write(
        home.join(".gitconfig"),
        format!(
            "[hook \"global\"]\n\tcommand = {}\n\tevent = post-checkout\n\tevent = reference-transaction\n",
            hook.display()
        ),
    )
    .unwrap();
    let wrapper = script(
        &base,
        "hook-home-git.sh",
        &format!(
            "#!/bin/sh\nHOME='{home}' XDG_CONFIG_HOME='{home}/xdg' exec git \"$@\"\n",
            home = home.display()
        ),
    );
    git_run(
        &repository,
        &[
            "config",
            "--unset",
            &format!("includeIf.gitdir:{}/.git.path", repository.display()),
        ],
    );
    let ran = Command::new(&wrapper)
        .arg("-C")
        .arg(&repository)
        .args(["switch", "-q", "feature/a"])
        .output()
        .unwrap();
    assert!(ran.status.success());
    assert!(
        marker.exists(),
        "control: the global hook runs in plain git"
    );
    git_run(&repository, &["switch", "-q", "main"]);
    let _ = fs::remove_file(&marker);
    let runner = GitRunner::with_limits(&wrapper, GitLimits::BOUNDED);
    run_hook_writes(&runner, &repository, &marker, "global");
}

/// A descendant that inherited git's pipes and outlives it must not hold a
/// read or a write: both return, and the descendant is swept.
#[cfg(unix)]
#[test]
fn a_descendant_holding_git_s_pipes_stalls_neither_a_read_nor_a_write() {
    if isolated("a_descendant_holding_git_s_pipes_stalls_neither_a_read_nor_a_write") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let read_pid = base.join("read-holder.pid");
    let write_pid = base.join("write-holder.pid");
    let holding = script(
        &base,
        "holding-git.sh",
        &format!(
            "#!/bin/sh\ncase \"$*\" in\n*for-each-ref*) sleep 30 &\necho $! > '{read}'\nexit 0 ;;\n*' branch '*) sleep 30 &\necho $! > '{write}'\nexit 0 ;;\nesac\nexec git \"$@\"\n",
            read = read_pid.display(),
            write = write_pid.display()
        ),
    );
    let runner = GitRunner::with_limits(&holding, GitLimits::BOUNDED);
    let started = Instant::now();
    assert!(matches!(
        runner.read_branches(&repository),
        BranchListRead::Ready(_)
    ));
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "the read waited for the holder: {:?}",
        started.elapsed()
    );
    let started = Instant::now();
    assert_eq!(
        runner.write_branch(&repository, &delete("fix-b")),
        BranchOutcome::Done
    );
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "the write waited for the holder: {:?}",
        started.elapsed()
    );
    assert!(pid_is_gone(&read_pid), "the read's holder survived");
    assert!(pid_is_gone(&write_pid), "the write's holder survived");
}

// --- round four: pipe holders outside git's group, quitting during the reads before a write ----------

/// A pipe holder in its own session, which the sweep of git's process group
/// misses, as a process another thread starts is when it inherits the pipes:
/// what git wrote before it exited is the whole output, of a read and of a
/// write, and nobody waits for the holder.
#[cfg(unix)]
#[test]
fn a_pipe_holder_outside_git_s_group_stalls_neither_a_read_nor_a_write() {
    if isolated("a_pipe_holder_outside_git_s_group_stalls_neither_a_read_nor_a_write") {
        return;
    }
    let perl = Command::new("perl")
        .arg("-v")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    if !perl {
        eprintln!("SKIPPED a_pipe_holder_outside_git_s_group: perl is not installed");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let read_pid = base.join("session-read.pid");
    let write_pid = base.join("session-write.pid");
    let holder = |pid: &Path| {
        format!(
            "perl -MPOSIX -e 'exit 0 if fork; POSIX::setsid(); open(F, \">{0}\"); print F $$; close F; sleep 30'; while [ ! -s '{0}' ]; do sleep 0.05; done",
            pid.display()
        )
    };
    let holding = script(
        &base,
        "session-git.sh",
        &format!(
            "#!/bin/sh\ncase \"$*\" in\n*for-each-ref*) {read} ;;\n*' branch '*) {write} ;;\nesac\nexec git \"$@\"\n",
            read = holder(&read_pid),
            write = holder(&write_pid)
        ),
    );
    let runner = GitRunner::with_limits(&holding, GitLimits::BOUNDED);
    let listed = GitRunner::with_limits("git", GitLimits::BOUNDED).read_branches(&repository);
    assert!(matches!(listed, BranchListRead::Ready(_)), "{listed:?}");
    let started = Instant::now();
    assert_eq!(runner.read_branches(&repository), listed);
    let outcome = runner.write_branch(&repository, &delete("fix-b"));
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(outcome, BranchOutcome::Done);
    assert!(!branches(&repository).contains("fix-b"));
    for pid_file in [&read_pid, &write_pid] {
        assert!(!pid_is_gone(pid_file), "the holder held nothing");
        if let Ok(pid) = fs::read_to_string(pid_file) {
            let _ = Command::new("kill").args(["-9", pid.trim()]).output();
        }
    }
}

#[cfg(unix)]
#[test]
fn quitting_during_the_reads_before_a_write_never_starts_the_write() {
    if isolated("quitting_during_the_reads_before_a_write_never_starts_the_write") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let log = base.join("argv.log");
    let reading = base.join("reading");
    // The hook-configuration read, which precedes every write, takes until its
    // own deadline.
    let slow_read = script(
        &base,
        "slow-read-git.sh",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$*\" in *--get-regexp*hook*) echo started > '{}'; sleep 30 ;; esac\nexec git \"$@\"\n",
            log.display(),
            reading.display()
        ),
    );
    let runner = GitRunner::with_limits(&slow_read, GitLimits::BOUNDED);
    let before = branches(&repository);

    let abort = std::sync::Arc::new(AtomicBool::new(false));
    let stopper = abort_after(&reading, &abort);
    let control = WriteControl {
        abort: Some(&abort),
        ..WriteControl::default()
    };
    let outcome = runner.write_branch_with(&repository, &create("topic"), &control);
    let aborted = stopper.join().unwrap();
    assert!(
        matches!(outcome, BranchOutcome::Unavailable { .. }),
        "{outcome:?}"
    );
    assert!(
        aborted.elapsed() < Duration::from_secs(5),
        "the read ignored the quit"
    );
    let logged = fs::read_to_string(&log).unwrap();
    assert!(
        !logged.lines().any(|line| line.contains(" switch ")),
        "a write was started while quitting: {logged}"
    );
    assert_eq!(branches(&repository), before);

    // Already quitting: nothing is spawned at all.
    fs::remove_file(&log).unwrap();
    let outcome = runner.write_branch_with(&repository, &switch("feature/a"), &control);
    assert!(
        matches!(outcome, BranchOutcome::Unavailable { .. }),
        "{outcome:?}"
    );
    assert!(!log.exists(), "git was started after quitting began");
}
