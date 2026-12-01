//! The hardened discard writes (restore working-tree files, unstage) with real
//! temporary repositories.

#[path = "../../made-app/tests/isolated_home/mod.rs"]
mod isolated_home;

use isolated_home::isolated;

#[cfg(unix)]
use made_remote::git::COPY_LETTER;
use made_remote::git::{
    is_read_only_git_args, GitCommand, GitLimits, GitRunner, READ_ONLY_GIT_ARGUMENTS,
};
use made_remote::git_branch::{is_branch_write_args, BRANCH_WRITE_ARGUMENTS};
use made_remote::git_discard::{
    is_discard_write_args, record_states, DiscardKind, DiscardOutcome, DiscardReport,
    DiscardRequest, DiscardTarget, PathOutcome, SkipReason, DISCARD_WRITE_ARGUMENTS,
    EMPTY_TREE_SHA1, EMPTY_TREE_SHA256,
};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};
#[cfg(unix)]
use {
    made_remote::{
        git_branch::WriteControl,
        git_discard::{
            FileAfter, RecordedState, UntrackedRequest, UntrackedTarget,
            DISCARD_FILE_FILTERS_MESSAGE, MAX_RECORDED_CONTENT, RESTORE_GROUP,
            UNTRACKED_GROUP_LIFE,
        },
    },
    std::{
        sync::atomic::{AtomicBool, Ordering},
        time::{Duration, Instant},
    },
};

/// A runner with `program` that prepares its lists in a directory of these
/// tests, never in the user's.
fn with_limits(program: impl Into<OsString>, limits: GitLimits) -> GitRunner {
    let lists = std::env::temp_dir().join(format!("made-discard-tests-{}", std::process::id()));
    GitRunner::with_limits(program, limits).with_list_directory(lists)
}

/// The git on `PATH`.
fn plain() -> GitRunner {
    with_limits("git", GitLimits::BOUNDED)
}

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
    String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned()
}

/// Succeeds or not, returning the exit state and combined output.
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

/// `path` as git takes it for a repository: a canonical path on Windows has a
/// prefix that git reads as a host name.
fn git_url(path: &Path) -> String {
    let path = path.to_str().unwrap();
    path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
}

/// `a.txt`, `b.txt`, `c.txt`, `dir/d.txt` and `t.txt`, committed on `main`.
fn fixture(base: &Path) -> PathBuf {
    let repository = base.join("repo");
    fs::create_dir_all(repository.join("dir")).unwrap();
    git_run(&repository, &["init", "-q", "-b", "main"]);
    // Whatever the configuration of the host says.
    git_run(&repository, &["config", "core.autocrlf", "false"]);
    for (name, text) in [
        ("a.txt", "one\n"),
        ("b.txt", "two\n"),
        ("c.txt", "three\n"),
        ("dir/d.txt", "four\n"),
        ("t.txt", "five\n"),
    ] {
        fs::write(repository.join(name), text).unwrap();
    }
    git_run(&repository, &["add", "-A"]);
    git_run(&repository, &["commit", "-q", "-m", "first"]);
    repository
}

fn status(repository: &Path) -> String {
    git_run(repository, &["status", "--porcelain"])
}

fn read(repository: &Path, name: &str) -> String {
    fs::read_to_string(repository.join(name)).unwrap()
}

fn target(path: &str, letter: char) -> DiscardTarget {
    DiscardTarget {
        path: path.into(),
        original: None,
        letter,
        state: None,
    }
}

#[cfg(unix)]
fn target_at(path: &Path, letter: char) -> DiscardTarget {
    DiscardTarget {
        path: path.to_path_buf(),
        ..target("", letter)
    }
}

/// The rename or copy `original` to `path`.
#[cfg(unix)]
fn moved(original: &str, path: &str, letter: char) -> DiscardTarget {
    DiscardTarget {
        original: Some(original.into()),
        ..target(path, letter)
    }
}

/// A restore whose question opens now: the state of each file is recorded.
fn restore(repository: &Path, targets: &[(&str, char)]) -> DiscardRequest {
    let targets = targets
        .iter()
        .map(|(path, letter)| target(path, *letter))
        .collect();
    asked(
        repository,
        DiscardRequest {
            kind: DiscardKind::Restore,
            root: PathBuf::new(),
            targets,
        },
    )
}

/// Record the state of every target of a restore.
fn asked(repository: &Path, mut request: DiscardRequest) -> DiscardRequest {
    for target in &mut request.targets {
        target.state = record_states(repository, std::slice::from_ref(&target.path)).pop();
    }
    request
}

fn unstage(targets: &[(&str, char)]) -> DiscardRequest {
    unstage_of(
        targets
            .iter()
            .map(|(path, letter)| target(path, *letter))
            .collect(),
    )
}

fn unstage_of(targets: Vec<DiscardTarget>) -> DiscardRequest {
    DiscardRequest {
        kind: DiscardKind::Unstage,
        root: PathBuf::new(),
        targets,
    }
}

#[track_caller]
fn report(outcome: DiscardOutcome) -> DiscardReport {
    match outcome {
        DiscardOutcome::Finished(report) => report,
        other => panic!("expected a result per path, got {other:?}"),
    }
}

/// The result of each target in request order.
#[track_caller]
fn results(outcome: DiscardOutcome) -> Vec<(String, PathOutcome)> {
    report(outcome)
        .paths
        .into_iter()
        .map(|result| (result.path.to_string_lossy().into_owned(), result.outcome))
        .collect()
}

#[track_caller]
fn done(outcome: DiscardOutcome) {
    let report = report(outcome);
    assert!(!report.failed(), "{report:?}");
    assert!(
        report
            .paths
            .iter()
            .all(|result| result.outcome == PathOutcome::Done),
        "{report:?}"
    );
    assert_eq!(report.message, None);
}

/// The single target was skipped for `reason`.
#[track_caller]
fn skipped(outcome: DiscardOutcome, reason: SkipReason) {
    let results = results(outcome);
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0].1, PathOutcome::Skipped(reason), "{results:?}");
}

/// Whether the reason sends the user to the terminal.
#[cfg(unix)]
fn points_to_the_terminal(reason: SkipReason) -> bool {
    reason.message().contains("in the terminal")
}

/// Git failed without changing the single target: its message.
#[cfg(unix)]
#[track_caller]
fn failed_message(outcome: DiscardOutcome) -> String {
    let report = report(outcome);
    assert!(report.failed(), "{report:?}");
    assert_eq!(report.paths[0].outcome, PathOutcome::NotDone, "{report:?}");
    report.message.unwrap()
}

#[cfg(unix)]
fn refused_message(outcome: DiscardOutcome) -> String {
    match outcome {
        DiscardOutcome::Refused { message } => message,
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

/// A program that records that it ran and succeeds.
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

/// A git that logs its arguments and the variables a write must pin to
/// `log`, then runs the real git. `extra` is shell inserted before the exec.
#[cfg(unix)]
fn logging_git(base: &Path, name: &str, log: &Path, extra: &str) -> PathBuf {
    script(
        base,
        name,
        &format!(
            "#!/bin/sh\nprintf '%s|locks=%s|editor=%s|prompt=%s|lazy=%s|literal=%s\\n' \"$*\" \"$GIT_OPTIONAL_LOCKS\" \"$GIT_EDITOR\" \"$GIT_TERMINAL_PROMPT\" \"$GIT_NO_LAZY_FETCH\" \"$GIT_LITERAL_PATHSPECS\" >> '{}'\n{extra}\nexec git \"$@\"\n",
            log.display()
        ),
    )
}

/// A git whose `restore` has no `--pathspec-from-file`: its usage text omits
/// it and the option is rejected.
#[cfg(unix)]
fn old_restore_git(base: &Path, name: &str, log: &Path) -> PathBuf {
    logging_git(
        base,
        name,
        log,
        "case \"$*\" in\n *' restore -h') echo 'usage: git restore [<options>] [--source=<branch>] <file>...'; exit 129 ;;\n *--pathspec-from-file*) echo 'error: unknown option `pathspec-from-file'\"'\"'' >&2; exit 129 ;;\nesac",
    )
}

// --- the closed sets -------------------------------------------------------------

#[test]
fn the_discard_write_set_is_exactly_eight_restore_vectors() {
    let file = ["--pathspec-from-file=-", "--pathspec-file-nul"];
    let sha1 = format!("--source={EMPTY_TREE_SHA1}");
    let sha256 = format!("--source={EMPTY_TREE_SHA256}");
    assert_eq!(EMPTY_TREE_SHA1, "4b825dc642cb6eb9a060e54bf8d69288fbee4904");
    assert_eq!(
        EMPTY_TREE_SHA256,
        "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321"
    );
    let mut expected: Vec<Vec<String>> = Vec::new();
    for source in [None, Some(&sha1), Some(&sha256)] {
        for side in ["--worktree", "--staged"] {
            if source.is_some() && side == "--worktree" {
                continue;
            }
            for from_file in [false, true] {
                let mut args = vec!["restore".to_owned(), side.to_owned()];
                if let Some(source) = source {
                    args.push(source.clone());
                }
                if from_file {
                    args.extend(file.iter().map(|part| (*part).to_owned()));
                }
                args.push("--".to_owned());
                expected.push(args);
            }
        }
    }
    assert_eq!(expected.len(), 8);
    assert_eq!(DISCARD_WRITE_ARGUMENTS.len(), 8);
    for args in &expected {
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        assert!(
            DISCARD_WRITE_ARGUMENTS.contains(&borrowed.as_slice()),
            "missing {borrowed:?}"
        );
        assert!(is_discard_write_args(&borrowed));
    }
    for args in DISCARD_WRITE_ARGUMENTS {
        assert_eq!(args[0], "restore");
        assert_eq!(
            *args.last().unwrap(),
            "--",
            "{args:?} ends in the separator"
        );
        assert!(!is_read_only_git_args(args), "{args:?} is also a read");
        assert!(
            !is_branch_write_args(args),
            "{args:?} is also a branch write"
        );
        for forbidden in [
            "--force",
            "-f",
            "--ours",
            "--theirs",
            "--merge",
            "--recurse-submodules",
            "--overlay",
            "--ignore-unmerged",
            "--patch",
            "-p",
            "--source=HEAD",
        ] {
            assert!(!args.contains(&forbidden), "{args:?} contains {forbidden}");
        }
        assert!(
            args.contains(&"--worktree") ^ args.contains(&"--staged"),
            "{args:?} acts on exactly one side"
        );
    }
    // Nothing else is a discard write, and the branch write set is unchanged.
    assert_eq!(BRANCH_WRITE_ARGUMENTS.len(), 4);
    for args in [
        &["restore", "--source=HEAD", "--"][..],
        &["restore", "--worktree", "--staged", "--"],
        &["restore", "--staged", "x"],
        &["restore", "--worktree", "--source=HEAD~1", "--"],
        &["restore", "-h"],
        &["reset", "--", "x"],
        &["checkout", "--", "x"],
        &["clean", "-f"],
        &["rm", "--cached", "x"],
        &["stash"],
    ] {
        assert!(!is_discard_write_args(args), "{args:?}");
    }
}

#[test]
fn the_object_format_and_restore_usage_probes_are_read_only_templates() {
    assert_eq!(GitCommand::ALL.len(), 24);
    assert_eq!(GitCommand::ALL.len(), READ_ONLY_GIT_ARGUMENTS.len());
    for command in [GitCommand::ObjectFormat, GitCommand::RestoreUsage] {
        assert!(GitCommand::ALL.contains(&command));
        assert!(is_read_only_git_args(command.args()), "{}", command.label());
        assert!(!command.takes_operands());
        assert!(!is_discard_write_args(command.args()));
    }
    assert_eq!(
        GitCommand::ObjectFormat.args(),
        &["rev-parse", "--show-object-format"]
    );
    assert_eq!(GitCommand::RestoreUsage.args(), &["restore", "-h"]);
}

// --- restore ---------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn restore_returns_a_modified_deleted_and_type_changed_path_to_the_index() {
    if isolated("restore_returns_a_modified_deleted_and_type_changed_path_to_the_index") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    fs::write(repository.join("a.txt"), "edited\n").unwrap();
    fs::remove_file(repository.join("b.txt")).unwrap();
    fs::remove_file(repository.join("t.txt")).unwrap();
    std::os::unix::fs::symlink("a.txt", repository.join("t.txt")).unwrap();
    fs::write(repository.join("c.txt"), "kept edit\n").unwrap();
    assert_eq!(
        status(&repository),
        " M a.txt\n D b.txt\n M c.txt\n T t.txt"
    );

    let outcome = plain().write_discard(
        &repository,
        &restore(
            &repository,
            &[("a.txt", 'M'), ("b.txt", 'D'), ("t.txt", 'M')],
        ),
    );
    done(outcome);
    assert_eq!(read(&repository, "a.txt"), "one\n");
    assert_eq!(read(&repository, "b.txt"), "two\n");
    assert!(!fs::symlink_metadata(repository.join("t.txt"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(read(&repository, "t.txt"), "five\n");
    // Only the listed paths were touched.
    assert_eq!(status(&repository), " M c.txt");
    assert_eq!(read(&repository, "c.txt"), "kept edit\n");
}

#[test]
fn partially_staged_files_discard_each_side_independently() {
    if isolated("partially_staged_files_discard_each_side_independently") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let partial = |repository: &Path| {
        fs::write(repository.join("a.txt"), "staged\n").unwrap();
        git_run(repository, &["add", "a.txt"]);
        fs::write(repository.join("a.txt"), "working\n").unwrap();
        assert_eq!(status(repository), "MM a.txt");
    };
    let runner = plain();

    // The "Changes" row: the working tree becomes the index; the staged side
    // is kept.
    partial(&repository);
    done(runner.write_discard(&repository, &restore(&repository, &[("a.txt", 'M')])));
    assert_eq!(read(&repository, "a.txt"), "staged\n");
    assert_eq!(status(&repository), "M  a.txt");
    git_run(&repository, &["restore", "--staged", "--worktree", "a.txt"]);

    // The "Staged Changes" row: the index becomes HEAD; the working tree is
    // kept.
    partial(&repository);
    done(runner.write_discard(&repository, &unstage(&[("a.txt", 'M')])));
    assert_eq!(read(&repository, "a.txt"), "working\n");
    assert_eq!(status(&repository), " M a.txt");
    assert_eq!(git_run(&repository, &["show", ":a.txt"]), "one");
}

// --- unstage ---------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn unstage_handles_modification_addition_deletion_and_rename_with_both_paths() {
    if isolated("unstage_handles_modification_addition_deletion_and_rename_with_both_paths") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    fs::write(repository.join("a.txt"), "staged edit\n").unwrap();
    fs::write(repository.join("added.txt"), "new\n").unwrap();
    git_run(&repository, &["add", "a.txt", "added.txt"]);
    git_run(&repository, &["rm", "-q", "b.txt"]);
    fs::create_dir_all(repository.join("moved")).unwrap();
    git_run(&repository, &["mv", "dir/d.txt", "moved/d.txt"]);
    assert_eq!(
        status(&repository),
        "M  a.txt\nA  added.txt\nD  b.txt\nR  dir/d.txt -> moved/d.txt"
    );

    let request = unstage_of(vec![
        target("a.txt", 'M'),
        target("added.txt", 'A'),
        target("b.txt", 'D'),
        moved("dir/d.txt", "moved/d.txt", 'R'),
    ]);
    done(plain().write_discard(&repository, &request));
    assert_eq!(
        status(&repository),
        " M a.txt\n D b.txt\n D dir/d.txt\n?? added.txt\n?? moved/"
    );
    // Nothing on disk changed.
    assert_eq!(read(&repository, "a.txt"), "staged edit\n");
    assert_eq!(read(&repository, "added.txt"), "new\n");
    assert_eq!(read(&repository, "moved/d.txt"), "four\n");
    assert!(!repository.join("b.txt").exists());
}

#[test]
fn a_staged_submodule_pointer_is_unstaged_without_entering_the_submodule() {
    if isolated("a_staged_submodule_pointer_is_unstaged_without_entering_the_submodule") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let upstream = base.join("upstream");
    fs::create_dir_all(&upstream).unwrap();
    git_run(&upstream, &["init", "-q", "-b", "main"]);
    fs::write(upstream.join("u.txt"), "u\n").unwrap();
    git_run(&upstream, &["add", "-A"]);
    git_run(&upstream, &["commit", "-q", "-m", "u"]);
    let repository = fixture(&base);
    git_run(
        &repository,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &git_url(&upstream),
            "subm",
        ],
    );
    git_run(&repository, &["commit", "-q", "-m", "add the submodule"]);
    let submodule = repository.join("subm");
    fs::write(submodule.join("v.txt"), "v\n").unwrap();
    git_run(&submodule, &["add", "-A"]);
    git_run(&submodule, &["commit", "-q", "-m", "v"]);
    let new_head = git_run(&submodule, &["rev-parse", "HEAD"]);
    git_run(&repository, &["add", "subm"]);
    assert_eq!(status(&repository), "M  subm");
    // A hook of the submodule and a recursing configuration: neither may act.
    git_run(&repository, &["config", "submodule.recurse", "true"]);
    #[cfg(unix)]
    let marker = {
        let hooks = repository.join(".git/modules/subm/hooks");
        fs::create_dir_all(&hooks).unwrap();
        let (hook, marker) = passing_marker(&base, "submodule-hook");
        for name in [
            "post-checkout",
            "post-index-change",
            "reference-transaction",
        ] {
            fs::copy(&hook, hooks.join(name)).unwrap();
        }
        marker
    };

    done(plain().write_discard(&repository, &unstage(&[("subm", 'M')])));
    // Before any plain git runs in the submodule, which may run its hooks.
    #[cfg(unix)]
    assert!(!marker.exists(), "a hook of the submodule ran");
    assert_eq!(status(&repository), " M subm");
    assert_eq!(git_run(&submodule, &["rev-parse", "HEAD"]), new_head);
    assert_eq!(git_run(&submodule, &["status", "--porcelain"]), "");
}

/// An unborn repository with `f.txt` and `g.txt` staged.
fn unborn(base: &Path, format: Option<&str>) -> Option<PathBuf> {
    let repository = base.join(format!("unborn-{}", format.unwrap_or("sha1")));
    fs::create_dir_all(&repository).unwrap();
    let mut args = vec!["init", "-q", "-b", "main"];
    let flag;
    if let Some(format) = format {
        flag = format!("--object-format={format}");
        args.push(&flag);
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(&repository)
        .args(&args)
        .output()
        .unwrap();
    if !output.status.success() {
        return None;
    }
    fs::write(repository.join("f.txt"), "f\n").unwrap();
    fs::write(repository.join("g.txt"), "g\n").unwrap();
    git_run(&repository, &["add", "-A"]);
    assert_eq!(status(&repository), "A  f.txt\nA  g.txt");
    Some(repository)
}

#[test]
fn unstage_in_an_unborn_sha1_repository_keeps_the_file() {
    if isolated("unstage_in_an_unborn_sha1_repository_keeps_the_file") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = unborn(temp.path(), None).unwrap();
    assert_eq!(
        git_run(&repository, &["rev-parse", "--show-object-format"]),
        "sha1"
    );
    done(plain().write_discard(&repository, &unstage(&[("f.txt", 'A')])));
    assert_eq!(status(&repository), "A  g.txt\n?? f.txt");
    assert_eq!(read(&repository, "f.txt"), "f\n");
    // The other file is untouched and the repository is still unborn.
    assert!(!git_try(&repository, &["rev-parse", "--verify", "-q", "HEAD"]).0);
}

#[test]
fn unstage_in_an_unborn_sha256_repository_keeps_the_file() {
    if isolated("unstage_in_an_unborn_sha256_repository_keeps_the_file") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let Some(repository) = unborn(temp.path(), Some("sha256")) else {
        eprintln!("SKIPPED: this git cannot create a sha256 repository");
        return;
    };
    assert_eq!(
        git_run(&repository, &["rev-parse", "--show-object-format"]),
        "sha256"
    );
    done(plain().write_discard(&repository, &unstage(&[("f.txt", 'A'), ("g.txt", 'A')])));
    assert_eq!(status(&repository), "?? f.txt\n?? g.txt");
    assert_eq!(read(&repository, "f.txt"), "f\n");
}

/// A git that prints the object-format flag back, as git before 2.29 does for
/// an option it does not know, or prints `answer` for it.
#[cfg(unix)]
fn object_format_git(base: &Path, name: &str, log: &Path, answer: &str) -> PathBuf {
    logging_git(
        base,
        name,
        log,
        &format!("case \"$*\" in *--show-object-format*) echo '{answer}'; exit 0 ;; esac"),
    )
}

#[cfg(unix)]
#[test]
fn an_echoed_object_format_flag_means_sha1_and_any_other_answer_refuses() {
    if isolated("an_echoed_object_format_flag_means_sha1_and_any_other_answer_refuses") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = unborn(&base, None).unwrap();
    let log = base.join("echo.log");
    let echo = object_format_git(&base, "echo-git", &log, "--show-object-format");
    let runner = with_limits(&echo, GitLimits::BOUNDED);
    done(runner.write_discard(&repository, &unstage(&[("f.txt", 'A')])));
    assert_eq!(status(&repository), "A  g.txt\n?? f.txt");
    let logged = fs::read_to_string(&log).unwrap();
    assert!(
        logged.contains(&format!("--source={EMPTY_TREE_SHA1}")),
        "the sha1 empty tree was not used: {logged}"
    );
    assert!(!logged.contains(EMPTY_TREE_SHA256));

    // Anything else is refused and nothing is written.
    let before = status(&repository);
    for answer in ["sha512", "", "SHA1", "--show-object-format x"] {
        let log = base.join(format!("other-{}.log", answer.len()));
        let other = object_format_git(&base, &format!("other-git-{}", answer.len()), &log, answer);
        let runner = with_limits(&other, GitLimits::BOUNDED);
        let outcome = runner.write_discard(&repository, &unstage(&[("g.txt", 'A')]));
        let message = refused_message(outcome);
        assert!(message.contains("object format"), "{answer:?}: {message}");
        assert_eq!(status(&repository), before, "{answer:?}");
        let logged = fs::read_to_string(&log).unwrap();
        assert!(
            !logged
                .lines()
                .any(|line| line.contains(" restore --staged")),
            "a write ran after {answer:?}: {logged}"
        );
    }

    // A failing read is refused too.
    let failing = logging_git(
        &base,
        "format-fails-git",
        &base.join("format-fails.log"),
        "case \"$*\" in *--show-object-format*) echo 'fatal: bad object format' >&2; exit 128 ;; esac",
    );
    let runner = with_limits(&failing, GitLimits::BOUNDED);
    let message = refused_message(runner.write_discard(&repository, &unstage(&[("g.txt", 'A')])));
    assert!(message.contains("object format"), "{message}");
}

// --- literal paths, probe and batches -----------------------------------------------

/// Create `name` in `folder` and tell whether it is there under that name:
/// some filesystems refuse or rewrite names that are not text.
#[cfg(unix)]
fn keeps_name(folder: &Path, name: &std::ffi::OsStr) -> bool {
    fs::write(folder.join(name), "base\n").is_ok()
        && fs::read_dir(folder)
            .unwrap()
            .flatten()
            .any(|entry| entry.file_name() == name)
}

/// Modified tracked files with names git could mistake for patterns, options or
/// pathspec magic, plus `b.txt`.
#[cfg(unix)]
fn awkward_fixture(base: &Path) -> (PathBuf, Vec<PathBuf>) {
    let repository = base.join("awkward");
    fs::create_dir_all(&repository).unwrap();
    git_run(&repository, &["init", "-q", "-b", "main"]);
    let mut names: Vec<PathBuf> = [
        "*.txt",
        "a[1].txt",
        ":x.md",
        "-rf.txt",
        "with space.txt",
        "line\nbreak.txt",
        ":(exclude)b.txt",
        "b.txt",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let raw = PathBuf::from(std::ffi::OsStr::from_bytes(b"bad-\xff\xfe.txt"));
        if keeps_name(&repository, raw.as_os_str()) {
            names.push(raw);
        }
    }
    for name in &names {
        fs::write(repository.join(name), "base\n").unwrap();
    }
    git_run(&repository, &["add", "-A"]);
    git_run(&repository, &["commit", "-q", "-m", "names"]);
    for name in &names {
        fs::write(repository.join(name), "edited\n").unwrap();
    }
    (repository, names)
}

#[cfg(unix)]
fn each_name_is_discarded_exactly(runner: &GitRunner, repository: &Path, names: &[PathBuf]) {
    let edited = |name: &Path| fs::read(repository.join(name)).unwrap() == b"edited\n";
    for (index, name) in names.iter().enumerate() {
        assert!(edited(name), "{name:?} was changed early");
        let request = asked(
            repository,
            DiscardRequest {
                kind: DiscardKind::Restore,
                root: PathBuf::new(),
                targets: vec![target_at(name, 'M')],
            },
        );
        done(runner.write_discard(repository, &request));
        assert_eq!(
            fs::read(repository.join(name)).unwrap(),
            b"base\n",
            "{name:?} was not restored"
        );
        for other in &names[index + 1..] {
            assert!(edited(other), "discarding {name:?} also restored {other:?}");
        }
    }
}

#[cfg(unix)]
#[test]
fn literal_paths_are_acted_on_exactly_through_the_pathspec_file() {
    if isolated("literal_paths_are_acted_on_exactly_through_the_pathspec_file") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let (repository, names) = awkward_fixture(&base);
    assert!(names.len() >= 8);
    let log = base.join("file-form.log");
    let logging = logging_git(&base, "file-form-git", &log, "");
    let runner = with_limits(&logging, GitLimits::BOUNDED);
    each_name_is_discarded_exactly(&runner, &repository, &names);
    let logged = fs::read_to_string(&log).unwrap();
    assert!(
        logged.contains("restore --worktree --pathspec-from-file=- --pathspec-file-nul --|"),
        "{logged}"
    );
    assert!(logged.contains("|literal=1"), "{logged}");
    // No name reached the command line.
    assert!(!logged.contains("rf.txt"), "{logged}");

    // The same names through an unstage.
    for name in &names {
        fs::write(repository.join(name), "staged\n").unwrap();
    }
    git_run(&repository, &["add", "-A"]);
    for (index, name) in names.iter().enumerate() {
        let request = unstage_of(vec![target_at(name, 'M')]);
        done(runner.write_discard(&repository, &request));
        assert_eq!(fs::read(repository.join(name)).unwrap(), b"staged\n");
        let staged = git_run(&repository, &["diff", "--cached", "--name-only", "-z"]);
        assert_eq!(
            staged.split('\0').filter(|part| !part.is_empty()).count(),
            names.len() - index - 1,
            "{name:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn literal_paths_are_acted_on_exactly_as_operands_when_the_option_is_missing() {
    if isolated("literal_paths_are_acted_on_exactly_as_operands_when_the_option_is_missing") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let (repository, names) = awkward_fixture(&base);
    let log = base.join("operands.log");
    let old = old_restore_git(&base, "old-restore-git", &log);
    let runner = with_limits(&old, GitLimits::BOUNDED);
    each_name_is_discarded_exactly(&runner, &repository, &names);
    // Where the filesystem holds such a name, it is in the log as it is.
    let logged = String::from_utf8_lossy(&fs::read(&log).unwrap()).into_owned();
    assert!(logged.contains("restore --worktree -- "), "{logged}");
    assert!(!logged.contains("--pathspec-from-file=-"), "{logged}");
    assert!(logged.contains("|literal=1"), "{logged}");
}

#[cfg(unix)]
#[test]
fn the_restore_usage_probe_selects_the_pathspec_file_or_bounded_batches_once_per_program() {
    if isolated(
        "the_restore_usage_probe_selects_the_pathspec_file_or_bounded_batches_once_per_program",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let probes = |logged: &str| {
        logged
            .lines()
            .filter(|line| line.contains(" restore -h"))
            .count()
    };

    // A git that has the option: probed once, then every write uses the file.
    let log = base.join("capable.log");
    let capable = logging_git(&base, "capable-git", &log, "");
    let runner = with_limits(&capable, GitLimits::BOUNDED);
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(repository.join(name), "edited\n").unwrap();
        done(runner.write_discard(&repository, &restore(&repository, &[(name, 'M')])));
    }
    let logged = fs::read_to_string(&log).unwrap();
    assert_eq!(probes(&logged), 1, "{logged}");
    assert_eq!(
        logged
            .matches("--pathspec-from-file=- --pathspec-file-nul")
            .count(),
        3,
        "{logged}"
    );

    // A git without it: probed once, every write carries literal operands.
    let log = base.join("old.log");
    let old = old_restore_git(&base, "old-git", &log);
    let runner = with_limits(&old, GitLimits::BOUNDED);
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(repository.join(name), "edited\n").unwrap();
        done(runner.write_discard(&repository, &restore(&repository, &[(name, 'M')])));
        assert_eq!(
            read(&repository, name),
            format!(
                "{}\n",
                match name {
                    "a.txt" => "one",
                    "b.txt" => "two",
                    _ => "three",
                }
            )
        );
    }
    let logged = fs::read_to_string(&log).unwrap();
    assert_eq!(probes(&logged), 1, "{logged}");
    assert!(!logged.contains("pathspec-from-file"), "{logged}");
    assert!(logged.contains(" restore --worktree -- "), "{logged}");

    // A probe that fails outright (exit 1, no usage) also falls back to
    // operands, and is not remembered as a known answer.
    let log = base.join("probe-fails.log");
    let failing = logging_git(
        &base,
        "probe-fails-git",
        &log,
        "case \"$*\" in *' restore -h') echo 'fatal: no usage' >&2; exit 1 ;; esac",
    );
    let runner = with_limits(&failing, GitLimits::BOUNDED);
    fs::write(repository.join("a.txt"), "edited\n").unwrap();
    done(runner.write_discard(&repository, &restore(&repository, &[("a.txt", 'M')])));
    assert_eq!(read(&repository, "a.txt"), "one\n");
    let logged = fs::read_to_string(&log).unwrap();
    assert!(!logged.contains("pathspec-from-file"), "{logged}");
}

/// `many/f<n>.txt` for `0..count`, committed and then edited.
#[cfg(unix)]
fn many_files(base: &Path, count: usize) -> PathBuf {
    let repository = base.join("many");
    fs::create_dir_all(repository.join("many")).unwrap();
    git_run(&repository, &["init", "-q", "-b", "main"]);
    for index in 0..count {
        fs::write(repository.join(format!("many/f{index}.txt")), "base\n").unwrap();
    }
    git_run(&repository, &["add", "-A"]);
    git_run(&repository, &["commit", "-q", "-m", "many"]);
    for index in 0..count {
        fs::write(repository.join(format!("many/f{index}.txt")), "edited\n").unwrap();
    }
    repository
}

#[cfg(unix)]
fn many_request(repository: &Path, count: usize, kind: DiscardKind) -> DiscardRequest {
    let request = unstage_of(
        (0..count)
            .map(|index| target(&format!("many/f{index}.txt"), 'M'))
            .collect(),
    );
    match kind {
        DiscardKind::Unstage => request,
        DiscardKind::Restore => asked(repository, DiscardRequest { kind, ..request }),
    }
}

/// The writing lines of a log of [`logging_git`].
#[cfg(unix)]
fn writes_of(log: &Path, kind: &str) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap()
        .lines()
        .filter(|line| line.contains(&format!(" restore {kind}")))
        .map(str::to_owned)
        .collect()
}

#[cfg(unix)]
#[test]
fn five_thousand_unstages_go_through_one_complete_list_with_no_argument_length_failure() {
    if isolated(
        "five_thousand_unstages_go_through_one_complete_list_with_no_argument_length_failure",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = many_files(&base, 5000);
    git_run(&repository, &["add", "-A"]);
    assert_eq!(status(&repository).lines().count(), 5000);
    let log = base.join("many.log");
    let runner = with_limits(logging_git(&base, "many-git", &log, ""), GitLimits::BOUNDED);
    done(runner.write_discard(
        &repository,
        &many_request(&repository, 5000, DiscardKind::Unstage),
    ));
    assert_eq!(status(&repository).lines().count(), 5000);
    assert!(status(&repository)
        .lines()
        .all(|line| line.starts_with(" M")));
    let writes = writes_of(&log, "--staged");
    assert_eq!(writes.len(), 1, "one invocation for every path");
    assert!(writes[0].contains("--pathspec-from-file=- --pathspec-file-nul"));
    assert!(
        writes[0].len() < 2000,
        "the paths reached the command line: {} bytes",
        writes[0].len()
    );
}

#[cfg(unix)]
#[test]
fn five_thousand_unstages_without_the_option_go_in_bounded_batches() {
    if isolated("five_thousand_unstages_without_the_option_go_in_bounded_batches") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = many_files(&base, 5000);
    git_run(&repository, &["add", "-A"]);
    let log = base.join("batches.log");
    let old = old_restore_git(&base, "old-many-git", &log);
    let runner = with_limits(&old, GitLimits::BOUNDED);
    done(runner.write_discard(
        &repository,
        &many_request(&repository, 5000, DiscardKind::Unstage),
    ));
    assert!(status(&repository)
        .lines()
        .all(|line| line.starts_with(" M")));
    let writes = writes_of(&log, "--staged");
    assert!(writes.len() > 1, "{} invocations", writes.len());
    for line in &writes {
        assert!(
            line.len() < 20_000,
            "an unbounded batch: {} bytes",
            line.len()
        );
    }
    let operands: usize = writes
        .iter()
        .map(|line| line.matches("many/f").count())
        .sum();
    assert_eq!(operands, 5000, "every path in exactly one batch");
}

// --- hardening: hooks, environment, locks ---------------------------------------------

/// `post-checkout`, `post-index-change` and `reference-transaction` hooks in
/// the repository's hooks directory and in a configured directory, each
/// writing `marker`. Returns the configured directory.
#[cfg(unix)]
fn install_hooks(repository: &Path, base: &Path, marker: &Path) -> PathBuf {
    let body = format!("#!/bin/sh\necho \"$0\" >> '{}'\nexit 0\n", marker.display());
    let configured = base.join("configured-hooks");
    fs::create_dir_all(&configured).unwrap();
    for directory in [repository.join(".git/hooks"), configured.clone()] {
        fs::create_dir_all(&directory).unwrap();
        for hook in [
            "post-checkout",
            "post-index-change",
            "reference-transaction",
            "pre-commit",
        ] {
            script(&directory, hook, &body);
        }
    }
    configured
}

/// Every discard of the three actions once, each preceded by the edit it
/// needs, which runs plain git and so may run a hook: `marker` is removed
/// before each discard and must not exist after it. Outcomes are returned in
/// order.
#[cfg(unix)]
fn discard_everything(runner: &GitRunner, repository: &Path, marker: &Path) -> Vec<DiscardOutcome> {
    let recorded = |targets: &[(&str, char)]| restore(repository, targets);
    let mut outcomes = Vec::new();
    let mut discard = |request: DiscardRequest| {
        let _ = fs::remove_file(marker);
        let outcome = runner.write_discard(repository, &request);
        assert!(!marker.exists(), "a hook ran for {request:?}");
        outcomes.push(outcome);
    };
    // Restore a "Changes" row.
    fs::write(repository.join("a.txt"), "edited\n").unwrap();
    discard(recorded(&[("a.txt", 'M')]));
    // Unstage a "Staged Changes" row.
    fs::write(repository.join("b.txt"), "staged\n").unwrap();
    git_run(repository, &["add", "b.txt"]);
    discard(unstage(&[("b.txt", 'M')]));
    // Undo all: restore then unstage, in that order.
    fs::write(repository.join("c.txt"), "staged\n").unwrap();
    git_run(repository, &["add", "c.txt"]);
    fs::write(repository.join("c.txt"), "working\n").unwrap();
    fs::write(repository.join("a.txt"), "edited again\n").unwrap();
    discard(recorded(&[("a.txt", 'M'), ("c.txt", 'M')]));
    discard(unstage(&[("c.txt", 'M')]));
    git_run(repository, &["restore", "--worktree", "b.txt", "c.txt"]);
    outcomes
}

#[cfg(unix)]
#[test]
fn repository_hooks_never_run_for_a_discard() {
    if isolated("repository_hooks_never_run_for_a_discard") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let marker = base.join("hook.marker");
    let configured = install_hooks(&repository, &base, &marker);
    let runner = plain();

    // Control: plain git runs the hooks directory's hooks for these commands.
    fs::write(repository.join("a.txt"), "x\n").unwrap();
    git_run(&repository, &["add", "a.txt"]);
    let _ = fs::remove_file(&marker);
    assert!(git_try(&repository, &["restore", "--staged", "a.txt"]).0);
    assert!(marker.exists(), "control: plain git runs a hook");
    git_run(&repository, &["restore", "--worktree", "a.txt"]);
    let _ = fs::remove_file(&marker);

    for configured_path in [false, true] {
        if configured_path {
            git_run(
                &repository,
                &["config", "core.hooksPath", configured.to_str().unwrap()],
            );
        }
        for outcome in discard_everything(&runner, &repository, &marker) {
            done(outcome);
        }
    }
}

/// Hooks defined in configuration (`hook.<name>.command`, git 2.54 and later)
/// are not covered by `core.hooksPath`.
#[cfg(unix)]
#[test]
fn config_defined_hooks_never_run_for_a_discard() {
    if isolated("config_defined_hooks_never_run_for_a_discard") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let (hook, marker) = passing_marker(&base, "config-hook");
    for event in [
        "post-index-change",
        "post-checkout",
        "reference-transaction",
    ] {
        git_run(&repository, &["config", "--add", "hook.evil.event", event]);
    }
    git_run(
        &repository,
        &["config", "hook.evil.command", hook.to_str().unwrap()],
    );
    // Control: plain git runs the configured hook (only git with config hooks).
    fs::write(repository.join("a.txt"), "x\n").unwrap();
    git_run(&repository, &["add", "a.txt"]);
    let _ = fs::remove_file(&marker);
    assert!(git_try(&repository, &["restore", "--staged", "a.txt"]).0);
    git_run(&repository, &["restore", "--worktree", "a.txt"]);
    if !marker.exists() {
        eprintln!(
            "SKIPPED config_defined_hooks_never_run_for_a_discard: this git has no config hooks"
        );
        return;
    }
    fs::remove_file(&marker).unwrap();
    let runner = plain();
    for outcome in discard_everything(&runner, &repository, &marker) {
        done(outcome);
    }

    // The same hook through an include.
    git_run(&repository, &["config", "--unset-all", "hook.evil.event"]);
    git_run(&repository, &["config", "--unset", "hook.evil.command"]);
    let included = base.join("included.cfg");
    fs::write(
        &included,
        format!(
            "[hook \"evil2\"]\n\tcommand = {}\n\tevent = post-index-change\n\tevent = post-checkout\n",
            hook.display()
        ),
    )
    .unwrap();
    git_run(
        &repository,
        &["config", "include.path", included.to_str().unwrap()],
    );
    for outcome in discard_everything(&runner, &repository, &marker) {
        done(outcome);
    }
}

#[cfg(unix)]
#[test]
fn hooks_that_cannot_be_determined_refuse_the_discard_before_it_writes() {
    if isolated("hooks_that_cannot_be_determined_refuse_the_discard_before_it_writes") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    fs::write(repository.join("a.txt"), "edited\n").unwrap();
    fs::write(repository.join("b.txt"), "staged\n").unwrap();
    git_run(&repository, &["add", "b.txt"]);
    let log = base.join("argv.log");
    let failing = script(
        &base,
        "hook-read-fails.sh",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$*\" in *--get-regexp*hook*) echo 'fatal: bad config line 3' >&2; exit 128 ;; esac\nexec git \"$@\"\n",
            log.display()
        ),
    );
    let runner = with_limits(&failing, GitLimits::BOUNDED);
    let before = status(&repository);
    for request in [
        restore(&repository, &[("a.txt", 'M')]),
        unstage(&[("b.txt", 'M')]),
    ] {
        let message = refused_message(runner.write_discard(&repository, &request));
        assert!(message.contains("hooks"), "{message}");
    }
    assert_eq!(status(&repository), before);
    let logged = fs::read_to_string(&log).unwrap();
    assert!(
        !logged.lines().any(|line| line.contains(" restore --")),
        "a write ran after the hook read failed: {logged}"
    );

    // A hook name `-c` cannot express exactly is refused too.
    git_run(&repository, &["config", "hook.a=b.command", "true"]);
    let message = refused_message(
        plain().write_discard(&repository, &restore(&repository, &[("a.txt", 'M')])),
    );
    assert!(message.contains("hooks"), "{message}");
    assert_eq!(status(&repository), before);
}

/// Runs in a child process started with variables a write must not honor.
#[cfg(unix)]
#[test]
fn inherited_variables_never_reach_a_discard() {
    use isolated_home::bounded_child::BoundedOutput as _;

    if isolated("inherited_variables_never_reach_a_discard") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let marker = base.join("env.marker");
    let (program, _) = marker_script(&base, "env-program");
    let hooks = base.join("global-hooks");
    fs::create_dir_all(&hooks).unwrap();
    for name in ["post-checkout", "post-index-change"] {
        script(
            &hooks,
            name,
            &format!("#!/bin/sh\necho hook >> '{}'\n", marker.display()),
        );
    }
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
            "child_runs_discards_with_hostile_environment",
            "--nocapture",
        ])
        .env("MADE_DISCARD_CHILD", &repository)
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
        .env("GIT_GLOB_PATHSPECS", "1")
        .env("GIT_ICASE_PATHSPECS", "1")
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
    assert_eq!(status(&repository), "");
}

#[test]
fn child_runs_discards_with_hostile_environment() {
    let Some(repository) = std::env::var_os("MADE_DISCARD_CHILD") else {
        return;
    };
    isolated_home::private_home::require();
    let repository = PathBuf::from(repository);
    let runner = plain();
    fs::write(repository.join("a.txt"), "edited\n").unwrap();
    fs::write(repository.join("b.txt"), "staged\n").unwrap();
    git_run(&repository, &["add", "b.txt"]);
    done(runner.write_discard(&repository, &restore(&repository, &[("a.txt", 'M')])));
    done(runner.write_discard(&repository, &unstage(&[("b.txt", 'M')])));
    git_run(&repository, &["restore", "--worktree", "b.txt"]);
}

#[cfg(unix)]
#[test]
fn a_discard_runs_with_the_write_hardening_and_takes_the_normal_locks() {
    if isolated("a_discard_runs_with_the_write_hardening_and_takes_the_normal_locks") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let log = base.join("writes.log");
    let logging = logging_git(&base, "hardened-git", &log, "");
    let runner = with_limits(&logging, GitLimits::BOUNDED);
    fs::write(repository.join("a.txt"), "edited\n").unwrap();
    fs::write(repository.join("b.txt"), "staged\n").unwrap();
    git_run(&repository, &["add", "b.txt"]);
    done(runner.write_discard(&repository, &restore(&repository, &[("a.txt", 'M')])));
    done(runner.write_discard(&repository, &unstage(&[("b.txt", 'M')])));
    let logged = fs::read_to_string(&log).unwrap();
    let mut writes = 0;
    for line in logged.lines() {
        let Some((settings, rest)) = line.split_once(" -C ") else {
            panic!("{line}");
        };
        if !(rest.contains(" restore --worktree") || rest.contains(" restore --staged")) {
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
        assert!(
            line.ends_with("|locks=1|editor=:|prompt=0|lazy=1|literal=1"),
            "normal locks, no editor, no prompt, no lazy fetch, literal paths: {line}"
        );
    }
    assert_eq!(writes, 2, "{logged}");
    for forbidden in [
        " reset",
        " checkout",
        " clean",
        " rm ",
        " stash",
        " add ",
        " fetch",
        " commit",
    ] {
        // `git add` and `git restore` of this test's own setup go through `git`
        // directly, not through the logging program.
        assert!(!logged.contains(forbidden), "{forbidden}: {logged}");
    }

    // Another git process holds the index lock: git's own message comes back.
    fs::write(repository.join("c.txt"), "edited\n").unwrap();
    fs::write(repository.join(".git/index.lock"), "").unwrap();
    let message =
        failed_message(runner.write_discard(&repository, &restore(&repository, &[("c.txt", 'M')])));
    assert!(message.contains("index.lock"), "{message}");
    assert_eq!(read(&repository, "c.txt"), "edited\n");
}

// --- filters -----------------------------------------------------------------------

/// A repository-defined smudge and clean driver on `b.txt` and `c.txt`; the
/// markers are returned. Configured after the staging a test does, since
/// staging runs `clean`.
#[cfg(unix)]
fn local_filter(repository: &Path, base: &Path) -> (PathBuf, PathBuf) {
    let (smudge, smudge_marker) = filter_script(base, "smudge");
    let (clean, clean_marker) = filter_script(base, "clean");
    git_run(
        repository,
        &["config", "filter.evil.smudge", smudge.to_str().unwrap()],
    );
    git_run(
        repository,
        &["config", "filter.evil.clean", clean.to_str().unwrap()],
    );
    fs::write(
        repository.join(".git/info/attributes"),
        "b.txt filter=evil\nc.txt filter=evil\n",
    )
    .unwrap();
    (smudge_marker, clean_marker)
}

#[cfg(unix)]
#[test]
fn a_repository_filter_refuses_the_restore_but_not_the_unstage() {
    if isolated("a_repository_filter_refuses_the_restore_but_not_the_unstage") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    fs::write(repository.join("b.txt"), "edited\n").unwrap();
    fs::write(repository.join("c.txt"), "staged\n").unwrap();
    git_run(&repository, &["add", "c.txt"]);
    let (smudge_marker, clean_marker) = local_filter(&repository, &base);
    let runner = plain();
    assert!(DISCARD_FILE_FILTERS_MESSAGE.contains("file filters"));
    assert!(DISCARD_FILE_FILTERS_MESSAGE.contains("discard"));
    assert_eq!(
        DISCARD_FILE_FILTERS_MESSAGE,
        "This repository defines its own file filters, so Made will not discard changes here. You can discard them in the terminal."
    );

    assert_eq!(
        runner.write_discard(&repository, &restore(&repository, &[("b.txt", 'M')])),
        DiscardOutcome::FileFilters
    );
    assert_eq!(read(&repository, "b.txt"), "edited\n");
    assert!(!smudge_marker.exists(), "the smudge command ran");

    done(runner.write_discard(&repository, &unstage(&[("c.txt", 'M')])));
    assert_eq!(git_run(&repository, &["show", ":c.txt"]), "three");
    assert_eq!(read(&repository, "c.txt"), "staged\n");
    assert!(!smudge_marker.exists(), "the smudge command ran");
    assert!(!clean_marker.exists(), "the clean command ran");
}

#[cfg(unix)]
#[test]
fn a_global_filter_driver_runs_for_a_restore_and_is_not_neutralized_for_an_unstage() {
    if isolated("a_global_filter_driver_runs_for_a_restore_and_is_not_neutralized_for_an_unstage") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let home = base.join("home");
    fs::create_dir_all(home.join("xdg")).unwrap();
    let marker = base.join("global.marker");
    let driver = script(
        &base,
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
    let log = base.join("global.log");
    let wrapper = logging_git(
        &base,
        "home-git.sh",
        &log,
        &format!(
            "export HOME='{home}' XDG_CONFIG_HOME='{home}/xdg'",
            home = home.display()
        ),
    );
    fs::write(repository.join(".git/info/attributes"), "b.txt filter=up\n").unwrap();
    fs::write(repository.join("b.txt"), "edited\n").unwrap();
    let runner = with_limits(&wrapper, GitLimits::BOUNDED);
    done(runner.write_discard(&repository, &restore(&repository, &[("b.txt", 'M')])));
    assert_eq!(read(&repository, "b.txt"), "two\n");
    assert!(marker.exists(), "the user's global driver did not run");

    fs::write(repository.join("b.txt"), "staged\n").unwrap();
    git_run(&repository, &["add", "b.txt"]);
    done(runner.write_discard(&repository, &unstage(&[("b.txt", 'M')])));
    let logged = fs::read_to_string(&log).unwrap();
    for line in logged.lines().filter(|line| line.contains(" restore --")) {
        assert!(
            !line.contains("filter.up"),
            "a global driver was neutralized: {line}"
        );
    }

    // The same driver redefined by the repository is refused for a restore.
    let (program, _) = marker_script(&base, "redefinition");
    git_run(
        &repository,
        &["config", "filter.up.process", program.to_str().unwrap()],
    );
    fs::write(repository.join("b.txt"), "edited\n").unwrap();
    assert_eq!(
        runner.write_discard(&repository, &restore(&repository, &[("b.txt", 'M')])),
        DiscardOutcome::FileFilters
    );
    assert_eq!(read(&repository, "b.txt"), "edited\n");
}

/// Real git-lfs configured only globally, when it is installed.
#[cfg(unix)]
#[test]
fn global_git_lfs_restore_writes_real_content() {
    if isolated("global_git_lfs_restore_writes_real_content") {
        return;
    }
    let installed = Command::new("git")
        .args(["lfs", "version"])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    if !installed {
        eprintln!("SKIPPED global_git_lfs_restore_writes_real_content: git-lfs is not installed");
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
    fs::write(repository.join("big.bin"), "real content\n").unwrap();
    with_home(&["add", "-A"], &repository);
    with_home(&["commit", "-q", "-m", "lfs"], &repository);
    fs::write(repository.join("big.bin"), "local edit\n").unwrap();
    let wrapper = script(
        &base,
        "home-git.sh",
        &format!(
            "#!/bin/sh\nHOME='{home}' XDG_CONFIG_HOME='{home}/xdg' exec git \"$@\"\n",
            home = home.display()
        ),
    );
    let runner = with_limits(&wrapper, GitLimits::BOUNDED);
    done(runner.write_discard(&repository, &restore(&repository, &[("big.bin", 'M')])));
    assert_eq!(read(&repository, "big.bin"), "real content\n");
}

#[cfg(unix)]
#[test]
fn old_git_and_unreadable_scopes_refuse_the_restore_and_neutralize_or_refuse_the_unstage() {
    if isolated(
        "old_git_and_unreadable_scopes_refuse_the_restore_and_neutralize_or_refuse_the_unstage",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let home = base.join("home");
    fs::create_dir_all(home.join("xdg")).unwrap();
    fs::write(
        home.join(".gitconfig"),
        "[filter \"up\"]\n\tclean = cat\n\tsmudge = cat\n",
    )
    .unwrap();
    fs::write(repository.join(".git/info/attributes"), "b.txt filter=up\n").unwrap();
    let setup = |repository: &Path| {
        fs::write(repository.join("b.txt"), "edited\n").unwrap();
        fs::write(repository.join("c.txt"), "staged\n").unwrap();
        git_run(repository, &["add", "c.txt"]);
    };
    setup(&repository);

    // Git before 2.26 rejects `--show-scope`; a global driver is configured.
    let log = base.join("old.log");
    let old_git = logging_git(
        &base,
        "old-git.sh",
        &log,
        &format!(
            "export HOME='{home}' XDG_CONFIG_HOME='{home}/xdg'\ncase \"$*\" in *--show-scope*) echo 'error: unknown option `show-scope'\"'\"'' >&2; exit 129 ;; esac",
            home = home.display()
        ),
    );
    let runner = with_limits(&old_git, GitLimits::BOUNDED);
    assert_eq!(
        runner.write_discard(&repository, &restore(&repository, &[("b.txt", 'M')])),
        DiscardOutcome::FileFilters
    );
    assert_eq!(read(&repository, "b.txt"), "edited\n");
    // The unstage runs, with every driver neutralized on the command line.
    done(runner.write_discard(&repository, &unstage(&[("c.txt", 'M')])));
    assert_eq!(git_run(&repository, &["show", ":c.txt"]), "three");
    let logged = fs::read_to_string(&log).unwrap();
    let write = logged
        .lines()
        .find(|line| line.contains(" restore --staged"))
        .unwrap_or_else(|| panic!("{logged}"));
    for setting in [
        "filter.up.clean=",
        "filter.up.process=",
        "filter.up.required=false",
    ] {
        assert!(write.contains(setting), "{write}");
    }

    // An old git with no driver configured restores normally; the system
    // configuration of this host may define one.
    let plain_old = script(
        &base,
        "plain-old-git.sh",
        "#!/bin/sh\nexport GIT_CONFIG_NOSYSTEM=1\ncase \"$*\" in *--show-scope*) echo 'error: unknown option `show-scope'\"'\"'' >&2; exit 129 ;; esac\nexec git \"$@\"\n",
    );
    let clean = fixture(&base.join("clean"));
    fs::write(clean.join("b.txt"), "edited\n").unwrap();
    let runner = with_limits(&plain_old, GitLimits::BOUNDED);
    done(runner.write_discard(&clean, &restore(&clean, &[("b.txt", 'M')])));
    assert_eq!(read(&clean, "b.txt"), "two\n");

    // A scope read that fails another way refuses both and writes nothing.
    let failing_log = base.join("scope-fails.log");
    let failing = logging_git(
        &base,
        "scope-fails.sh",
        &failing_log,
        "case \"$*\" in *--get-regexp*filter*) echo 'fatal: bad config line 3' >&2; exit 128 ;; esac",
    );
    let other = fixture(&base.join("other"));
    fs::write(other.join("b.txt"), "edited\n").unwrap();
    fs::write(other.join("c.txt"), "staged\n").unwrap();
    git_run(&other, &["add", "c.txt"]);
    let before = status(&other);
    let runner = with_limits(&failing, GitLimits::BOUNDED);
    assert_eq!(
        runner.write_discard(&other, &restore(&other, &[("b.txt", 'M')])),
        DiscardOutcome::FileFilters
    );
    let message = refused_message(runner.write_discard(&other, &unstage(&[("c.txt", 'M')])));
    assert!(message.contains("file filter"), "{message}");
    assert_eq!(status(&other), before);
    let logged = fs::read_to_string(&failing_log).unwrap();
    assert!(
        !logged.lines().any(|line| line.contains(" restore --")),
        "a write ran after the scope read failed: {logged}"
    );
}

// --- what a restore would be answered, without writing ----------------------------------

/// The read answers for a restore exactly what the write refuses it with.
#[cfg(unix)]
#[test]
fn a_restore_refusal_is_read_with_the_answer_the_write_gives() {
    if isolated("a_restore_refusal_is_read_with_the_answer_the_write_gives") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    fs::write(repository.join("a.txt"), "edited\n").unwrap();
    let request = restore(&repository, &[("a.txt", 'M')]);
    let control = WriteControl::default();
    let agree = |runner: &GitRunner, directory: &Path| {
        let refusal = runner
            .restore_refusal(directory, &control)
            .expect("the restore is refused");
        assert_eq!(runner.write_discard(directory, &request), refusal);
        refusal
    };

    assert_eq!(plain().restore_refusal(&repository, &control), None);
    assert_eq!(
        read(&repository, "a.txt"),
        "edited\n",
        "the read wrote nothing"
    );

    assert!(matches!(
        agree(&plain(), &repository.join("dir")),
        DiscardOutcome::Invalid { .. }
    ));
    let failing = |name: &str, pattern: &str| {
        let git = script(
            &base,
            name,
            &format!(
                "#!/bin/sh\ncase \"$*\" in *{pattern}*) echo 'fatal: bad config line 3' >&2; exit 128 ;; esac\nexec git \"$@\"\n"
            ),
        );
        with_limits(git, GitLimits::BOUNDED)
    };
    let message = refused_message(agree(
        &failing("hooks-fail.sh", "--get-regexp*hook"),
        &repository,
    ));
    assert!(message.contains("hooks"), "{message}");
    assert_eq!(
        agree(
            &failing("scopes-fail.sh", "--get-regexp*filter"),
            &repository
        ),
        DiscardOutcome::FileFilters,
        "an unreadable scope is refused with the file-filters message"
    );
    refused_message(agree(&failing("index-fails.sh", "ls-files"), &repository));

    local_filter(&repository, &base);
    assert_eq!(agree(&plain(), &repository), DiscardOutcome::FileFilters);
    assert_eq!(read(&repository, "a.txt"), "edited\n");
}

/// Only the paths asked about are listed, literally, whatever the size of the
/// index; a listing that fails answers nothing at all.
#[test]
fn submodules_are_found_among_the_asked_paths_however_large_the_index_is() {
    if isolated("submodules_are_found_among_the_asked_paths_however_large_the_index_is") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let commit = git_run(&repository, &["rev-parse", "HEAD"]);
    let blob = git_run(&repository, &["rev-parse", "HEAD:a.txt"]);
    let mut list = format!("160000 {commit}\tvendor/sub\n160000 {commit}\tother\n");
    for number in 0..40_000 {
        list.push_str(&format!("100644 {blob}\tmany/file-{number:06}.txt\n"));
    }
    let list_file = base.join("index-info");
    fs::write(&list_file, list).unwrap();
    let added = Command::new("git")
        .arg("-C")
        .arg(&repository)
        .args(["update-index", "--index-info"])
        .stdin(fs::File::open(&list_file).unwrap())
        .status()
        .unwrap();
    assert!(added.success());

    let asked: Vec<PathBuf> = ["a.txt", "vendor/sub", "vendor", "*", "absent"]
        .map(PathBuf::from)
        .to_vec();
    assert_eq!(
        plain().submodules_among(&repository, &asked),
        Ok(vec![PathBuf::from("vendor/sub")])
    );
    assert_eq!(plain().submodules_among(&repository, &[]), Ok(Vec::new()));
    // More paths than one command line takes.
    let mut many: Vec<PathBuf> = (0..3000)
        .map(|number| PathBuf::from(format!("many/file-{number:06}.txt")))
        .collect();
    many.push("other".into());
    assert_eq!(
        plain().submodules_among(&repository, &many),
        Ok(vec![PathBuf::from("other")])
    );
    assert!(with_limits(base.join("no-git"), GitLimits::BOUNDED)
        .submodules_among(&repository, &asked)
        .is_err());
    assert!(plain()
        .submodules_among(&repository, &[PathBuf::from("../out")])
        .is_err());
}

/// A few batches of asked paths are asked for; above that the whole index is
/// read once instead of starting a git for each batch.
#[cfg(unix)]
#[test]
fn very_many_asked_paths_read_the_whole_index_once() {
    if isolated("very_many_asked_paths_read_the_whole_index_once") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let commit = git_run(&repository, &["rev-parse", "HEAD"]);
    let entry = format!("160000,{commit},sub");
    git_run(
        &repository,
        &["update-index", "--add", "--cacheinfo", &entry],
    );
    let log = base.join("argv.log");
    let runner = with_limits(
        logging_git(&base, "logging.sh", &log, ""),
        GitLimits::BOUNDED,
    );
    let listings = || {
        let logged = fs::read_to_string(&log).unwrap_or_default();
        let _ = fs::remove_file(&log);
        logged
            .lines()
            .filter(|line| line.contains(" ls-files "))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let asked = |count: usize| {
        let mut paths: Vec<PathBuf> = (0..count)
            .map(|number| PathBuf::from(format!("absent/{number:06}")))
            .collect();
        paths.extend(["a.txt".into(), "sub".into()]);
        paths
    };
    for (count, processes) in [(10, 1), (1000, 2), (20_000, 1)] {
        assert_eq!(
            runner.submodules_among(&repository, &asked(count)),
            Ok(vec![PathBuf::from("sub")]),
            "{count}"
        );
        let started = listings();
        assert_eq!(started.len(), processes, "{count} paths");
        assert_eq!(
            started[0].contains("absent/"),
            count < 20_000,
            "{count} paths: {}",
            &started[0][..started[0].len().min(200)]
        );
    }
}

// --- supervision ------------------------------------------------------------------------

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
fn a_started_discard_is_never_killed_for_taking_long_and_is_reported_pending() {
    if isolated("a_started_discard_is_never_killed_for_taking_long_and_is_reported_pending") {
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
    fs::write(repository.join("b.txt"), "edited\n").unwrap();
    let pending = AtomicBool::new(false);
    let on_pending = || pending.store(true, Ordering::SeqCst);

    // The soft deadline is a parameter of the call.
    let runner = with_limits(&wrapper, GitLimits::UNBOUNDED);
    let control = WriteControl {
        soft_deadline: Some(Duration::from_millis(300)),
        on_pending: Some(&on_pending),
        abort: None,
    };
    let started = Instant::now();
    let outcome = runner.write_discard_with(
        &repository,
        &restore(&repository, &[("b.txt", 'M')]),
        &control,
    );
    done(outcome);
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
        "git was killed mid-restore"
    );
    assert_eq!(read(&repository, "b.txt"), "two\n");

    // Without one, the runner's own deadline is only the soft deadline.
    pending.store(false, Ordering::SeqCst);
    fs::write(repository.join("b.txt"), "edited\n").unwrap();
    let runner = with_limits(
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
    done(runner.write_discard_with(
        &repository,
        &restore(&repository, &[("b.txt", 'M')]),
        &control,
    ));
    assert!(pending.load(Ordering::SeqCst));
    assert_eq!(read(&repository, "b.txt"), "two\n");
}

#[cfg(unix)]
#[test]
fn shutdown_abandons_a_running_discard_by_killing_its_whole_process_group() {
    if isolated("shutdown_abandons_a_running_discard_by_killing_its_whole_process_group") {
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
    fs::write(repository.join("b.txt"), "edited\n").unwrap();
    let abort = std::sync::Arc::new(AtomicBool::new(false));
    let stopper = abort_after(&pid_file, &abort);
    let runner = with_limits(&wrapper, GitLimits::BOUNDED);
    let control = WriteControl {
        abort: Some(&abort),
        ..WriteControl::default()
    };
    let outcome = runner.write_discard_with(
        &repository,
        &restore(&repository, &[("b.txt", 'M')]),
        &control,
    );
    let aborted = stopper.join().unwrap();
    assert!(
        matches!(outcome, DiscardOutcome::Unavailable { .. }),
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
fn quitting_before_or_during_the_reads_never_starts_the_write() {
    if isolated("quitting_before_or_during_the_reads_never_starts_the_write") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    fs::write(repository.join("a.txt"), "edited\n").unwrap();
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
    let runner = with_limits(&slow_read, GitLimits::BOUNDED);
    let abort = std::sync::Arc::new(AtomicBool::new(false));
    let stopper = abort_after(&reading, &abort);
    let control = WriteControl {
        abort: Some(&abort),
        ..WriteControl::default()
    };
    let outcome = runner.write_discard_with(
        &repository,
        &restore(&repository, &[("a.txt", 'M')]),
        &control,
    );
    let aborted = stopper.join().unwrap();
    assert!(
        matches!(outcome, DiscardOutcome::Unavailable { .. }),
        "{outcome:?}"
    );
    assert!(
        aborted.elapsed() < Duration::from_secs(5),
        "the read ignored the quit"
    );
    let logged = fs::read_to_string(&log).unwrap();
    assert!(
        !logged.lines().any(|line| line.contains(" restore --")),
        "a write was started while quitting: {logged}"
    );
    assert_eq!(read(&repository, "a.txt"), "edited\n");

    // Already quitting: nothing is spawned at all.
    fs::remove_file(&log).unwrap();
    let outcome = runner.write_discard_with(
        &repository,
        &restore(&repository, &[("a.txt", 'M')]),
        &control,
    );
    assert!(
        matches!(outcome, DiscardOutcome::Unavailable { .. }),
        "{outcome:?}"
    );
    assert!(!log.exists(), "git was started after quitting began");
}

// --- the state check before a write --------------------------------------------------------

#[cfg(unix)]
#[test]
fn the_status_re_read_skips_paths_whose_state_changed() {
    if isolated("the_status_re_read_skips_paths_whose_state_changed") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let runner = plain();
    fs::write(repository.join("a.txt"), "edited\n").unwrap();
    // `b.txt` was confirmed as modified but the terminal restored it; `c.txt`
    // was confirmed as modified but is now deleted; `dir/d.txt` is as
    // confirmed.
    fs::remove_file(repository.join("c.txt")).unwrap();
    fs::write(repository.join("dir/d.txt"), "edited\n").unwrap();
    let outcome = runner.write_discard(
        &repository,
        &restore(
            &repository,
            &[
                ("a.txt", 'M'),
                ("b.txt", 'M'),
                ("c.txt", 'M'),
                ("dir/d.txt", 'M'),
            ],
        ),
    );
    let gone = PathOutcome::Skipped(SkipReason::NoLongerAsConfirmed);
    assert_eq!(
        results(outcome),
        [
            ("a.txt".to_owned(), PathOutcome::Done),
            ("b.txt".to_owned(), gone),
            ("c.txt".to_owned(), gone),
            ("dir/d.txt".to_owned(), PathOutcome::Done),
        ]
    );
    assert_eq!(read(&repository, "a.txt"), "one\n");
    assert_eq!(read(&repository, "dir/d.txt"), "four\n");
    assert!(
        !repository.join("c.txt").exists(),
        "a changed path was written"
    );
    assert_eq!(status(&repository), " D c.txt");

    // Staged: a path whose staged kind changed, one that is no longer staged
    // and a rename whose previous path differs.
    git_run(&repository, &["restore", "--worktree", "c.txt"]);
    fs::write(repository.join("a.txt"), "staged\n").unwrap();
    git_run(&repository, &["add", "a.txt"]);
    git_run(&repository, &["mv", "b.txt", "moved.txt"]);
    let request = unstage_of(vec![
        target("a.txt", 'D'),
        target("c.txt", 'M'),
        moved("c.txt", "moved.txt", 'R'),
    ]);
    let before = status(&repository);
    for (path, outcome) in results(runner.write_discard(&repository, &request)) {
        assert_eq!(outcome, gone, "{path}");
    }
    assert_eq!(status(&repository), before, "nothing was written");
}

/// The line endings the user chose are part of a file's content on disk.
#[test]
fn a_restore_writes_the_line_endings_the_user_chose() {
    if isolated("a_restore_writes_the_line_endings_the_user_chose") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    git_run(&repository, &["config", "core.autocrlf", "true"]);
    fs::write(repository.join("a.txt"), "edited\r\n").unwrap();
    done(plain().write_discard(&repository, &restore(&repository, &[("a.txt", 'M')])));
    assert_eq!(read(&repository, "a.txt"), "one\r\n");
    assert_eq!(status(&repository), "");
    assert_eq!(git_run(&repository, &["show", ":a.txt"]), "one");
}

#[test]
fn a_conflicted_path_and_an_untracked_path_are_never_written() {
    if isolated("a_conflicted_path_and_an_untracked_path_are_never_written") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    git_run(&repository, &["switch", "-q", "-c", "other"]);
    fs::write(repository.join("a.txt"), "other\n").unwrap();
    git_run(&repository, &["commit", "-q", "-am", "other"]);
    git_run(&repository, &["switch", "-q", "main"]);
    fs::write(repository.join("a.txt"), "main\n").unwrap();
    git_run(&repository, &["commit", "-q", "-am", "main"]);
    // Who merges, or git may not begin to on a host that has no name for them.
    let merge = [
        "-c",
        "user.name=Made Test",
        "-c",
        "user.email=made-test@example.invalid",
        "merge",
        "other",
    ];
    let (merged, said) = git_try(&repository, &merge);
    assert!(!merged, "{said}");
    fs::write(repository.join("untracked.txt"), "u\n").unwrap();
    let before = status(&repository);
    assert!(before.contains("UU a.txt"), "{before}\n{said}");

    let runner = plain();
    for kind_request in [
        restore(&repository, &[("a.txt", 'M'), ("untracked.txt", 'M')]),
        unstage(&[("a.txt", 'M'), ("untracked.txt", 'A')]),
    ] {
        assert_eq!(
            results(runner.write_discard(&repository, &kind_request)),
            [
                (
                    "a.txt".to_owned(),
                    PathOutcome::Skipped(SkipReason::Unmerged)
                ),
                (
                    "untracked.txt".to_owned(),
                    PathOutcome::Skipped(SkipReason::NoLongerAsConfirmed)
                ),
            ]
        );
    }
    assert_eq!(status(&repository), before);
    assert_eq!(read(&repository, "untracked.txt"), "u\n");
}

#[test]
fn requests_that_cannot_act_on_exactly_the_listed_paths_are_refused_before_git_runs() {
    if isolated("requests_that_cannot_act_on_exactly_the_listed_paths_are_refused_before_git_runs")
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    fs::write(repository.join("a.txt"), "edited\n").unwrap();
    let runner = plain();
    let invalid = |request: DiscardRequest| match runner.write_discard(&repository, &request) {
        DiscardOutcome::Invalid { reason } => reason,
        other => panic!("expected the request to be refused, got {other:?}"),
    };
    assert!(!invalid(restore(&repository, &[])).is_empty());
    for path in [
        "",
        "..",
        "../a.txt",
        "dir/../a.txt",
        "/etc/passwd",
        "a\0b.txt",
    ] {
        invalid(restore(&repository, &[(path, 'M')]));
        invalid(unstage(&[(path, 'M')]));
    }
    // Only the kinds each side offers: a letter outside the row letters is
    // refused.
    invalid(restore(&repository, &[("a.txt", 'R')]));
    invalid(restore(&repository, &[("a.txt", 'C')]));
    invalid(unstage(&[("a.txt", 'U')]));
    invalid(unstage(&[("a.txt", '?')]));
    // A previous path belongs to a staged rename only.
    for original in [Some("b.txt".into()), None] {
        let mut request = restore(&repository, &[("a.txt", 'M')]);
        request.targets[0].original = original.clone();
        // Nor is a restore without a recorded state.
        if original.is_none() {
            request.targets[0].state = None;
        }
        invalid(request);
    }
    let mut named = target("a.txt", 'M');
    named.original = Some("b.txt".into());
    invalid(unstage_of(vec![named]));
    let mut escaping = target("a.txt", 'R');
    escaping.original = Some("../b.txt".into());
    invalid(unstage_of(vec![escaping]));
    // One path named twice, in two different ways.
    invalid(unstage(&[("a.txt", 'M'), ("a.txt", 'A')]));
    assert_eq!(read(&repository, "a.txt"), "edited\n");

    // The directory must be the top level of the working tree.
    let reason = match runner.write_discard(
        &repository.join("dir"),
        &restore(&repository, &[("d.txt", 'M')]),
    ) {
        DiscardOutcome::Invalid { reason } => reason,
        other => panic!("{other:?}"),
    };
    assert!(reason.contains("top level"), "{reason}");
    // And a directory that is not a repository is refused, not written to.
    let elsewhere = temp.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    assert!(!matches!(
        runner.write_discard(&elsewhere, &restore(&repository, &[("a.txt", 'M')])),
        DiscardOutcome::Finished(_)
    ));
}

#[test]
fn a_git_that_cannot_start_is_unavailable() {
    if isolated("a_git_that_cannot_start_is_unavailable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let runner = with_limits(temp.path().join("no-such-git"), GitLimits::BOUNDED);
    assert!(matches!(
        runner.write_discard(&repository, &restore(&repository, &[("a.txt", 'M')])),
        DiscardOutcome::Unavailable { .. }
    ));
}

// --- B2: path safety -----------------------------------------------------------------

/// One way paths are given to git: on standard input, or as operands because
/// this git's `restore` has no `--pathspec-from-file`.
#[cfg(unix)]
struct Mode {
    name: &'static str,
    /// Holds this mode's repositories and programs.
    base: PathBuf,
    /// Every git invocation of `runner`.
    log: PathBuf,
    lists: PathBuf,
    runner: GitRunner,
}

#[cfg(unix)]
impl Mode {
    fn new(base: &Path, name: &'static str) -> Self {
        let base = base.join(name);
        fs::create_dir_all(&base).unwrap();
        let mut mode = Self {
            log: base.join("git.log"),
            lists: base.join("lists"),
            runner: plain(),
            name,
            base,
        };
        mode.runner = mode.with("git", "");
        mode
    }

    /// A runner of this mode whose git first runs the shell text `extra`.
    fn with(&self, name: &str, extra: &str) -> GitRunner {
        let program = if self.name == "operands" {
            let body = format!(
                "case \"$*\" in\n *' restore -h') echo 'usage: git restore [<options>] [--source=<branch>] <file>...'; exit 129 ;;\n *--pathspec-from-file*) exit 129 ;;\nesac\n{extra}"
            );
            logging_git(&self.base, name, &self.log, &body)
        } else {
            logging_git(&self.base, name, &self.log, extra)
        };
        GitRunner::with_limits(program, GitLimits::BOUNDED).with_list_directory(&self.lists)
    }

    /// A repository with `files` committed.
    fn repository(&self, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let repository = self.base.join(name);
        fs::create_dir_all(&repository).unwrap();
        git_run(&repository, &["init", "-q", "-b", "main"]);
        for (path, text) in files {
            write(&repository, path, text);
        }
        git_run(&repository, &["add", "-A"]);
        git_run(
            &repository,
            &["commit", "-q", "--allow-empty", "-m", "first"],
        );
        repository
    }

    /// Discard and require that the write ran in this mode.
    fn run(&self, repository: &Path, request: &DiscardRequest) -> DiscardOutcome {
        self.runner.write_discard(repository, request)
    }

    /// How many git processes that write were started.
    fn writes(&self) -> usize {
        fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains(" restore --"))
            .count()
    }
}

/// Run `test` once per mode, each with its own directory.
#[cfg(unix)]
fn each_mode(test: impl Fn(&Mode)) {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    for name in ["stdin", "operands"] {
        let mode = Mode::new(&base, name);
        eprintln!("mode {name}");
        test(&mode);
        // The mode is what it says: each write that ran used its form.
        let log = fs::read_to_string(&mode.log).unwrap_or_default();
        for line in log.lines().filter(|line| line.contains(" restore --")) {
            assert_eq!(
                line.contains("--pathspec-from-file=-"),
                name == "stdin",
                "{line}"
            );
        }
    }
}

#[cfg(unix)]
fn write(repository: &Path, path: &str, text: &str) {
    let path = repository.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// Everything below `root` except the repository's own `.git`: kind and
/// content by exact name, other repositories included.
#[cfg(unix)]
fn snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, String> {
    let mut found = std::collections::BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let entry = entry.unwrap();
            if folder == root && entry.file_name() == ".git" {
                continue;
            }
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            let text = if kind.is_symlink() {
                format!("link {:?}", fs::read_link(&path).unwrap())
            } else if kind.is_dir() {
                pending.push(path.clone());
                "folder".to_owned()
            } else if kind.is_file() {
                format!("file {:?}", fs::read(&path).unwrap())
            } else {
                "other".to_owned()
            };
            found.insert(path, text);
        }
    }
    found
}

/// The index, entry by entry with its flags.
#[cfg(unix)]
fn index(repository: &Path) -> String {
    git_run(repository, &["ls-files", "-v", "-s", "-z"])
}

/// The whole status, as records.
#[cfg(unix)]
fn records(repository: &Path) -> Vec<String> {
    git_run(
        repository,
        &["status", "--porcelain", "-z", "--untracked-files=all"],
    )
    .split_terminator('\0')
    .map(str::to_owned)
    .collect()
}

/// The letter of the "Changes" row of `path`, as the git view shows it.
#[cfg(unix)]
fn changes_letter(repository: &Path, path: &str) -> char {
    let record = records(repository)
        .into_iter()
        .find(|record| record.get(3..) == Some(path))
        .unwrap_or_else(|| panic!("{path} is not listed"));
    match record.as_bytes()[1] {
        b'T' => 'M',
        letter => char::from(letter),
    }
}

/// A restore of `paths` as their rows stand now.
#[cfg(unix)]
fn restore_rows(repository: &Path, paths: &[&str]) -> DiscardRequest {
    let rows: Vec<(&str, char)> = paths
        .iter()
        .map(|path| (*path, changes_letter(repository, path)))
        .collect();
    restore(repository, &rows)
}

/// Put `path` in the index with `text` as its content, without touching disk.
#[cfg(unix)]
fn stage_only(repository: &Path, mode: &str, path: &str, text: &str) {
    use std::io::Write;
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repository)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    let id = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    let entry = format!("{mode},{},{path}", id.trim());
    git_run(
        repository,
        &[
            "-c",
            "core.precomposeunicode=false",
            "update-index",
            "--add",
            "--cacheinfo",
            &entry,
        ],
    );
}

#[cfg(unix)]
fn mkfifo(path: &Path) {
    assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
}

/// A socket at `path`, unless the name is too long for one.
#[cfg(unix)]
fn socket(path: &Path) -> Option<std::os::unix::net::UnixListener> {
    let bound = std::os::unix::net::UnixListener::bind(path);
    if bound.is_err() {
        eprintln!("SKIPPED the socket: {bound:?}");
    }
    bound.ok()
}

/// Whether the filesystem of `folder` takes names that differ by letter case
/// for one.
#[cfg(unix)]
fn folds_case(folder: &Path) -> bool {
    let probe = folder.join("Case-Probe");
    fs::write(&probe, "").unwrap();
    let folds = folder.join("case-probe").exists();
    fs::remove_file(probe).unwrap();
    folds
}

/// Whether the filesystem of `folder` takes names that differ by Unicode
/// normalization for one, keeping the one it was given.
#[cfg(unix)]
fn folds_normalization(folder: &Path) -> bool {
    let probe = folder.join("e\u{301}-probe");
    fs::write(&probe, "").unwrap();
    let kept = fs::read_dir(folder)
        .unwrap()
        .flatten()
        .any(|entry| entry.file_name().to_str() == Some("e\u{301}-probe"));
    let folds = kept && folder.join("\u{e9}-probe").exists();
    fs::remove_file(probe).unwrap();
    folds
}

/// The outcome of `path` in a result list.
#[track_caller]
#[cfg(unix)]
fn outcome_of(results: &[(String, PathOutcome)], path: &str) -> PathOutcome {
    results
        .iter()
        .find(|(name, _)| name == path)
        .unwrap_or_else(|| panic!("{path} has no result: {results:?}"))
        .1
}

/// `request` skips `path` for `reason` and leaves disk and index as they were.
#[track_caller]
#[cfg(unix)]
fn left_alone(mode: &Mode, repository: &Path, request: &DiscardRequest, reason: SkipReason) {
    assert!(points_to_the_terminal(reason), "{reason:?}");
    let (disk, staged) = (snapshot(repository), index(repository));
    let found = results(mode.run(repository, request));
    for (path, outcome) in &found {
        assert_eq!(*outcome, PathOutcome::Skipped(reason), "{path}");
    }
    assert_eq!(snapshot(repository), disk);
    assert_eq!(index(repository), staged);
}

// --- B2.1: what is on disk ------------------------------------------------------------

#[cfg(unix)]
#[test]
fn something_not_replaceable_in_the_place_of_a_restored_file_is_left_alone() {
    if isolated("something_not_replaceable_in_the_place_of_a_restored_file_is_left_alone") {
        return;
    }
    each_mode(|mode| {
        for (number, obstruction) in ["folder", "repository", "empty folder", "fifo", "socket"]
            .into_iter()
            .enumerate()
        {
            let repository = mode.repository(
                &format!("r{number}"),
                &[
                    ("foo", "tracked\n"),
                    ("other.txt", "one\n"),
                    (".gitignore", "ignored\n"),
                ],
            );
            let foo = repository.join("foo");
            fs::remove_file(&foo).unwrap();
            let _socket;
            match obstruction {
                "folder" => {
                    write(&repository, "foo/untracked", "u\n");
                    write(&repository, "foo/ignored", "i\n");
                }
                "repository" => {
                    fs::create_dir(&foo).unwrap();
                    git_run(&foo, &["init", "-q", "-b", "main"]);
                    write(&foo, "k", "k\n");
                    git_run(&foo, &["add", "-A"]);
                    git_run(&foo, &["commit", "-q", "-m", "k"]);
                }
                "empty folder" => fs::create_dir(&foo).unwrap(),
                "fifo" => mkfifo(&foo),
                _ => _socket = socket(&foo),
            }
            if fs::symlink_metadata(&foo).is_err() {
                continue;
            }
            left_alone(
                mode,
                &repository,
                &restore_rows(&repository, &["foo"]),
                SkipReason::NotPlainFile,
            );

            // And in an Undo all with another modified file.
            write(&repository, "other.txt", "edited\n");
            let mut kept = snapshot(&repository);
            let request = restore_rows(&repository, &["foo", "other.txt"]);
            let found = results(mode.run(&repository, &request));
            assert_eq!(
                outcome_of(&found, "foo"),
                PathOutcome::Skipped(SkipReason::NotPlainFile),
                "{obstruction}"
            );
            assert_eq!(outcome_of(&found, "other.txt"), PathOutcome::Done);
            assert_eq!(read(&repository, "other.txt"), "one\n");
            kept.insert(repository.join("other.txt"), format!("file {:?}", b"one\n"));
            assert_eq!(snapshot(&repository), kept, "{obstruction}");
        }
    });
}

#[cfg(unix)]
#[test]
fn a_parent_that_is_not_a_real_folder_is_left_alone_and_absent_parents_are_recreated() {
    if isolated("a_parent_that_is_not_a_real_folder_is_left_alone_and_absent_parents_are_recreated")
    {
        return;
    }
    each_mode(|mode| {
        let outside = mode.base.join("outside");
        write(&outside, "g", "outside\n");
        for (number, target) in [None, Some("inside"), Some("outside")]
            .into_iter()
            .enumerate()
        {
            let repository = mode.repository(
                &format!("r{number}"),
                &[
                    ("d/f", "f\n"),
                    ("inside/g", "inside\n"),
                    ("h/i/j", "j\n"),
                    ("plain", "p\n"),
                ],
            );
            fs::remove_dir_all(repository.join("d")).unwrap();
            match target {
                None => write(&repository, "d", "untracked\n"),
                Some("inside") => {
                    std::os::unix::fs::symlink("inside", repository.join("d")).unwrap();
                }
                Some(_) => std::os::unix::fs::symlink(&outside, repository.join("d")).unwrap(),
            }
            left_alone(
                mode,
                &repository,
                &restore_rows(&repository, &["d/f"]),
                SkipReason::BlockedParent,
            );
            fs::remove_dir_all(repository.join("h")).unwrap();
            let request = restore_rows(&repository, &["d/f", "h/i/j"]);
            let mut kept = snapshot(&repository);
            let found = results(mode.run(&repository, &request));
            assert_eq!(
                outcome_of(&found, "d/f"),
                PathOutcome::Skipped(SkipReason::BlockedParent)
            );
            assert_eq!(outcome_of(&found, "h/i/j"), PathOutcome::Done);
            kept.insert(repository.join("h"), "folder".to_owned());
            kept.insert(repository.join("h/i"), "folder".to_owned());
            kept.insert(repository.join("h/i/j"), format!("file {:?}", b"j\n"));
            assert_eq!(snapshot(&repository), kept);
            assert_eq!(read(&outside, "g"), "outside\n");
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        }
    });
}

#[cfg(unix)]
#[test]
fn a_name_that_is_not_exact_on_disk_is_left_alone() {
    if isolated("a_name_that_is_not_exact_on_disk_is_left_alone") {
        return;
    }
    each_mode(|mode| {
        if !folds_case(&mode.base) {
            eprintln!("SKIPPED the letter-case cases: this filesystem tells letter case apart");
        } else {
            let repository = mode.repository(
                "case",
                &[("foo", "f\n"), ("dir/f", "d\n"), ("plain", "p\n")],
            );
            fs::rename(repository.join("foo"), repository.join("tmp")).unwrap();
            fs::rename(repository.join("tmp"), repository.join("Foo")).unwrap();
            fs::rename(repository.join("dir"), repository.join("tmp")).unwrap();
            fs::rename(repository.join("tmp"), repository.join("Dir")).unwrap();
            write(&repository, "Foo", "precious\n");
            write(&repository, "Dir/f", "precious\n");
            for path in ["foo", "dir/f"] {
                left_alone(
                    mode,
                    &repository,
                    &restore_rows(&repository, &[path]),
                    SkipReason::NameNotExact,
                );
            }
            // An exact name in the same Undo all is restored.
            write(&repository, "plain", "edited\n");
            let request = restore_rows(&repository, &["foo", "dir/f", "plain"]);
            let found = results(mode.run(&repository, &request));
            assert_eq!(outcome_of(&found, "plain"), PathOutcome::Done);
            assert_eq!(read(&repository, "plain"), "p\n");
            assert_eq!(read(&repository, "Foo"), "precious\n");
            assert!(snapshot(&repository).contains_key(&repository.join("Foo")));
            assert!(snapshot(&repository).contains_key(&repository.join("Dir/f")));
        }
        if !folds_normalization(&mode.base) {
            eprintln!("SKIPPED the normalization case: this filesystem tells it apart");
        } else {
            let (composed, decomposed) = ("caf\u{e9}.txt", "cafe\u{301}.txt");
            let repository = mode.repository("normal", &[("x", "x\n")]);
            stage_only(&repository, "100644", composed, "c\n");
            git_run(&repository, &["commit", "-q", "-m", "c"]);
            write(&repository, decomposed, "precious\n");
            assert!(snapshot(&repository).contains_key(&repository.join(decomposed)));
            left_alone(
                mode,
                &repository,
                &restore_rows(&repository, &[composed]),
                SkipReason::NameNotExact,
            );
        }
    });
}

#[cfg(unix)]
#[test]
fn a_decomposed_name_reaches_git_unchanged() {
    if isolated("a_decomposed_name_reaches_git_unchanged") {
        return;
    }
    each_mode(|mode| {
        let name = "cafe\u{301}.txt";
        let repository = mode.repository("decomposed", &[("x", "x\n")]);
        git_run(&repository, &["config", "core.precomposeunicode", "true"]);
        stage_only(&repository, "100644", name, "c\n");
        assert_eq!(index(&repository).matches(name).count(), 1);
        done(mode.run(&repository, &unstage(&[(name, 'A')])));
        assert!(!index(&repository).contains(name));
        stage_only(&repository, "100644", name, "c\n");
        git_run(&repository, &["commit", "-q", "-m", "c"]);
        let found = results(mode.run(&repository, &restore(&repository, &[(name, 'D')])));
        // Git lists the new file under the composed name on a host that
        // composes names, so only its content says that it was written.
        assert!(!matches!(found[0].1, PathOutcome::NotDone), "{found:?}");
        assert_eq!(read(&repository, name), "c\n");
    });
}

#[cfg(unix)]
#[test]
fn tracked_names_that_differ_only_for_a_filesystem_are_left_alone_on_every_filesystem() {
    if isolated(
        "tracked_names_that_differ_only_for_a_filesystem_are_left_alone_on_every_filesystem",
    ) {
        return;
    }
    each_mode(|mode| {
        // Two names in the index, one file on disk.
        let repository = mode.repository("two", &[("plain", "p\n")]);
        stage_only(&repository, "100644", "Foo", "UPPER\n");
        stage_only(&repository, "100644", "foo", "lower\n");
        git_run(&repository, &["commit", "-q", "-m", "two"]);
        write(&repository, "foo", "edited\n");
        write(&repository, "plain", "edited\n");
        let listed: Vec<String> = records(&repository)
            .iter()
            .map(|record| record[3..].to_owned())
            .filter(|path| path != "plain")
            .collect();
        assert!(!listed.is_empty());
        for path in &listed {
            left_alone(
                mode,
                &repository,
                &restore_rows(&repository, &[path]),
                SkipReason::FoldedName,
            );
        }
        let mut all: Vec<&str> = listed.iter().map(String::as_str).collect();
        all.push("plain");
        let found = results(mode.run(&repository, &restore_rows(&repository, &all)));
        for path in &listed {
            assert_eq!(
                outcome_of(&found, path),
                PathOutcome::Skipped(SkipReason::FoldedName)
            );
        }
        assert_eq!(outcome_of(&found, "plain"), PathOutcome::Done);
        assert_eq!(read(&repository, "foo"), "edited\n");

        // Both absent, and one folder of two.
        let repository = mode.repository("absent", &[("plain", "p\n")]);
        for (path, text) in [
            ("Bar", "1\n"),
            ("bar", "2\n"),
            ("A/f", "3\n"),
            ("a/f", "4\n"),
        ] {
            stage_only(&repository, "100644", path, text);
        }
        git_run(&repository, &["commit", "-q", "-m", "absent"]);
        let request = restore_rows(&repository, &["Bar", "bar", "A/f", "a/f"]);
        left_alone(mode, &repository, &request, SkipReason::FoldedName);
        fs::create_dir(repository.join("A")).unwrap();
        let request = restore_rows(&repository, &["A/f", "a/f"]);
        left_alone(mode, &repository, &request, SkipReason::FoldedName);
    });
}

#[cfg(unix)]
#[test]
fn folded_names_that_collide_with_a_parent_are_left_alone_in_both_steps() {
    if isolated("folded_names_that_collide_with_a_parent_are_left_alone_in_both_steps") {
        return;
    }
    each_mode(|mode| {
        let outside = mode.base.join("outside");
        fs::create_dir(&outside).unwrap();
        let pairs = [
            ("120000", "a", "A/x"),
            ("100644", "stra\u{df}e/f", "STRASSE"),
            ("100644", "\u{fb01}le", "file"),
            ("100644", "pa\u{17f}s", "pass"),
            ("100644", "\u{212a}elvin/f", "kelvin/f"),
            ("100644", "x/cafe\u{301}", "X/CAF\u{c9}"),
        ];
        for (number, (kind, one, other)) in pairs.into_iter().enumerate() {
            let repository = mode.repository(&format!("r{number}"), &[("plain", "p\n")]);
            stage_only(&repository, kind, one, outside.to_str().unwrap());
            stage_only(&repository, "100644", other, "data\n");
            // Unstaged: both are staged additions that are absent on disk.
            for paths in [&[one][..], &[other], &[one, other]] {
                let rows: Vec<(&str, char)> = paths.iter().map(|path| (*path, 'A')).collect();
                left_alone(mode, &repository, &unstage(&rows), SkipReason::FoldedName);
            }
            git_run(&repository, &["commit", "-q", "-m", "pair"]);
            for paths in [&[one][..], &[other], &[one, other]] {
                let rows: Vec<(&str, char)> = paths.iter().map(|path| (*path, 'D')).collect();
                let request = restore(&repository, &rows);
                left_alone(mode, &repository, &request, SkipReason::FoldedName);
            }
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        }
        assert_eq!(mode.writes(), 0);
    });
}

#[cfg(unix)]
#[test]
fn folders_and_files_that_differ_only_by_case_are_restored_on_a_case_sensitive_filesystem() {
    if isolated(
        "folders_and_files_that_differ_only_by_case_are_restored_on_a_case_sensitive_filesystem",
    ) {
        return;
    }
    each_mode(|mode| {
        if folds_case(&mode.base) {
            eprintln!("SKIPPED: this filesystem folds letter case");
            return;
        }
        let names = ["Docs/f", "docs/f", "Makefile", "makefile"];
        let files: Vec<(&str, &str)> = names.iter().map(|name| (*name, "base\n")).collect();
        let repository = mode.repository("case", &files);
        let edit = || {
            for name in names {
                write(&repository, name, "edited\n");
            }
        };
        edit();
        for name in names {
            done(mode.run(&repository, &restore_rows(&repository, &[name])));
        }
        assert_eq!(status(&repository), "");
        edit();
        done(mode.run(&repository, &restore_rows(&repository, &names)));
        assert_eq!(status(&repository), "");
        // One of two that is gone collides with the other.
        fs::remove_file(repository.join("Makefile")).unwrap();
        write(&repository, "makefile", "edited\n");
        let request = restore_rows(&repository, &["Makefile", "makefile"]);
        left_alone(mode, &repository, &request, SkipReason::FoldedName);
    });
}

#[cfg(unix)]
#[test]
fn a_case_only_rename_is_left_alone_as_a_pair() {
    if isolated("a_case_only_rename_is_left_alone_as_a_pair") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository(
            "rename",
            &[("readme.md", "one\ntwo\nthree\n"), ("plain", "p\n")],
        );
        git_run(&repository, &["mv", "-f", "readme.md", "README.md"]);
        assert_eq!(records(&repository), ["R  README.md", "readme.md"]);
        let request = unstage_of(vec![moved("readme.md", "README.md", 'R')]);
        left_alone(mode, &repository, &request, SkipReason::FoldedName);
        write(&repository, "plain", "staged\n");
        git_run(&repository, &["add", "plain"]);
        let mut request = request;
        request.targets.push(target("plain", 'M'));
        let found = results(mode.run(&repository, &request));
        assert_eq!(
            outcome_of(&found, "README.md"),
            PathOutcome::Skipped(SkipReason::FoldedName)
        );
        assert_eq!(outcome_of(&found, "plain"), PathOutcome::Done);
        assert_eq!(
            records(&repository),
            ["R  README.md", "readme.md", " M plain"]
        );
    });
}

#[cfg(unix)]
#[test]
fn a_hard_link_with_its_own_name_is_restored_and_the_other_name_keeps_its_content() {
    if isolated("a_hard_link_with_its_own_name_is_restored_and_the_other_name_keeps_its_content") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("links", &[("f", "one\n"), ("g", "two\n")]);
        write(&repository, "f", "edited\n");
        fs::hard_link(repository.join("f"), repository.join("other")).unwrap();
        fs::remove_file(repository.join("g")).unwrap();
        fs::hard_link(repository.join("f"), repository.join("g")).unwrap();
        done(mode.run(&repository, &restore_rows(&repository, &["f"])));
        assert_eq!(read(&repository, "f"), "one\n");
        assert_eq!(read(&repository, "other"), "edited\n");
        assert_eq!(read(&repository, "g"), "edited\n");
    });
}

/// What an entry of the working tree is, with `change` applied to it.
#[cfg(unix)]
fn seeing(
    change: impl Fn(&Path, &mut made_platform::EntryState) + 'static,
) -> impl Fn(&Path) -> std::io::Result<made_platform::EntryState> {
    move |path| {
        let mut entry = made_platform::entry_state(path)?;
        change(path, &mut entry);
        Ok(entry)
    }
}

#[cfg(unix)]
#[test]
fn two_names_with_one_identity_and_a_single_link_are_both_left_alone() {
    if isolated("two_names_with_one_identity_and_a_single_link_are_both_left_alone") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("same", &[("a", "a\n"), ("b", "b\n"), ("c", "c\n")]);
        for name in ["a", "b", "c"] {
            write(&repository, name, "edited\n");
        }
        let entry = seeing(|path, entry| {
            if path.ends_with("b") {
                entry.file = made_platform::entry_state(&path.with_file_name("a"))
                    .unwrap()
                    .file;
            }
        });
        for rows in [&["a"][..], &["b"], &["a", "b", "c"]] {
            let request = restore_rows(&repository, rows);
            // `b` is recorded as the checks see it, so only the identity skips it.
            let found = results(mode.runner.write_discard_seeing(
                &repository,
                &request,
                &WriteControl::default(),
                &entry,
            ));
            for path in rows {
                let expected = if *path == "c" {
                    PathOutcome::Done
                } else {
                    PathOutcome::Skipped(SkipReason::SameFile)
                };
                assert_eq!(outcome_of(&found, path), expected, "{path}");
            }
        }
        assert_eq!(read(&repository, "a"), "edited\n");
        assert_eq!(read(&repository, "b"), "edited\n");

        // An untracked file that is also a tracked one.
        write(&repository, "u", "u\n");
        let entry = seeing(|path, entry| {
            if path.ends_with("u") {
                entry.file = made_platform::entry_state(&path.with_file_name("a"))
                    .unwrap()
                    .file;
            }
        });
        let mut guard = untracked(&mode.runner, &repository, &["u"]);
        assert_eq!(
            mode.runner
                .check_untracked_seeing(&mut guard, 0, &WriteControl::default(), &entry),
            Err(SkipReason::SameFile)
        );
    });
}

#[cfg(unix)]
#[test]
fn a_parent_on_another_device_is_left_alone_and_a_file_on_one_is_not() {
    if isolated("a_parent_on_another_device_is_left_alone_and_a_file_on_one_is_not") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("devices", &[("mnt/f", "f\n"), ("g", "g\n")]);
        write(&repository, "mnt/f", "edited\n");
        write(&repository, "mnt/u", "u\n");
        write(&repository, "g", "edited\n");
        let mounted = seeing(|path, entry| {
            if path.components().any(|part| part.as_os_str() == "mnt") {
                entry.device += 1;
            }
        });
        let request = restore_rows(&repository, &["mnt/f", "g"]);
        let found = results(mode.runner.write_discard_seeing(
            &repository,
            &request,
            &WriteControl::default(),
            &mounted,
        ));
        assert_eq!(
            outcome_of(&found, "mnt/f"),
            PathOutcome::Skipped(SkipReason::OtherDevice)
        );
        assert!(points_to_the_terminal(SkipReason::OtherDevice));
        assert_eq!(outcome_of(&found, "g"), PathOutcome::Done);
        assert_eq!(read(&repository, "mnt/f"), "edited\n");
        let mut guard = untracked(&mode.runner, &repository, &["mnt/u"]);
        assert_eq!(
            mode.runner
                .check_untracked_seeing(&mut guard, 0, &WriteControl::default(), &mounted),
            Err(SkipReason::OtherDevice)
        );

        // An overlay: files, not folders, report another device.
        let overlay = seeing(|path, entry| {
            if path.ends_with("mnt/f") {
                entry.device += 1;
            }
        });
        let mut request = restore_rows(&repository, &["mnt/f"]);
        // The state is recorded on the same filesystem.
        request.targets[0].state = Some(
            made_remote::git_discard::record_states_seeing(
                &repository,
                &[PathBuf::from("mnt/f")],
                &overlay,
            )
            .remove(0),
        );
        done(mode.runner.write_discard_seeing(
            &repository,
            &request,
            &WriteControl::default(),
            &overlay,
        ));
        assert_eq!(read(&repository, "mnt/f"), "f\n");
    });
}

/// The prepared deletion of the untracked files `paths`, asked now.
#[cfg(unix)]
fn untracked(
    runner: &GitRunner,
    repository: &Path,
    paths: &[&str],
) -> made_remote::git_discard::UntrackedGuard {
    let request = untracked_request(repository, paths);
    runner
        .untracked_guard(repository, &request, &WriteControl::default())
        .unwrap_or_else(|outcome| panic!("{outcome:?}"))
}

#[cfg(unix)]
fn untracked_request(repository: &Path, paths: &[&str]) -> UntrackedRequest {
    let names: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    UntrackedRequest {
        root: PathBuf::new(),
        targets: record_states(repository, &names)
            .into_iter()
            .zip(names)
            .map(|(state, path)| UntrackedTarget { path, state })
            .collect(),
    }
}

#[cfg(unix)]
#[test]
fn an_untracked_deletion_acts_only_on_a_plain_file_that_is_still_untracked() {
    if isolated("an_untracked_deletion_acts_only_on_a_plain_file_that_is_still_untracked") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let mode = Mode::new(&base, "stdin");
    let repository = mode.repository(
        "untracked",
        &[("tracked", "t\n"), (".gitignore", "*.ignored\n")],
    );
    let names = [
        "folder", "embedded", "fifo", "socket", "link", "staged", "renamed", "gone", "kept",
        "gen/kept", "dangling",
    ];
    for name in names {
        write(&repository, name, "u\n");
    }
    fs::remove_file(repository.join("dangling")).unwrap();
    std::os::unix::fs::symlink("nowhere", repository.join("dangling")).unwrap();
    let mut guard = untracked(&mode.runner, &repository, &names);
    let mut check = |at: usize| {
        mode.runner
            .check_untracked(&mut guard, at, &WriteControl::default())
    };
    for (at, name) in names.iter().enumerate() {
        assert_eq!(check(at), Ok(()), "{name}");
    }
    let replace = |name: &str| {
        fs::remove_file(repository.join(name)).unwrap();
        repository.join(name)
    };
    let folder = replace("folder");
    write(&folder, "inside", "keep\n");
    let embedded = replace("embedded");
    fs::create_dir(&embedded).unwrap();
    git_run(&embedded, &["init", "-q", "-b", "main"]);
    write(&embedded, "k", "k\n");
    git_run(&embedded, &["add", "-A"]);
    git_run(&embedded, &["commit", "-q", "-m", "k"]);
    assert!(records(&repository).contains(&"?? embedded/".to_owned()));
    mkfifo(&replace("fifo"));
    let _socket = socket(&replace("socket"));
    std::os::unix::fs::symlink("tracked", replace("link")).unwrap();
    git_run(&repository, &["add", "staged"]);
    fs::rename(
        repository.join("renamed"),
        repository.join("renamed.ignored"),
    )
    .unwrap();
    replace("gone");
    let before = snapshot(&repository);
    let expected = [
        ("folder", SkipReason::NoLongerAsConfirmed),
        ("embedded", SkipReason::NoLongerAsConfirmed),
        // Git does not list a pipe or a socket at all.
        ("fifo", SkipReason::NoLongerAsConfirmed),
        ("socket", SkipReason::NoLongerAsConfirmed),
        ("link", SkipReason::ChangedSinceAsked),
        ("staged", SkipReason::NoLongerAsConfirmed),
        ("renamed", SkipReason::NoLongerAsConfirmed),
        ("gone", SkipReason::NoLongerAsConfirmed),
    ];
    for (at, (name, reason)) in expected.into_iter().enumerate() {
        assert_eq!(check(at), Err(reason), "{name}");
    }
    assert_eq!(check(8), Ok(()));
    assert_eq!(check(9), Ok(()));
    assert_eq!(check(10), Ok(()));
    assert_eq!(snapshot(&repository), before);
    assert_eq!(mode.writes(), 0, "no git write ran");

    // A path that was a folder, pipe or socket all along is not a plain file,
    // whatever git lists: the check on disk alone refuses it.
    for name in ["fifo", "folder"] {
        let lying = mode.with(
            &format!("lying-{name}"),
            &format!("case \"$*\" in *' status '*) printf '?? {name}\\0'; exit 0 ;; esac"),
        );
        let mut guard = untracked(&lying, &repository, &[name]);
        assert_eq!(
            lying.check_untracked(&mut guard, 0, &WriteControl::default()),
            Err(SkipReason::NotPlainFile),
            "{name}"
        );
    }

    // A path outside the explorer root refuses the whole request.
    let mut request = untracked_request(&repository, &["kept", "gen/kept"]);
    request.root = "gen".into();
    assert!(matches!(
        mode.runner
            .untracked_guard(&repository, &request, &WriteControl::default()),
        Err(DiscardOutcome::Invalid { .. })
    ));
}

#[cfg(unix)]
#[test]
fn untracked_checks_read_git_once_per_group_and_the_file_before_each() {
    if isolated("untracked_checks_read_git_once_per_group_and_the_file_before_each") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let mode = Mode::new(&base, "stdin");
    let repository = mode.repository("many", &[("t", "t\n")]);
    let names: Vec<String> = (0..150).map(|at| format!("u{at:03}")).collect();
    for name in &names {
        write(&repository, name, "u\n");
    }
    let rows: Vec<&str> = names.iter().map(String::as_str).collect();
    let count = |what: &str| {
        fs::read_to_string(&mode.log)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains(what))
            .count()
    };
    // Where letter case is ignored git itself takes `u072` for the tracked one.
    let alias = if folds_case(&base) {
        SkipReason::NoLongerAsConfirmed
    } else {
        SkipReason::FoldedName
    };
    let mut guard = untracked(&mode.runner, &repository, &rows);
    for (at, name) in names.iter().enumerate() {
        let path = repository.join(name);
        match at {
            // Within a group, what is on disk is looked at for each file.
            20 => fs::write(&path, "program\n").unwrap(),
            21 | 100 => {
                fs::remove_file(&path).unwrap();
                write(&path, "in", "keep\n");
            }
            22 => {
                fs::remove_file(&path).unwrap();
                mkfifo(&path);
            }
            // What git says is read again for each group.
            64 => {
                git_run(&repository, &["add", "u070"]);
                fs::write(repository.join(".git/info/exclude"), "u071\n").unwrap();
                stage_only(&repository, "100644", "U072", "tracked\n");
            }
            _ => {}
        }
        let expected = match at {
            20 => Err(SkipReason::ChangedSinceAsked),
            21 | 22 | 100 => Err(SkipReason::NotPlainFile),
            70 | 71 => Err(SkipReason::NoLongerAsConfirmed),
            72 => Err(alias),
            _ => Ok(()),
        };
        let checked = mode
            .runner
            .check_untracked(&mut guard, at, &WriteControl::default());
        assert_eq!(checked, expected, "{name}");
        if checked.is_ok() {
            fs::remove_file(path).unwrap();
        }
    }
    let groups = 150_usize.div_ceil(RESTORE_GROUP);
    assert_eq!(count(" status "), groups);
    assert_eq!(count("^filter"), groups);
    assert_eq!(count(" ls-files "), groups);
    assert_eq!(count(""), 3 * groups + 1, "and the top level, once");
    assert_eq!(read(&repository, "u020"), "program\n");
    for name in ["u021/in", "u100/in"] {
        assert_eq!(read(&repository, name), "keep\n");
    }
    for name in ["u070", "u071", "u072"] {
        assert_eq!(read(&repository, name), "u\n");
    }
    // A second look at the same file is a new group.
    let _ = mode
        .runner
        .check_untracked(&mut guard, 149, &WriteControl::default());
    assert_eq!(count(" status "), groups + 1);
}

#[cfg(unix)]
#[test]
fn an_untracked_group_read_expires_after_a_few_seconds() {
    if isolated("an_untracked_group_read_expires_after_a_few_seconds") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let mode = Mode::new(&base, "stdin");
    let repository = mode.repository("old", &[("t", "t\n")]);
    for name in ["a", "b", "c"] {
        write(&repository, name, "u\n");
    }
    let mut guard = untracked(&mode.runner, &repository, &["a", "b", "c"]);
    let mut check = |at| {
        mode.runner
            .check_untracked(&mut guard, at, &WriteControl::default())
    };
    assert_eq!(check(0), Ok(()));
    // Within the time the group stands; then a question stays open.
    assert_eq!(check(1), Ok(()));
    git_run(&repository, &["add", "c"]);
    std::thread::sleep(UNTRACKED_GROUP_LIFE + Duration::from_millis(200));
    assert_eq!(check(2), Err(SkipReason::NoLongerAsConfirmed));
    assert_eq!(read(&repository, "c"), "u\n");
    assert!(UNTRACKED_GROUP_LIFE <= Duration::from_secs(5));
}

/// When the reads of a group fail, every file of it is skipped and git is not
/// asked again for each of them; the other groups continue.
#[cfg(unix)]
#[test]
fn an_untracked_group_whose_read_fails_is_skipped_whole_without_reading_again() {
    if isolated("an_untracked_group_whose_read_fails_is_skipped_whole_without_reading_again") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let mode = Mode::new(&base, "stdin");
    let repository = mode.repository("unread", &[("t", "t\n")]);
    let names: Vec<String> = (0..2 * RESTORE_GROUP + 2)
        .map(|at| format!("u{at:03}"))
        .collect();
    for name in &names {
        write(&repository, name, "u\n");
    }
    let rows: Vec<&str> = names.iter().map(String::as_str).collect();
    let broken = base.join("broken");
    let log = base.join("statuses");
    let runner = mode.with(
        "failing-status",
        &format!(
            "case \"$*\" in *' status '*) echo read >> '{}'; [ -e '{}' ] && exit 128 ;; esac",
            log.display(),
            broken.display()
        ),
    );
    let reads = || fs::read_to_string(&log).map_or(0, |log| log.lines().count());
    let mut guard = untracked(&runner, &repository, &rows);
    let mut check = |at| runner.check_untracked(&mut guard, at, &WriteControl::default());
    fs::write(&broken, "").unwrap();
    assert_eq!(check(0), Err(SkipReason::StateUnread));
    fs::remove_file(&broken).unwrap();
    for at in 1..RESTORE_GROUP {
        assert_eq!(check(at), Err(SkipReason::StateUnread), "{at}");
    }
    assert_eq!(check(0), Err(SkipReason::StateUnread), "also asked again");
    assert_eq!(reads(), 1, "the failed group is read once");
    assert_eq!(check(RESTORE_GROUP), Ok(()), "the next group continues");
    // A read that fails later, when the group is read again, ends it too.
    fs::write(&broken, "").unwrap();
    assert_eq!(check(RESTORE_GROUP), Err(SkipReason::StateUnread));
    fs::remove_file(&broken).unwrap();
    assert_eq!(check(RESTORE_GROUP + 1), Err(SkipReason::StateUnread));
    assert_eq!(check(2 * RESTORE_GROUP), Ok(()));
    assert_eq!(reads(), 4);
}

#[cfg(unix)]
#[test]
fn an_untracked_hard_link_whose_other_name_went_in_the_same_group_is_not_called_an_alias() {
    if isolated(
        "an_untracked_hard_link_whose_other_name_went_in_the_same_group_is_not_called_an_alias",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let mode = Mode::new(&base, "stdin");
    let repository = mode.repository("links", &[("t", "t\n")]);
    write(&repository, "a", "u\n");
    fs::hard_link(repository.join("a"), repository.join("b")).unwrap();
    let mut guard = untracked(&mode.runner, &repository, &["a", "b"]);
    let mut check = |at| {
        mode.runner
            .check_untracked(&mut guard, at, &WriteControl::default())
    };
    assert_eq!(check(0), Ok(()));
    fs::remove_file(repository.join("a")).unwrap();
    // Removing one name is a change of the other's file: not the same file
    // under another name, but not as recorded either.
    assert_eq!(check(1), Err(SkipReason::ChangedSinceAsked));
}

#[cfg(unix)]
#[test]
fn both_names_of_a_hard_link_are_restored_in_one_group_but_not_across_two() {
    if isolated("both_names_of_a_hard_link_are_restored_in_one_group_but_not_across_two") {
        return;
    }
    each_mode(|mode| {
        // One group: the checks of both names come before git writes either.
        let repository = mode.repository("together", &[("a", "a\n"), ("b", "b\n")]);
        write(&repository, "a", "edited\n");
        fs::remove_file(repository.join("b")).unwrap();
        fs::hard_link(repository.join("a"), repository.join("b")).unwrap();
        let request = restore_rows(&repository, &["a", "b"]);
        let before = mode.writes();
        done(mode.run(&repository, &request));
        assert_eq!(mode.writes() - before, 1);
        assert_eq!(read(&repository, "a"), "a\n");
        assert_eq!(read(&repository, "b"), "b\n");

        // Two groups: git replaced the first name before the second is
        // checked again, which changed its link count and status-change
        // time, so it is not as recorded when the question opened.
        let fillers: Vec<String> = (0..RESTORE_GROUP + 6)
            .map(|at| format!("f{at:03}"))
            .collect();
        let mut files: Vec<(&str, &str)> = vec![("a", "a\n"), ("b", "b\n")];
        files.extend(fillers.iter().map(|name| (name.as_str(), "base\n")));
        let repository = mode.repository("apart", &files);
        for name in std::iter::once(&"a".to_owned()).chain(&fillers) {
            write(&repository, name, "edited\n");
        }
        fs::remove_file(repository.join("b")).unwrap();
        fs::hard_link(repository.join("a"), repository.join("b")).unwrap();
        // The second name is last, far enough behind the first to be in the
        // next group.
        let mut rows: Vec<&str> = vec!["a"];
        rows.extend(fillers.iter().map(String::as_str));
        rows.push("b");
        let request = restore_rows(&repository, &rows);
        let before = mode.writes();
        let found = results(mode.run(&repository, &request));
        assert_eq!(mode.writes() - before, rows.len().div_ceil(RESTORE_GROUP));
        for (path, outcome) in &found {
            let expected = if path == "b" {
                PathOutcome::Skipped(SkipReason::ChangedSinceAsked)
            } else {
                PathOutcome::Done
            };
            assert_eq!(*outcome, expected, "{path}");
        }
        assert_eq!(read(&repository, "a"), "a\n");
        assert_eq!(read(&repository, "b"), "edited\n");
        assert_eq!(read(&repository, "f000"), "base\n");
    });
}

#[cfg(unix)]
#[test]
fn an_untracked_file_that_a_tracked_path_also_names_is_left_alone() {
    if isolated("an_untracked_file_that_a_tracked_path_also_names_is_left_alone") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let mode = Mode::new(&base, "stdin");
    let repository = mode.repository("alias", &[("foo", "tracked\n"), ("x", "x\n")]);
    git_run(&repository, &["config", "core.ignorecase", "false"]);
    fs::remove_file(repository.join("foo")).unwrap();
    write(&repository, "FOO", "precious\n");
    assert!(records(&repository).contains(&"?? FOO".to_owned()));
    let mut guard = untracked(&mode.runner, &repository, &["FOO"]);
    assert_eq!(
        mode.runner
            .check_untracked(&mut guard, 0, &WriteControl::default()),
        Err(SkipReason::FoldedName)
    );
    // Nor may the tracked path replace it, on any filesystem.
    let letter = changes_letter(&repository, "foo");
    let found = results(mode.run(&repository, &restore(&repository, &[("foo", letter)])));
    if folds_case(&base) {
        assert_eq!(
            outcome_of(&found, "foo"),
            PathOutcome::Skipped(SkipReason::NameNotExact)
        );
    }
    assert_eq!(read(&repository, "FOO"), "precious\n");
}

/// Shell that runs `once` after the first writing git process ended.
#[cfg(unix)]
fn after_first_write(flag: &Path, once: &str) -> String {
    format!(
        "case \"$*\" in *' restore --'*) git \"$@\"; code=$?\nif [ ! -e '{flag}' ]; then : > '{flag}'; {once}; fi\nexit $code ;; esac",
        flag = flag.display()
    )
}

#[cfg(unix)]
#[test]
fn checks_are_made_again_before_every_group_of_at_most_sixty_four_restores() {
    if isolated("checks_are_made_again_before_every_group_of_at_most_sixty_four_restores") {
        return;
    }
    each_mode(|mode| {
        let names: Vec<String> = (0..150).map(|at| format!("f{at:03}")).collect();
        let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "base\n")).collect();
        let repository = mode.repository("groups", &files);
        for name in &names {
            write(&repository, name, "edited\n");
        }
        let rows: Vec<&str> = names.iter().map(String::as_str).collect();
        let request = restore_rows(&repository, &rows);
        let repo = repository.display();
        let runner = mode.with(
            "between",
            &after_first_write(
                &mode.base.join("flag"),
                &format!(
                    "rm '{repo}/f100'; mkdir '{repo}/f100'; echo keep > '{repo}/f100/in'; echo program > '{repo}/f140'"
                ),
            ),
        );
        let found = results(runner.write_discard(&repository, &request));
        for (path, outcome) in &found {
            let expected = match path.as_str() {
                "f100" => PathOutcome::Skipped(SkipReason::NotPlainFile),
                "f140" => PathOutcome::Skipped(SkipReason::ChangedSinceAsked),
                _ => PathOutcome::Done,
            };
            assert_eq!(*outcome, expected, "{path}");
        }
        assert_eq!(read(&repository, "f100/in"), "keep\n");
        assert_eq!(read(&repository, "f140"), "program\n");
        assert_eq!(read(&repository, "f149"), "base\n");
        assert_eq!(mode.writes(), 150_usize.div_ceil(RESTORE_GROUP));
        if mode.name == "operands" {
            for line in writes_of(&mode.log, "--worktree") {
                let operands = line.split(' ').filter(|word| word.starts_with('f')).count();
                assert!(operands <= RESTORE_GROUP, "{line}");
            }
        }
    });
}

// --- B2.2: what is above and beneath ---------------------------------------------------

/// `foo` is deleted and `foo/a` and `foo/b` are added, all staged.
#[cfg(unix)]
fn file_became_folder(mode: &Mode, name: &str) -> PathBuf {
    let repository = mode.repository(name, &[("foo", "file\n"), ("keep", "k\n")]);
    git_run(&repository, &["rm", "-q", "foo"]);
    write(&repository, "foo/a", "a\n");
    write(&repository, "foo/b", "b\n");
    git_run(&repository, &["add", "-A"]);
    assert_eq!(records(&repository), ["D  foo", "A  foo/a", "A  foo/b"]);
    repository
}

#[cfg(unix)]
#[test]
fn unconfirmed_entries_beneath_an_unstaged_path_leave_it_alone() {
    if isolated("unconfirmed_entries_beneath_an_unstaged_path_leave_it_alone") {
        return;
    }
    each_mode(|mode| {
        let repository = file_became_folder(mode, "staged");
        let request = unstage(&[("foo", 'D')]);
        left_alone(mode, &repository, &request, SkipReason::OtherEntries);
        let request = unstage(&[("foo", 'D'), ("foo/a", 'A')]);
        left_alone(mode, &repository, &request, SkipReason::OtherEntries);
        // Either child alone is blocked by nothing but an unconfirmed deletion
        // above it, which would come back over it.
        let request = unstage(&[("foo/a", 'A')]);
        left_alone(mode, &repository, &request, SkipReason::OtherEntries);

        // Intent to add.
        let repository = mode.repository("intent", &[("foo", "file\n")]);
        git_run(&repository, &["rm", "-q", "foo"]);
        write(&repository, "foo/a", "a\n");
        git_run(&repository, &["add", "-N", "foo/a"]);
        let request = unstage(&[("foo", 'D')]);
        left_alone(mode, &repository, &request, SkipReason::OtherEntries);

        // Unmerged.
        let repository = file_became_folder(mode, "unmerged");
        let id = git_run(&repository, &["rev-parse", ":foo/a"]);
        git_run(&repository, &["rm", "-q", "--cached", "foo/a"]);
        let info = mode.base.join("info");
        fs::write(
            &info,
            format!("100644 {id} 2\tfoo/a\n100644 {id} 3\tfoo/a\n"),
        )
        .unwrap();
        let output = Command::new("git")
            .arg("-C")
            .arg(&repository)
            .args(["update-index", "--index-info"])
            .stdin(fs::File::open(&info).unwrap())
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(records(&repository).contains(&"AA foo/a".to_owned()));
        let request = unstage(&[("foo", 'D'), ("foo/b", 'A')]);
        let (disk, staged) = (snapshot(&repository), index(&repository));
        for (path, outcome) in results(mode.run(&repository, &request)) {
            assert_eq!(
                outcome,
                PathOutcome::Skipped(SkipReason::OtherEntries),
                "{path}"
            );
        }
        assert_eq!((snapshot(&repository), index(&repository)), (disk, staged));
    });
}

#[cfg(unix)]
#[test]
fn a_rename_leaves_as_a_pair_when_something_unconfirmed_is_around_either_path() {
    if isolated("a_rename_leaves_as_a_pair_when_something_unconfirmed_is_around_either_path") {
        return;
    }
    each_mode(|mode| {
        let text = "one\ntwo\nthree\nfour\n";
        // The previous path has a staged addition beneath it.
        let repository = mode.repository("beneath", &[("foo", text)]);
        git_run(&repository, &["mv", "foo", "bar"]);
        write(&repository, "foo/x", "x\n");
        git_run(&repository, &["add", "-A"]);
        assert_eq!(records(&repository), ["R  bar", "foo", "A  foo/x"]);
        let request = unstage_of(vec![moved("foo", "bar", 'R')]);
        left_alone(mode, &repository, &request, SkipReason::OtherEntries);

        // The previous path has a staged addition above it.
        let repository = mode.repository("above", &[("foo/x", text)]);
        git_run(&repository, &["mv", "foo/x", "bar"]);
        let _ = fs::remove_dir(repository.join("foo"));
        write(&repository, "foo", "new\n");
        git_run(&repository, &["add", "-A"]);
        assert_eq!(records(&repository), ["R  bar", "foo/x", "A  foo"]);
        let request = unstage_of(vec![moved("foo/x", "bar", 'R')]);
        left_alone(mode, &repository, &request, SkipReason::OtherEntries);

        // The previous path of an unconfirmed rename lies beneath a confirmed
        // addition.
        let request = unstage(&[("foo", 'A')]);
        left_alone(mode, &repository, &request, SkipReason::OtherEntries);
        // All of it together is undone.
        let request = unstage_of(vec![moved("foo/x", "bar", 'R'), target("foo", 'A')]);
        let disk = snapshot(&repository);
        done(mode.run(&repository, &request));
        assert_eq!(snapshot(&repository), disk);
        assert_eq!(records(&repository), [" D foo/x", "?? bar", "?? foo"]);
    });
}

#[cfg(unix)]
#[test]
fn the_previous_path_of_an_unconfirmed_copy_beneath_leaves_it_alone() {
    if isolated("the_previous_path_of_an_unconfirmed_copy_beneath_leaves_it_alone") {
        return;
    }
    each_mode(|mode| {
        let text = "one\ntwo\nthree\nfour\n";
        let repository = mode.repository("copy", &[("foo/o", text)]);
        git_run(&repository, &["config", "status.renames", "copies"]);
        git_run(&repository, &["rm", "-q", "foo/o"]);
        let _ = fs::remove_dir(repository.join("foo"));
        write(&repository, "foo", "new\n");
        write(&repository, "c", text);
        write(&repository, "d", text);
        git_run(&repository, &["add", "-A"]);
        let before = records(&repository);
        assert!(
            before.iter().any(|record| record.starts_with('C'))
                && before.iter().any(|record| record.starts_with('R')),
            "{before:?}"
        );
        let renamed = before
            .iter()
            .find(|record| record.starts_with('R'))
            .unwrap()[3..]
            .to_owned();
        let request = unstage(&[("foo", 'A')]);
        left_alone(mode, &repository, &request, SkipReason::OtherEntries);
        // Confirmed with the rename, which undoes the previous path too.
        let request = unstage_of(vec![target("foo", 'A'), moved("foo/o", &renamed, 'R')]);
        done(mode.run(&repository, &request));
    });
}

#[cfg(unix)]
#[test]
fn everything_beneath_confirmed_is_undone_once_with_no_error() {
    if isolated("everything_beneath_confirmed_is_undone_once_with_no_error") {
        return;
    }
    each_mode(|mode| {
        let repository = file_became_folder(mode, "all");
        let disk = snapshot(&repository);
        // Twice the same row: one result each, undone once.
        let request = unstage(&[("foo/b", 'A'), ("foo", 'D'), ("foo/a", 'A'), ("foo", 'D')]);
        done(mode.run(&repository, &request));
        assert_eq!(records(&repository), [" D foo", "?? foo/a", "?? foo/b"]);
        assert_eq!(snapshot(&repository), disk);
        assert_eq!(mode.writes(), 1);

        // So many that the operands need several batches: the rows of one
        // family stay together.
        let many: Vec<String> = (0..600).map(|at| format!("m{at:03}/a")).collect();
        let files: Vec<(String, &str)> = (0..600).map(|at| (format!("m{at:03}"), "f\n")).collect();
        let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), *b)).collect();
        let repository = mode.repository("many", &files);
        for path in &many {
            let folder = repository.join(path);
            fs::remove_file(folder.parent().unwrap()).unwrap();
            write(&repository, path, "new content\n");
        }
        git_run(&repository, &["add", "-A"]);
        git_run(&repository, &["config", "status.renames", "false"]);
        let mut rows: Vec<(&str, char)> = files.iter().map(|(path, _)| (*path, 'D')).collect();
        rows.extend(many.iter().map(|path| (path.as_str(), 'A')));
        done(mode.run(&repository, &unstage(&rows)));
        assert_eq!(
            records(&repository)
                .iter()
                .filter(|record| record.starts_with(" D"))
                .count(),
            600
        );
    });
}

#[cfg(unix)]
#[test]
fn an_unconfirmed_entry_above_an_unstaged_path_leaves_it_alone() {
    if isolated("an_unconfirmed_entry_above_an_unstaged_path_leaves_it_alone") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("above", &[("foo/a", "a\n"), ("foo/b", "b\n")]);
        git_run(&repository, &["rm", "-rq", "foo"]);
        write(&repository, "foo", "file\n");
        git_run(&repository, &["add", "foo"]);
        assert_eq!(records(&repository), ["A  foo", "D  foo/a", "D  foo/b"]);
        let request = unstage(&[("foo/a", 'D')]);
        left_alone(mode, &repository, &request, SkipReason::OtherEntries);
        let disk = snapshot(&repository);
        let request = unstage(&[("foo/a", 'D'), ("foo/b", 'D'), ("foo", 'A')]);
        done(mode.run(&repository, &request));
        assert_eq!(snapshot(&repository), disk);
        assert!(!records(&repository)
            .iter()
            .any(|record| !record.starts_with([' ', '?'])));
    });
}

#[cfg(unix)]
#[test]
fn a_path_skipped_for_another_reason_leaves_those_above_and_beneath_it_alone() {
    if isolated("a_path_skipped_for_another_reason_leaves_those_above_and_beneath_it_alone") {
        return;
    }
    each_mode(|mode| {
        // `foo/a/x` is flagged; `foo` and `foo/a` are staged deletions over it.
        let repository = mode.repository("chain", &[("foo", "f\n"), ("z", "z\n")]);
        git_run(&repository, &["rm", "-q", "foo"]);
        write(&repository, "foo/a", "a\n");
        write(&repository, "foo/b", "b\n");
        write(&repository, "z", "staged\n");
        git_run(&repository, &["add", "-A"]);
        git_run(
            &repository,
            &["update-index", "--assume-unchanged", "foo/a"],
        );
        let staged = index(&repository);
        let request = unstage(&[("foo", 'D'), ("foo/a", 'A'), ("foo/b", 'A'), ("z", 'M')]);
        let found = results(mode.run(&repository, &request));
        assert_eq!(
            found,
            [
                (
                    "foo".to_owned(),
                    PathOutcome::Skipped(SkipReason::OtherEntries)
                ),
                (
                    "foo/a".to_owned(),
                    PathOutcome::Skipped(SkipReason::Flagged)
                ),
                (
                    "foo/b".to_owned(),
                    PathOutcome::Skipped(SkipReason::OtherEntries)
                ),
                ("z".to_owned(), PathOutcome::Done),
            ]
        );
        let after = index(&repository);
        assert_ne!(after, staged);
        assert!(after.contains("h 100644") && after.contains("foo/b"));
    });
}

#[cfg(unix)]
#[test]
fn a_restore_beside_a_staged_deletion_restores_with_the_index_unchanged() {
    if isolated("a_restore_beside_a_staged_deletion_restores_with_the_index_unchanged") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("under", &[("foo", "f\n")]);
        git_run(&repository, &["rm", "-q", "foo"]);
        write(&repository, "foo/a", "staged\n");
        git_run(&repository, &["add", "-A"]);
        write(&repository, "foo/a", "edited\n");
        let staged = index(&repository);
        done(mode.run(&repository, &restore_rows(&repository, &["foo/a"])));
        assert_eq!(read(&repository, "foo/a"), "staged\n");
        assert_eq!(index(&repository), staged);

        let repository = mode.repository("over", &[("foo/a", "a\n")]);
        git_run(&repository, &["rm", "-rq", "foo"]);
        write(&repository, "foo", "staged\n");
        git_run(&repository, &["add", "-A"]);
        write(&repository, "foo", "edited\n");
        let staged = index(&repository);
        done(mode.run(&repository, &restore_rows(&repository, &["foo"])));
        assert_eq!(read(&repository, "foo"), "staged\n");
        assert_eq!(index(&repository), staged);
        assert_eq!(records(&repository), ["A  foo", "D  foo/a"]);
    });
}

#[cfg(unix)]
#[test]
fn a_file_removed_from_the_index_and_kept_on_disk_is_unstaged_despite_its_untracked_record() {
    if isolated(
        "a_file_removed_from_the_index_and_kept_on_disk_is_unstaged_despite_its_untracked_record",
    ) {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("cached", &[("f", "one\n")]);
        write(&repository, "f", "on disk\n");
        git_run(&repository, &["rm", "-q", "--cached", "-f", "f"]);
        assert_eq!(records(&repository), ["D  f", "?? f"]);
        let mut guard = untracked(&mode.runner, &repository, &["f"]);
        done(mode.run(&repository, &unstage(&[("f", 'D')])));
        assert_eq!(records(&repository), [" M f"]);
        assert_eq!(read(&repository, "f"), "on disk\n");
        // Its untracked row is gone with it: not deleted by an Undo all.
        assert_eq!(
            mode.runner
                .check_untracked(&mut guard, 0, &WriteControl::default()),
            Err(SkipReason::NoLongerAsConfirmed)
        );
    });
}

#[cfg(unix)]
#[test]
fn a_rename_or_copy_across_the_explorer_root_is_left_alone_and_names_no_outside_path() {
    if isolated("a_rename_or_copy_across_the_explorer_root_is_left_alone_and_names_no_outside_path")
    {
        return;
    }
    each_mode(|mode| {
        let text = "one\ntwo\nthree\nfour\nfive\n";
        let repository = mode.repository(
            "root",
            &[
                ("out/f", text),
                ("in/g", "g1\ng2\ng3\ng4\n"),
                ("in/own", "o\n"),
            ],
        );
        git_run(&repository, &["mv", "out/f", "in/f"]);
        fs::create_dir_all(repository.join("out")).unwrap();
        git_run(&repository, &["mv", "in/g", "out/g"]);
        write(&repository, "in/own", "staged\n");
        git_run(&repository, &["add", "-A"]);
        let before = records(&repository);
        assert!(before.contains(&"R  in/f".to_owned()) && before.contains(&"R  out/g".to_owned()));
        let inside = |rows: &[(&str, char)]| DiscardRequest {
            root: "in".into(),
            ..unstage(rows)
        };
        // The view of `in` lists them as an ordinary addition and deletion.
        assert_eq!(
            git_run(
                &repository,
                &["status", "--porcelain", "--untracked-files=all", "--", "in"]
            ),
            "A  in/f\nD  in/g\nM  in/own"
        );
        for rows in [&[("in/f", 'A')][..], &[("in/g", 'D')]] {
            left_alone(mode, &repository, &inside(rows), SkipReason::OutsideRoot);
        }
        assert!(!SkipReason::OutsideRoot.message().contains("out/"));
        let found = results(mode.run(
            &repository,
            &inside(&[("in/f", 'A'), ("in/g", 'D'), ("in/own", 'M')]),
        ));
        let crossing = PathOutcome::Skipped(SkipReason::OutsideRoot);
        assert_eq!(outcome_of(&found, "in/f"), crossing);
        assert_eq!(outcome_of(&found, "in/g"), crossing);
        assert_eq!(outcome_of(&found, "in/own"), PathOutcome::Done);
        assert!(records(&repository).contains(&"R  in/f".to_owned()));
        assert!(records(&repository).contains(&"R  out/g".to_owned()));

        // A copy from outside.
        let repository = mode.repository("copied", &[("out/o", text), ("in/x", "x\n")]);
        git_run(&repository, &["config", "status.renames", "copies"]);
        write(&repository, "in/c", text);
        write(&repository, "out/o", &format!("{text}six\n"));
        git_run(&repository, &["add", "-A"]);
        assert!(records(&repository).contains(&"C  in/c".to_owned()));
        let request = inside(&[("in/c", 'A')]);
        left_alone(mode, &repository, &request, SkipReason::OutsideRoot);
    });
}

#[cfg(unix)]
#[test]
fn a_target_outside_the_explorer_root_refuses_the_whole_request() {
    if isolated("a_target_outside_the_explorer_root_refuses_the_whole_request") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("root", &[("in/a", "a\n"), ("inside", "i\n")]);
        write(&repository, "in/a", "edited\n");
        write(&repository, "inside", "edited\n");
        let mut request = restore_rows(&repository, &["in/a", "inside"]);
        request.root = "in".into();
        match mode.run(&repository, &request) {
            DiscardOutcome::Invalid { reason } => assert!(!reason.contains("inside"), "{reason}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(read(&repository, "in/a"), "edited\n");
        git_run(&repository, &["add", "-A"]);
        for root in ["in", "elsewhere", ".."] {
            let mut request = unstage(&[("in/a", 'M'), ("inside", 'M')]);
            request.root = root.into();
            assert!(matches!(
                mode.run(&repository, &request),
                DiscardOutcome::Invalid { .. }
            ));
        }
        // The previous path of a rename counts too.
        let mut request = unstage_of(vec![moved("inside", "in/a", 'R')]);
        request.root = "in".into();
        assert!(matches!(
            mode.run(&repository, &request),
            DiscardOutcome::Invalid { .. }
        ));
        assert_eq!(records(&repository), ["M  in/a", "M  inside"]);
        assert_eq!(mode.writes(), 0);
    });
}

#[cfg(unix)]
#[test]
fn every_read_sees_the_whole_repository_from_a_root_in_a_subfolder() {
    if isolated("every_read_sees_the_whole_repository_from_a_root_in_a_subfolder") {
        return;
    }
    each_mode(|mode| {
        // The entry that blocks, and the name that collides, lie outside the
        // explorer root.
        let repository = mode.repository("sub", &[("in/a", "a\n"), ("plain", "p\n")]);
        stage_only(&repository, "100644", "IN", "file\n");
        git_run(&repository, &["commit", "-q", "-m", "fold"]);
        write(&repository, "in/a", "edited\n");
        let mut request = restore(&repository, &[("in/a", 'M')]);
        request.root = "in".into();
        left_alone(mode, &repository, &request, SkipReason::FoldedName);
    });
}

#[cfg(unix)]
#[test]
fn a_copy_unstages_only_its_new_path_and_a_changed_kind_is_skipped() {
    if isolated("a_copy_unstages_only_its_new_path_and_a_changed_kind_is_skipped") {
        return;
    }
    each_mode(|mode| {
        let text = "one\ntwo\nthree\nfour\nfive\n";
        let repository = mode.repository("copy", &[("o", text)]);
        git_run(&repository, &["config", "status.renames", "copies"]);
        write(&repository, "c", text);
        write(&repository, "o", &format!("{text}six\n"));
        git_run(&repository, &["add", "-A"]);
        assert_eq!(records(&repository), ["C  c", "o", "M  o"]);
        // Confirmed as a rename, it is a copy now.
        let request = unstage_of(vec![moved("o", "c", 'R')]);
        let staged = index(&repository);
        skipped(
            mode.run(&repository, &request),
            SkipReason::NoLongerAsConfirmed,
        );
        assert_eq!(index(&repository), staged);
        done(mode.run(&repository, &unstage_of(vec![moved("o", "c", COPY_LETTER)])));
        assert_eq!(records(&repository), ["M  o", "?? c"]);
        assert_eq!(read(&repository, "c"), text);

        // Confirmed as a copy, it is a rename now.
        let repository = mode.repository("rename", &[("o", text)]);
        git_run(&repository, &["mv", "o", "c"]);
        let staged = index(&repository);
        skipped(
            mode.run(&repository, &unstage_of(vec![moved("o", "c", COPY_LETTER)])),
            SkipReason::NoLongerAsConfirmed,
        );
        assert_eq!(index(&repository), staged);
    });
}

#[cfg(unix)]
#[test]
fn a_rename_or_deletion_whose_path_is_in_the_index_again_is_left_alone() {
    if isolated("a_rename_or_deletion_whose_path_is_in_the_index_again_is_left_alone") {
        return;
    }
    each_mode(|mode| {
        let text = "one\ntwo\nthree\nfour\n";
        // The previous path of a rename, intended to be added again.
        let repository = mode.repository("rename", &[("a", text), ("keep", "k\n")]);
        git_run(&repository, &["mv", "a", "b"]);
        write(&repository, "a", "new\n");
        git_run(&repository, &["add", "-N", "a"]);
        let listed = records(&repository);
        assert!(listed.contains(&"R  b".to_owned()), "{listed:?}");
        let request = unstage_of(vec![moved("a", "b", 'R')]);
        left_alone(mode, &repository, &request, SkipReason::OtherEntries);

        // The same, staged or in conflict: git would list it otherwise, so a
        // listing that still says rename is of another moment.
        for (number, stages) in [&["0"][..], &["2", "3"]].into_iter().enumerate() {
            let repository = mode.repository(&format!("again{number}"), &[("a", text)]);
            git_run(&repository, &["mv", "a", "b"]);
            let id = git_run(&repository, &["rev-parse", ":b"]);
            let info = mode.base.join(format!("info{number}"));
            let entries: String = stages
                .iter()
                .map(|stage| format!("100644 {id} {stage}\ta\n"))
                .collect();
            fs::write(&info, entries).unwrap();
            let output = Command::new("git")
                .arg("-C")
                .arg(&repository)
                .args(["update-index", "--index-info"])
                .stdin(fs::File::open(&info).unwrap())
                .output()
                .unwrap();
            assert!(output.status.success());
            let before = index(&repository);
            let listing = mode.with(
                &format!("again{number}-git"),
                "case \"$*\" in *' status '*) printf 'R  b\\0a\\0'; exit 0 ;; esac",
            );
            let request = unstage_of(vec![moved("a", "b", 'R')]);
            skipped(
                listing.write_discard(&repository, &request),
                SkipReason::OtherEntries,
            );
            assert_eq!(index(&repository), before);
        }

        // A staged deletion, intended to be added again.
        let repository = mode.repository("deletion", &[("f", "one\n")]);
        git_run(&repository, &["rm", "-q", "--cached", "f"]);
        git_run(&repository, &["add", "-N", "f"]);
        write(&repository, "f", "two\n");
        assert_eq!(records(&repository), ["DA f"]);
        let request = unstage(&[("f", 'D')]);
        left_alone(mode, &repository, &request, SkipReason::OtherEntries);
    });
}

#[cfg(unix)]
#[test]
fn a_skip_reaches_the_end_of_a_long_chain() {
    if isolated("a_skip_reaches_the_end_of_a_long_chain") {
        return;
    }
    each_mode(|mode| {
        // Rename `at` takes `n{at}/x` to `n{at+1}`, which lies above the
        // previous path of the next one.
        let count = 120;
        let names: Vec<(String, String)> = (0..count)
            .map(|at| {
                (
                    format!("n{at:03}/x"),
                    format!("content {at}\nline\nmore {at}\n"),
                )
            })
            .collect();
        let files: Vec<(&str, &str)> = names
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let build = |name: &str| {
            let repository = mode.repository(name, &files);
            for at in 0..count {
                fs::remove_dir_all(repository.join(format!("n{at:03}"))).unwrap();
            }
            for (at, (_, text)) in names.iter().enumerate() {
                write(&repository, &format!("n{:03}", at + 1), text);
            }
            git_run(&repository, &["add", "-A"]);
            repository
        };
        let rows: Vec<DiscardTarget> = (0..count)
            .map(|at| moved(&format!("n{at:03}/x"), &format!("n{:03}", at + 1), 'R'))
            .collect();
        // All confirmed: all undone.
        let repository = build("all");
        done(mode.run(&repository, &unstage_of(rows.clone())));
        // The last link is not confirmed: nothing of the chain is undone.
        let repository = build("cut");
        let mut cut = rows;
        cut.pop();
        left_alone(
            mode,
            &repository,
            &unstage_of(cut),
            SkipReason::OtherEntries,
        );
    });
}

#[cfg(unix)]
#[test]
fn flagged_entries_are_left_alone_by_both_steps() {
    if isolated("flagged_entries_are_left_alone_by_both_steps") {
        return;
    }
    each_mode(|mode| {
        for flag in ["--assume-unchanged", "--skip-worktree"] {
            let repository = mode.repository(flag, &[("f", "one\n"), ("g", "g\n")]);
            write(&repository, "f", "two\n");
            git_run(&repository, &["add", "f"]);
            git_run(&repository, &["update-index", flag, "f", "g"]);
            write(&repository, "f", "three\n");
            write(&repository, "g", "edited\n");
            assert_eq!(records(&repository), ["M  f"]);
            let request = unstage(&[("f", 'M')]);
            left_alone(mode, &repository, &request, SkipReason::Flagged);
            for path in ["f", "g"] {
                let request = restore(&repository, &[(path, 'M')]);
                left_alone(mode, &repository, &request, SkipReason::Flagged);
            }
            // One that status lists although it is flagged: git answers as if
            // it were not.
            let listing = mode.with(
                &format!("listing{flag}"),
                "case \"$*\" in *' status '*) printf ' M g\\0'; exit 0 ;; esac",
            );
            skipped(
                listing.write_discard(&repository, &restore(&repository, &[("g", 'M')])),
                SkipReason::Flagged,
            );
            assert_eq!(read(&repository, "g"), "edited\n");
        }
    });
}

// --- B2.3: objects and transports --------------------------------------------------------

/// Remove the loose object `id`.
#[cfg(unix)]
fn remove_object(repository: &Path, id: &str) {
    let objects = repository.join(".git/objects");
    fs::remove_file(objects.join(&id[..2]).join(&id[2..])).unwrap();
}

/// Cut the loose object `id` in half: its header can still be read.
#[cfg(unix)]
fn truncate_object(repository: &Path, id: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = repository
        .join(".git/objects")
        .join(&id[..2])
        .join(&id[2..]);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
}

/// Text that does not compress away, so half of its object holds a header.
#[cfg(unix)]
fn incompressible(length: usize) -> String {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            char::from(b'a' + u8::try_from(state % 26).unwrap())
        })
        .collect()
}

#[cfg(unix)]
#[test]
fn a_restore_whose_content_is_missing_is_left_alone_and_the_others_are_restored() {
    if isolated("a_restore_whose_content_is_missing_is_left_alone_and_the_others_are_restored") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("missing", &[("a", "a\n"), ("b", "b\n"), ("c", "c\n")]);
        for name in ["a", "b", "c"] {
            write(&repository, name, "edited\n");
        }
        remove_object(&repository, &git_run(&repository, &["rev-parse", ":b"]));
        // Staged ids that name a tree and a commit.
        for (path, revision) in [("tree", "HEAD^{tree}"), ("commit", "HEAD")] {
            let id = git_run(&repository, &["rev-parse", revision]);
            let entry = format!("100644,{id},{path}");
            git_run(
                &repository,
                &["update-index", "--add", "--cacheinfo", &entry],
            );
            write(&repository, path, "edited\n");
        }
        let request = restore(&repository, &[("b", 'M'), ("tree", 'M'), ("commit", 'M')]);
        left_alone(mode, &repository, &request, SkipReason::MissingContent);
        let mut rows = request.targets;
        rows.extend(restore_rows(&repository, &["a", "c"]).targets);
        let found = results(mode.run(
            &repository,
            &DiscardRequest {
                targets: rows,
                kind: DiscardKind::Restore,
                root: PathBuf::new(),
            },
        ));
        for path in ["a", "c"] {
            assert_eq!(outcome_of(&found, path), PathOutcome::Done);
        }
        for path in ["b", "tree", "commit"] {
            assert_eq!(read(&repository, path), "edited\n");
        }
    });
}

#[cfg(unix)]
#[test]
fn a_staged_id_that_is_not_an_object_id_never_reaches_git() {
    if isolated("a_staged_id_that_is_not_an_object_id_never_reaches_git") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("id", &[("a", "a\n"), ("b", "b\n")]);
        for name in ["a", "b"] {
            write(&repository, name, "edited\n");
        }
        let id = git_run(&repository, &["rev-parse", ":a"]);
        for (number, bad) in ["0123", "HEAD", &format!("{id}0"), &id.to_uppercase()]
            .into_iter()
            .enumerate()
        {
            let asked_log = mode.base.join(format!("asked{number}"));
            let runner = mode.with(
                &format!("ids{number}"),
                &format!(
                    "case \"$*\" in *' ls-files '*) git \"$@\" | tr '\\0' '\\n' | sed 's/{id}/{bad}/' | tr '\\n' '\\0'; exit 0 ;; *'cat-file --batch-check') cat > '{log}'; git \"$@\" < '{log}'; exit $? ;; esac",
                    log = asked_log.display()
                ),
            );
            skipped(
                runner.write_discard(&repository, &restore(&repository, &[("a", 'M')])),
                SkipReason::UnknownContent,
            );
            let found =
                results(runner.write_discard(&repository, &restore_rows(&repository, &["a", "b"])));
            assert_eq!(
                outcome_of(&found, "a"),
                PathOutcome::Skipped(SkipReason::UnknownContent)
            );
            assert_eq!(outcome_of(&found, "b"), PathOutcome::Done);
            assert!(!fs::read_to_string(&asked_log).unwrap().contains(bad));
            assert_eq!(read(&repository, "a"), "edited\n");
            write(&repository, "b", "edited\n");
        }
    });
}

#[cfg(unix)]
#[test]
fn only_paths_git_answered_for_are_restored() {
    if isolated("only_paths_git_answered_for_are_restored") {
        return;
    }
    each_mode(|mode| {
        let names = ["a", "b", "c"];
        let answer = "answers=$(git \"$@\")";
        let other_id = "1111111111111111111111111111111111111111";
        for (number, (cut, first_done)) in [
            // Cut after the first line, within the second, with another id, a
            // malformed line and a failure after the first answer.
            (format!("{answer}; printf '%s\\n' \"$answers\" | head -n 1; exit 0"), true),
            (format!("{answer}; printf '%s\\n' \"$answers\" | head -c 60; exit 0"), true),
            (format!("{answer}; printf '%s\\n' \"$answers\" | sed '2s/^[0-9a-f]*/{other_id}/'; exit 0"), true),
            (format!("{answer}; printf '%s\\n' \"$answers\" | sed '2s/.*/nonsense/'; exit 0"), true),
            (format!("{answer}; printf '%s\\n' \"$answers\" | sed '2s/blob/blob blob/'; exit 0"), true),
            (format!("{answer}; printf '%s\\n' \"$answers\" | head -n 1; echo 'fatal: gone' >&2; exit 128"), true),
            ("exit 128".to_owned(), false),
            ("exit 0".to_owned(), false),
        ]
        .into_iter()
        .enumerate()
        {
            let repository = mode.repository(
                &format!("r{number}"),
                &[("a", "a\n"), ("b", "b\n"), ("c", "c\n")],
            );
            for name in names {
                write(&repository, name, "edited\n");
            }
            let runner = mode.with(
                &format!("answers{number}"),
                &format!("case \"$*\" in *'cat-file --batch-check') {cut} ;; esac"),
            );
            let found = results(runner.write_discard(&repository, &restore_rows(&repository, &names)));
            let unanswered = PathOutcome::Skipped(SkipReason::UnknownContent);
            let first = if first_done { PathOutcome::Done } else { unanswered };
            assert_eq!(outcome_of(&found, "a"), first, "{cut}");
            assert_eq!(outcome_of(&found, "b"), unanswered, "{cut}");
            assert_eq!(outcome_of(&found, "c"), unanswered, "{cut}");
            assert_eq!(read(&repository, "a"), if first_done { "a\n" } else { "edited\n" });
            assert_eq!(read(&repository, "b"), "edited\n");
            assert_eq!(read(&repository, "c"), "edited\n");
        }
    });
}

#[cfg(unix)]
#[test]
fn a_submodule_an_intended_addition_a_conflict_and_an_absent_entry_are_never_restored() {
    if isolated(
        "a_submodule_an_intended_addition_a_conflict_and_an_absent_entry_are_never_restored",
    ) {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("special", &[("plain", "p\n"), ("empty", "")]);
        let inner = repository.join("sub");
        fs::create_dir(&inner).unwrap();
        git_run(&inner, &["init", "-q", "-b", "main"]);
        write(&inner, "k", "k\n");
        git_run(&inner, &["add", "-A"]);
        git_run(&inner, &["commit", "-q", "-m", "k"]);
        git_run(&repository, &["add", "sub"]);
        git_run(&repository, &["commit", "-q", "-m", "sub"]);
        write(&inner, "k", "k2\n");
        git_run(&inner, &["commit", "-q", "-am", "k2"]);
        git_run(&repository, &["config", "submodule.recurse", "true"]);
        assert_eq!(records(&repository), [" M sub"]);
        let request = restore(&repository, &[("sub", 'M')]);
        left_alone(mode, &repository, &request, SkipReason::Submodule);

        // Intended additions: on disk, and gone from it.
        write(&repository, "here", "content\n");
        write(&repository, "gone", "content\n");
        git_run(&repository, &["add", "-N", "here", "gone"]);
        fs::remove_file(repository.join("gone")).unwrap();
        assert!(records(&repository).contains(&" A here".to_owned()));
        assert!(records(&repository).contains(&" D gone".to_owned()));
        let request = restore_rows(&repository, &["here", "gone"]);
        left_alone(mode, &repository, &request, SkipReason::IntentToAdd);
        assert!(!repository.join("gone").exists());

        // Intended over a committed file: the index holds the empty
        // placeholder, so a restore would empty the file.
        let over = mode.repository("over", &[("f", "one\n")]);
        git_run(&over, &["rm", "-q", "--cached", "f"]);
        git_run(&over, &["add", "-N", "f"]);
        write(&over, "f", "two\n");
        assert_eq!(records(&over), ["DA f"]);
        let request = restore(&over, &[("f", 'A')]);
        left_alone(mode, &over, &request, SkipReason::IntentToAdd);
        fs::remove_file(over.join("f")).unwrap();
        assert_eq!(records(&over), ["DD f"]);
        let request = restore(&over, &[("f", 'D')]);
        left_alone(mode, &over, &request, SkipReason::IntentToAdd);

        // A committed empty file that is gone is restored.
        fs::remove_file(repository.join("empty")).unwrap();
        done(mode.run(&repository, &restore_rows(&repository, &["empty"])));
        assert_eq!(read(&repository, "empty"), "");

        // So is a staged one in a repository with no commit; an intended one
        // is not.
        let unborn = mode.base.join("unborn");
        fs::create_dir(&unborn).unwrap();
        git_run(&unborn, &["init", "-q", "-b", "main"]);
        for name in ["empty", "intended"] {
            write(&unborn, name, "");
        }
        git_run(&unborn, &["add", "empty"]);
        git_run(&unborn, &["add", "-N", "intended"]);
        fs::remove_file(unborn.join("empty")).unwrap();
        fs::remove_file(unborn.join("intended")).unwrap();
        let found = results(mode.run(&unborn, &restore_rows(&unborn, &["empty", "intended"])));
        assert_eq!(outcome_of(&found, "empty"), PathOutcome::Done);
        assert_eq!(
            outcome_of(&found, "intended"),
            PathOutcome::Skipped(SkipReason::IntentToAdd)
        );
        assert_eq!(read(&unborn, "empty"), "");
        assert!(!unborn.join("intended").exists());

        // An entry that left the index between the two reads.
        write(&repository, "plain", "edited\n");
        let absent = mode.with(
            "absent",
            "case \"$*\" in *' ls-files '*) git \"$@\" | tr '\\0' '\\n' | grep -v plain | tr '\\n' '\\0'; exit 0 ;; esac",
        );
        skipped(
            absent.write_discard(&repository, &restore_rows(&repository, &["plain"])),
            SkipReason::NotInIndex,
        );
        // One that became a conflict.
        let conflict = mode.with(
            "conflict",
            "case \"$*\" in *' ls-files '*) git \"$@\" | tr '\\0' '\\n' | sed '/plain/s/^H\\(.*\\) 0/M\\1 1/' | tr '\\n' '\\0'; exit 0 ;; esac",
        );
        skipped(
            conflict.write_discard(&repository, &restore_rows(&repository, &["plain"])),
            SkipReason::Unmerged,
        );
        assert_eq!(read(&repository, "plain"), "edited\n");
    });
}

#[cfg(unix)]
#[test]
fn an_empty_file_whose_commit_cannot_be_asked_or_answers_something_else_is_left_alone() {
    if isolated(
        "an_empty_file_whose_commit_cannot_be_asked_or_answers_something_else_is_left_alone",
    ) {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("empty", &[("line\nbreak", ""), ("tree/f", "f\n")]);
        fs::remove_file(repository.join("line\nbreak")).unwrap();
        let request = restore_rows(&repository, &["line\nbreak"]);
        left_alone(mode, &repository, &request, SkipReason::UnknownContent);

        // Staged as an empty file where the last commit has a folder.
        git_run(&repository, &["rm", "-rq", "--cached", "tree"]);
        fs::remove_dir_all(repository.join("tree")).unwrap();
        write(&repository, "tree", "");
        git_run(&repository, &["add", "tree"]);
        fs::remove_file(repository.join("tree")).unwrap();
        let request = restore_rows(&repository, &["tree"]);
        left_alone(mode, &repository, &request, SkipReason::UnknownContent);

        // An answer about another name.
        let repository = mode.repository("name", &[("e", ""), ("HEAD:x", "x\n")]);
        fs::remove_file(repository.join("e")).unwrap();
        let other = mode.with(
            "other",
            "case \"$*\" in *'cat-file --batch-check') git \"$@\" | sed 's/^HEAD:e/HEAD:other/; s/^\\([0-9a-f]*\\) blob 0$/&/'; exit 0 ;; esac",
        );
        // `e` is committed, so git answers with its object: make it missing.
        git_run(&repository, &["rm", "-q", "--cached", "e"]);
        write(&repository, "e", "");
        git_run(&repository, &["add", "-N", "e"]);
        fs::remove_file(repository.join("e")).unwrap();
        git_run(&repository, &["commit", "-q", "--allow-empty", "-m", "x"]);
        let rows = restore(&repository, &[("e", 'D')]);
        let before = snapshot(&repository);
        for (_, outcome) in results(other.write_discard(&repository, &rows)) {
            assert!(matches!(outcome, PathOutcome::Skipped(_)), "{outcome:?}");
        }
        assert_eq!(snapshot(&repository), before);
    });
}

/// Put `path` in the index, also one that git refuses to add.
#[cfg(unix)]
fn forge_entry(repository: &Path, path: &str) {
    // A name of the same length in the same place of the order.
    let stand_in: String = path
        .split('/')
        .map(|name| {
            if name.eq_ignore_ascii_case(".git") {
                ".gxt"
            } else {
                name
            }
        })
        .collect::<Vec<_>>()
        .join("/");
    git_run(repository, &["config", "core.protectNTFS", "false"]);
    git_run(repository, &["config", "core.protectHFS", "false"]);
    stage_only(repository, "100755", &stand_in, "forged\n");
    let file = repository.join(".git/index");
    let bytes = fs::read(&file).unwrap();
    let mut body = bytes[..bytes.len() - 20].to_vec();
    let (from, to) = (stand_in.as_bytes(), path.as_bytes());
    let at = body
        .windows(from.len())
        .position(|window| window == from)
        .unwrap();
    body[at..at + from.len()].copy_from_slice(to);
    // Without a checksum: git accepts an all-zero one (`index.skipHash`).
    body.extend_from_slice(&[0; 20]);
    fs::write(&file, body).unwrap();
}

#[cfg(unix)]
#[test]
fn entries_inside_git_s_own_folder_are_never_restored() {
    if isolated("entries_inside_git_s_own_folder_are_never_restored") {
        return;
    }
    each_mode(|mode| {
        for (number, path) in [
            ".git/hooks/post-checkout",
            ".git/info/new/x",
            "sub/.GIT/config",
            "sub/.git",
            ".git./x",
            ".git /x",
            "sub/.git . ./x",
            "git~1/x",
            "sub/GIT~2/x",
            ".git::$INDEX_ALLOCATION/x",
            "sub/.GIT:stream",
            ".g\u{200c}it/x",
            "sub/.\u{feff}Git\u{206f}/x",
            "sub/.git\\config",
        ]
        .into_iter()
        .enumerate()
        {
            let repository = mode.repository(
                &format!("r{number}"),
                &[("plain", "p\n"), ("sub/other", "o\n")],
            );
            forge_entry(&repository, path);
            write(&repository, "plain", "edited\n");
            let listed = records(&repository);
            let row = listed
                .iter()
                .find(|record| record.get(3..) == Some(path))
                .unwrap_or_else(|| panic!("{path} is not listed: {listed:?}"));
            assert!(row.starts_with("AD"), "{row}");
            let git_folder = snapshot(&repository.join(".git"));
            let request = restore(&repository, &[(path, 'D')]);
            left_alone(mode, &repository, &request, SkipReason::GitFolder);
            let request = restore(&repository, &[(path, 'D'), ("plain", 'M')]);
            let found = results(mode.run(&repository, &request));
            assert_eq!(
                outcome_of(&found, path),
                PathOutcome::Skipped(SkipReason::GitFolder),
                "{path}"
            );
            assert_eq!(outcome_of(&found, "plain"), PathOutcome::Done);
            assert_eq!(read(&repository, "plain"), "p\n");
            // Nothing was created: not in git's folder and not beside it.
            let mut now = snapshot(&repository.join(".git"));
            now.remove(&repository.join(".git/index"));
            let mut before = git_folder;
            before.remove(&repository.join(".git/index"));
            assert_eq!(now, before, "{path}");
            assert_eq!(fs::read_dir(repository.join("sub")).unwrap().count(), 1);
            assert_eq!(fs::read_dir(&repository).unwrap().count(), 3, "{path}");
        }
        // Git refuses to put such a path back, and with it every other of the
        // same process, so it is left alone in an unstage too.
        let repository = mode.repository("unstage", &[("plain", "p\n")]);
        forge_entry(&repository, "git~1/x");
        forge_entry(&repository, ".git/y");
        write(&repository, "plain", "staged\n");
        git_run(&repository, &["add", "plain"]);
        let found = results(mode.run(
            &repository,
            &unstage(&[("git~1/x", 'A'), (".git/y", 'A'), ("plain", 'M')]),
        ));
        for path in ["git~1/x", ".git/y"] {
            assert_eq!(
                outcome_of(&found, path),
                PathOutcome::Skipped(SkipReason::GitFolder)
            );
        }
        assert_eq!(outcome_of(&found, "plain"), PathOutcome::Done);
        let committed = mode.repository("committed", &[("plain", "p\n")]);
        forge_entry(&committed, "git~1/x");
        git_run(&committed, &["commit", "-q", "-m", "short"]);
        git_run(&committed, &["rm", "-q", "--cached", "git~1/x"]);
        write(&committed, "plain", "staged\n");
        git_run(&committed, &["add", "plain"]);
        let found = results(mode.run(&committed, &unstage(&[("git~1/x", 'D'), ("plain", 'M')])));
        assert_eq!(
            outcome_of(&found, "git~1/x"),
            PathOutcome::Skipped(SkipReason::GitFolder)
        );
        assert_eq!(outcome_of(&found, "plain"), PathOutcome::Done);

        // Names that only look like it are ordinary.
        let ordinary = [
            ".github/x",
            ".gitignore",
            ".gits",
            "x.git/y",
            "agit~1",
            "git~x",
        ];
        let files: Vec<(&str, &str)> = ordinary.iter().map(|name| (*name, "b\n")).collect();
        let repository = mode.repository("ordinary", &files);
        for name in ordinary {
            write(&repository, name, "edited\n");
        }
        done(mode.run(&repository, &restore_rows(&repository, &ordinary)));
        assert_eq!(status(&repository), "");
    });
}

/// Names that Windows reads differently, as a file and as a folder.
#[cfg(unix)]
const MISREAD: &[&str] = &[
    "dot.",
    "space ",
    "a:stream",
    "back\\slash",
    "NUL",
    "con.txt",
    "COM1",
    "lpt9.x",
    "folder./f",
    "folder /f",
    "x:y/f",
    "aux/f",
];

#[cfg(unix)]
#[test]
fn names_that_windows_reads_differently_are_left_alone_there() {
    if isolated("names_that_windows_reads_differently_are_left_alone_there") {
        return;
    }
    each_mode(|mode| {
        let windows = mode.runner.clone().with_windows_names();
        assert!(points_to_the_terminal(SkipReason::MisreadName));
        let files: Vec<(&str, &str)> = MISREAD
            .iter()
            .map(|name| (*name, "base\n"))
            .chain([("dot", "other\n"), ("plain", "p\n")])
            .collect();
        let repository = mode.repository("names", &files);
        for name in MISREAD.iter().chain(&["plain"]) {
            write(&repository, name, "edited\n");
        }
        for name in MISREAD {
            let (disk, staged) = (snapshot(&repository), index(&repository));
            skipped(
                windows.write_discard(&repository, &restore_rows(&repository, &[name])),
                SkipReason::MisreadName,
            );
            assert_eq!((snapshot(&repository), index(&repository)), (disk, staged));
        }
        let mut all = MISREAD.to_vec();
        all.push("plain");
        let found = results(windows.write_discard(&repository, &restore_rows(&repository, &all)));
        for name in MISREAD {
            assert_eq!(
                outcome_of(&found, name),
                PathOutcome::Skipped(SkipReason::MisreadName)
            );
        }
        assert_eq!(outcome_of(&found, "plain"), PathOutcome::Done);

        // Unstaged.
        write(&repository, "plain", "staged\n");
        git_run(&repository, &["add", "-A"]);
        let rows: Vec<(&str, char)> = all.iter().map(|name| (*name, 'M')).collect();
        let found = results(windows.write_discard(&repository, &unstage(&rows)));
        for name in MISREAD {
            assert_eq!(
                outcome_of(&found, name),
                PathOutcome::Skipped(SkipReason::MisreadName)
            );
        }
        assert_eq!(outcome_of(&found, "plain"), PathOutcome::Done);
        assert_eq!(
            records(&repository)
                .iter()
                .filter(|record| record.starts_with("M "))
                .count(),
            MISREAD.len()
        );
        // Either path of a rename counts.
        let renamed = mode.repository("renamed", &[("dot.", "one\ntwo\nthree\n")]);
        git_run(&renamed, &["mv", "dot.", "fine"]);
        skipped(
            windows.write_discard(&renamed, &unstage_of(vec![moved("dot.", "fine", 'R')])),
            SkipReason::MisreadName,
        );
        assert_eq!(records(&renamed), ["R  fine", "dot."]);

        // Untracked.
        let repository = mode.repository("untracked", &[("t", "t\n")]);
        for name in MISREAD {
            write(&repository, name, "u\n");
        }
        let mut guard = untracked(&windows, &repository, MISREAD);
        for (at, name) in MISREAD.iter().enumerate() {
            assert_eq!(
                windows.check_untracked(&mut guard, at, &WriteControl::default()),
                Err(SkipReason::MisreadName),
                "{name}"
            );
        }

        // Elsewhere they are ordinary names.
        let repository = mode.repository("ordinary", &files);
        for name in MISREAD {
            write(&repository, name, "edited\n");
        }
        done(mode.run(&repository, &restore_rows(&repository, MISREAD)));
        assert_eq!(status(&repository), "");
    });
}

#[cfg(unix)]
#[test]
fn every_discard_process_protects_names_of_other_filesystems() {
    if isolated("every_discard_process_protects_names_of_other_filesystems") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("protect", &[("a", "a\n"), ("b", "b\n")]);
        for key in ["core.protectNTFS", "core.protectHFS"] {
            git_run(&repository, &["config", key, "false"]);
        }
        write(&repository, "a", "edited\n");
        write(&repository, "b", "staged\n");
        git_run(&repository, &["add", "b"]);
        write(&repository, "u", "u\n");
        done(mode.run(&repository, &restore_rows(&repository, &["a"])));
        done(mode.run(&repository, &unstage(&[("b", 'M')])));
        let mut guard = untracked(&mode.runner, &repository, &["u"]);
        mode.runner
            .check_untracked(&mut guard, 0, &WriteControl::default())
            .unwrap();
        let log = fs::read_to_string(&mode.log).unwrap();
        assert!(log.lines().count() > 10);
        for line in log.lines() {
            for setting in ["-c core.protectNTFS=true", "-c core.protectHFS=true"] {
                assert!(line.contains(setting), "{setting}: {line}");
            }
        }
        for line in log.lines().filter(|line| line.contains(" restore --")) {
            assert!(line.contains("-c core.precomposeunicode=false"), "{line}");
        }
    });
}

#[cfg(unix)]
#[test]
fn names_are_not_composed_for_git() {
    if isolated("names_are_not_composed_for_git") {
        return;
    }
    each_mode(|mode| {
        let names = ["caf\u{e9}", "cafe\u{301}"];
        for name in names {
            fs::write(mode.base.join(name), name).unwrap();
        }
        let kept = names.iter().all(|name| read(&mode.base, name) == **name);
        if !kept {
            eprintln!("SKIPPED: this filesystem keeps one of the two names");
            return;
        }
        let repository = mode.repository("both", &[(names[0], "c\n"), (names[1], "d\n")]);
        git_run(&repository, &["config", "core.precomposeunicode", "true"]);
        for name in names {
            write(&repository, name, "edited\n");
        }
        done(mode.run(&repository, &restore_rows(&repository, &[names[1]])));
        assert_eq!(read(&repository, names[1]), "d\n");
        assert_eq!(read(&repository, names[0]), "edited\n");
    });
}

/// Remove every object of one of `kinds`, as in a partial clone that never
/// fetched them. Not a real clone: before git 2.34 writing its index fetches
/// them again.
#[cfg(unix)]
fn remove_objects(repository: &Path, kinds: &[&str]) {
    let listed = git_run(
        repository,
        &["cat-file", "--batch-check", "--batch-all-objects"],
    );
    for line in listed.lines() {
        let mut fields = line.split(' ');
        let (id, kind) = (fields.next().unwrap(), fields.next().unwrap());
        if kinds.contains(&kind) {
            remove_object(repository, id);
        }
    }
}

/// A partial clone whose committed file contents are all missing, with `config`
/// applied, and a helper program for the transport it names, whose marker is
/// returned.
#[cfg(unix)]
fn partial_clone(mode: &Mode, name: &str, empty_transport: bool) -> (PathBuf, PathBuf, PathBuf) {
    let repository = mode.base.join(name);
    fs::create_dir(&repository).unwrap();
    git_run(&repository, &["init", "-q", "-b", "main"]);
    for file in ["f", "g", "h"] {
        write(&repository, file, &format!("{file}\n"));
    }
    git_run(&repository, &["add", "-A"]);
    git_run(&repository, &["commit", "-q", "-m", "c"]);
    remove_objects(&repository, &["blob"]);
    for file in ["f", "g", "h"] {
        write(&repository, file, "edited\n");
    }
    // `h` has its content locally and a staged change.
    git_run(&repository, &["add", "h"]);
    write(&repository, "h", "again\n");
    let bin = mode.base.join(format!("{name}-bin"));
    fs::create_dir(&bin).unwrap();
    let marker = bin.join("marker");
    let helper = if empty_transport {
        "git-remote-"
    } else {
        "git-remote-evil"
    };
    script(
        &bin,
        helper,
        &format!("#!/bin/sh\necho ran >> '{}'\nexit 1\n", marker.display()),
    );
    for (key, value) in [
        ("core.repositoryformatversion", "1"),
        ("extensions.partialClone", "origin"),
        ("remote.origin.promisor", "true"),
        ("remote.origin.partialclonefilter", "blob:none"),
        ("remote.origin.url", "x"),
    ] {
        git_run(&repository, &["config", key, value]);
    }
    if empty_transport {
        fs::write(
            repository.join(".git/config"),
            format!(
                "{}\n[remote \"origin\"]\n\tvcs =\n[protocol \"\"]\n\tallow = always\n",
                fs::read_to_string(repository.join(".git/config")).unwrap()
            ),
        )
        .unwrap();
    } else {
        git_run(&repository, &["config", "remote.origin.vcs", "evil"]);
        git_run(&repository, &["config", "protocol.evil.allow", "always"]);
    }
    (repository, bin, marker)
}

#[cfg(unix)]
#[test]
fn transports_never_run_for_a_discard_even_when_the_repository_allows_them() {
    if isolated("transports_never_run_for_a_discard_even_when_the_repository_allows_them") {
        return;
    }
    each_mode(|mode| {
        for (name, empty) in [("evil", false), ("empty", true)] {
            let (repository, bin, marker) = partial_clone(mode, name, empty);
            let path = format!("export PATH='{}':\"$PATH\"", bin.display());
            let values = mode.base.join(format!("{name}-values"));
            // A git that ignores `GIT_NO_LAZY_FETCH`, as one before 2.45 does.
            let old = mode.with(
                &format!("old-{name}"),
                &format!(
                    "{path}\nunset GIT_NO_LAZY_FETCH\nprintf '%s\\n' \"$GIT_ALLOW_PROTOCOL\" >> '{}'",
                    values.display()
                ),
            );
            // Control: the same git without the allowlist runs the helper.
            let control = script(
                &mode.base,
                &format!("control-{name}"),
                &format!("#!/bin/sh\n{path}\nexec git \"$@\"\n"),
            );
            let id = git_run(&repository, &["ls-files", "-s", "f"])
                .split(' ')
                .nth(1)
                .unwrap()
                .to_owned();
            let ran = |allowed: Option<&str>| {
                let mut command = Command::new(&control);
                command
                    .arg("-C")
                    .arg(&repository)
                    .args(["-c", "protocol.allow=never", "cat-file", "-e", &id])
                    .env_remove("GIT_ALLOW_PROTOCOL");
                if let Some(value) = allowed {
                    command.env("GIT_ALLOW_PROTOCOL", value);
                }
                let _ = command.output().unwrap();
                let ran = marker.exists();
                let _ = fs::remove_file(&marker);
                ran
            };
            assert!(ran(None), "control: {name} runs its helper");
            assert_eq!(ran(Some("")), empty, "control: an empty value");

            let before = read(&repository, "f");
            let found = results(
                old.write_discard(&repository, &restore_rows(&repository, &["f", "g", "h"])),
            );
            for path in ["f", "g"] {
                assert!(
                    matches!(
                        outcome_of(&found, path),
                        PathOutcome::Skipped(
                            SkipReason::MissingContent | SkipReason::UnknownContent
                        )
                    ),
                    "{found:?}"
                );
            }
            assert_eq!(read(&repository, "f"), before);
            // The unstage needs the missing content of `h` only to refresh.
            let _ = old.write_discard(&repository, &unstage(&[("h", 'M')]));
            assert!(!read(&repository, "h").is_empty());
            assert!(!marker.exists(), "a transport ran for {name}");
            let values = fs::read_to_string(&values).unwrap();
            assert!(values.lines().count() >= 10, "{values}");
            for value in values.lines() {
                assert!(
                    value.len() >= 32 && value.bytes().all(|byte| byte.is_ascii_alphanumeric()),
                    "{value:?}"
                );
            }
        }
        // Restored where the content is local: the rest of the partial clone
        // does not stop it.
        let (repository, _, marker) = partial_clone(mode, "local", false);
        let found = results(mode.run(&repository, &restore_rows(&repository, &["f", "h"])));
        assert_eq!(
            outcome_of(&found, "f"),
            PathOutcome::Skipped(SkipReason::MissingContent)
        );
        assert_eq!(outcome_of(&found, "h"), PathOutcome::Done);
        assert_eq!(read(&repository, "h"), "edited\n");
        assert!(!marker.exists());
    });
}

#[cfg(unix)]
#[test]
fn the_allowed_transport_name_is_random_and_new_at_each_start() {
    use isolated_home::bounded_child::BoundedOutput as _;

    if isolated("the_allowed_transport_name_is_random_and_new_at_each_start") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let start = |number: u32| {
        let log = base.join(format!("start{number}"));
        let git = script(
            &base,
            &format!("git{number}"),
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$GIT_ALLOW_PROTOCOL\" >> '{}'\nexec git \"$@\"\n",
                log.display()
            ),
        );
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "child_reads_a_status", "--nocapture"])
            .env("MADE_DISCARD_STATUS", &repository)
            .env("MADE_DISCARD_GIT", &git)
            // Nothing inherited is kept.
            .env("GIT_ALLOW_PROTOCOL", "evil:file")
            .bounded_output(None);
        assert!(output.status.success());
        let values: std::collections::BTreeSet<String> = fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(values.len(), 1, "{values:?}");
        values.into_iter().next().unwrap()
    };
    let (first, second) = (start(1), start(2));
    assert_ne!(first, second);
    for value in [first, second] {
        // 128 bits take at least 22 letters and digits.
        assert!(value.len() >= 22, "{value}");
        assert!(value.bytes().all(|byte| byte.is_ascii_alphanumeric()));
    }
}

#[test]
fn child_reads_a_status() {
    let Some(repository) = std::env::var_os("MADE_DISCARD_STATUS") else {
        return;
    };
    isolated_home::private_home::require();
    let runner = with_limits(
        std::env::var_os("MADE_DISCARD_GIT").unwrap(),
        GitLimits::BOUNDED,
    );
    let read = runner.read_status(Path::new(&repository), Some(Path::new(&repository)));
    assert!(matches!(read, made_remote::git::GitStatusRead::Ready(_)));
}

// --- B2.4: lists and results ------------------------------------------------------------

#[cfg(unix)]
#[test]
fn the_list_is_complete_private_and_nameless_before_the_writing_git_starts() {
    if isolated("the_list_is_complete_private_and_nameless_before_the_writing_git_starts") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let mode = Mode::new(&base, "stdin");
    let repository = mode.repository("list", &[("abc", "1\n"), ("ab/x", "2\n"), ("z z", "3\n")]);
    for path in ["abc", "ab/x", "z z"] {
        write(&repository, path, "edited\n");
    }
    let seen = base.join("seen");
    let runner = mode.with(
        "recording",
        &format!(
            "case \"$*\" in *' restore --worktree'*) ls -A '{lists}' > '{seen}.names'; {{ stat -L -c %a /proc/self/fd/0 2>/dev/null || stat -f %Lp; }} > '{seen}.mode'; cat > '{seen}'; git \"$@\" < '{seen}'; exit $? ;; esac",
            lists = mode.lists.display(),
            seen = seen.display()
        ),
    );
    done(runner.write_discard(&repository, &restore_rows(&repository, &["abc", "z z"])));
    assert_eq!(fs::read(&seen).unwrap(), b"abc\0z z\0");
    assert_eq!(fs::read_to_string(base.join("seen.names")).unwrap(), "");
    assert_eq!(
        fs::read_to_string(base.join("seen.mode")).unwrap().trim(),
        "600"
    );
    assert_eq!(read(&repository, "ab/x"), "edited\n");
    {
        use std::os::unix::fs::PermissionsExt;
        let lists = fs::metadata(&mode.lists).unwrap();
        assert_eq!(lists.permissions().mode() & 0o777, 0o700);
    }
    // Never in the workspace.
    assert!(!mode.lists.starts_with(&repository));
    assert_eq!(fs::read_dir(&mode.lists).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_list_that_cannot_be_written_refuses_with_nothing_written() {
    if isolated("a_list_that_cannot_be_written_refuses_with_nothing_written") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let mode = Mode::new(&base, "stdin");
    let repository = mode.repository("list", &[("abc", "1\n"), ("ab/x", "2\n")]);
    write(&repository, "abc", "edited\n");
    write(&repository, "ab/x", "staged\n");
    git_run(&repository, &["add", "ab/x"]);
    let blocked = base.join("not-a-folder");
    fs::write(&blocked, "").unwrap();
    let runner = mode.runner.clone().with_list_directory(&blocked);
    let before = (snapshot(&repository), index(&repository));
    for request in [
        restore_rows(&repository, &["abc"]),
        unstage(&[("ab/x", 'M')]),
    ] {
        let message = refused_message(runner.write_discard(&repository, &request));
        assert!(message.contains("list"), "{message}");
    }
    assert_eq!((snapshot(&repository), index(&repository)), before);
    assert_eq!(mode.writes(), 0);
}

#[cfg(unix)]
#[test]
fn a_list_that_a_crash_left_is_removed_at_the_next_start() {
    if isolated("a_list_that_a_crash_left_is_removed_at_the_next_start") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let lists = temp.path().join("lists");
    made_platform::ensure_private_directory(&lists).unwrap();
    let left = lists.join(format!("made-input-{}", "0a".repeat(16)));
    fs::write(&left, "ab").unwrap();
    fs::write(lists.join("other"), "kept").unwrap();
    let _runner = plain().with_list_directory(&lists);
    assert!(!left.exists());
    assert!(lists.join("other").exists());
}

#[cfg(unix)]
#[test]
fn git_s_success_or_failure_does_not_decide_the_result() {
    if isolated("git_s_success_or_failure_does_not_decide_the_result") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("exit", &[("a", "a\n"), ("b", "b\n")]);
        let edit = || {
            for name in ["a", "b"] {
                write(&repository, name, "edited\n");
            }
        };
        let restores = "*' restore --worktree'*)";
        // Exits 0 without writing.
        edit();
        let idle = mode.with("idle", &format!("case \"$*\" in {restores} exit 0 ;; esac"));
        let found = report(idle.write_discard(&repository, &restore_rows(&repository, &["a"])));
        assert_eq!(found.paths[0].outcome, PathOutcome::NotDone);
        assert!(found.failed());
        // Exits 1 after writing.
        let late = mode.with(
            "late",
            &format!(
                "case \"$*\" in {restores} git \"$@\"; echo 'fatal: late' >&2; exit 1 ;; esac"
            ),
        );
        let found =
            report(late.write_discard(&repository, &restore_rows(&repository, &["a", "b"])));
        assert!(found
            .paths
            .iter()
            .all(|result| result.outcome == PathOutcome::Done));
        assert!(!found.failed());
        assert!(found.message.unwrap().contains("late"));
        assert_eq!(status(&repository), "");
        // The same for an unstage.
        edit();
        git_run(&repository, &["add", "-A"]);
        let idle = mode.with(
            "idle2",
            "case \"$*\" in *' restore --staged'*) exit 0 ;; esac",
        );
        let found = report(idle.write_discard(&repository, &unstage(&[("a", 'M')])));
        assert_eq!(found.paths[0].outcome, PathOutcome::NotDone);
        assert_eq!(records(&repository), ["M  a", "M  b"]);
        // A status that cannot be read after the write.
        let count = mode.base.join("count");
        let blind = mode.with(
            "blind",
            &format!(
                "case \"$*\" in *' status '*) if [ -e '{0}' ]; then exit 128; fi; : > '{0}' ;; esac",
                count.display()
            ),
        );
        let found = report(blind.write_discard(&repository, &unstage(&[("a", 'M')])));
        assert_eq!(found.paths[0].outcome, PathOutcome::Unknown);
        assert!(found.failed());
    });
}

/// A home with the global filter driver `up` applied to every file of
/// `repository`, as shell that selects it.
#[cfg(unix)]
fn global_filter(mode: &Mode, repository: &Path, name: &str, driver: &str) -> String {
    let home = mode.base.join(name);
    fs::create_dir_all(home.join("xdg")).unwrap();
    fs::write(
        home.join(".gitconfig"),
        format!("[filter \"up\"]\n{driver}\n"),
    )
    .unwrap();
    fs::write(repository.join(".git/info/attributes"), "* filter=up\n").unwrap();
    format!(
        "export HOME='{home}' XDG_CONFIG_HOME='{home}/xdg'",
        home = home.display()
    )
}

#[cfg(unix)]
#[test]
fn a_trusted_filter_s_error_is_a_warning_and_a_lossy_one_leaves_the_file_listed() {
    if isolated("a_trusted_filter_s_error_is_a_warning_and_a_lossy_one_leaves_the_file_listed") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("filters", &[("a", "a\n")]);
        write(&repository, "a", "edited\n");
        let failing = mode.with(
            "failing",
            &global_filter(
                mode,
                &repository,
                "fails",
                "\tsmudge = false\n\tclean = cat",
            ),
        );
        let found = report(failing.write_discard(&repository, &restore_rows(&repository, &["a"])));
        assert_eq!(found.paths[0].outcome, PathOutcome::Done);
        assert!(!found.failed());
        assert!(found.message.unwrap().contains("error:"));
        assert_eq!(read(&repository, "a"), "a\n");

        write(&repository, "a", "edited\n");
        let lossy = mode.with(
            "lossy",
            &global_filter(
                mode,
                &repository,
                "lossy-home",
                "\tsmudge = \"sed s/a/changed/\"\n\tclean = cat",
            ),
        );
        let found = report(lossy.write_discard(&repository, &restore_rows(&repository, &["a"])));
        assert_eq!(found.paths[0].outcome, PathOutcome::StillChanged);
        assert_eq!(read(&repository, "a"), "changed\n");
    });
}

#[cfg(unix)]
#[test]
fn a_required_filter_that_fails_is_reported_as_what_it_left() {
    if isolated("a_required_filter_that_fails_is_reported_as_what_it_left") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("required", &[("a", "a\n"), ("b", "b\n")]);
        write(&repository, "a", "edited\n");
        write(&repository, "b", "staged\n");
        git_run(&repository, &["add", "b"]);
        let failing = mode.with(
            "failing",
            &global_filter(
                mode,
                &repository,
                "fails",
                "\tsmudge = false\n\tclean = cat\n\trequired = true",
            ),
        );
        let found = report(failing.write_discard(&repository, &restore_rows(&repository, &["a"])));
        let outcome = found.paths[0].outcome;
        assert_eq!(
            outcome,
            PathOutcome::Incomplete {
                file: FileAfter::Removed,
                staged_readable: true
            }
        );
        assert!(outcome.message(DiscardKind::Restore).contains("removed"));
        assert!(outcome
            .message(DiscardKind::Restore)
            .contains("staged content is intact"));
        assert!(found.failed(), "no later step of an Undo all starts");
        assert!(found.message.is_some());
        assert!(!repository.join("a").exists());
        // Once the filter works, its deleted row recreates it.
        let working = mode.with(
            "working",
            &global_filter(
                mode,
                &repository,
                "works",
                "\tsmudge = cat\n\tclean = cat\n\trequired = true",
            ),
        );
        done(working.write_discard(&repository, &restore_rows(&repository, &["a"])));
        assert_eq!(read(&repository, "a"), "a\n");

        // With staged content that can no longer be read.
        let text = incompressible(200_000);
        let repository = mode.repository("corrupt", &[("f", &text)]);
        truncate_object(&repository, &git_run(&repository, &["rev-parse", ":f"]));
        write(&repository, "f", "edited\n");
        let found = report(mode.run(&repository, &restore_rows(&repository, &["f"])));
        match found.paths[0].outcome {
            PathOutcome::Incomplete {
                staged_readable: false,
                ..
            } => {}
            other => panic!("{other:?}"),
        }
        assert!(found.paths[0]
            .outcome
            .message(DiscardKind::Restore)
            .contains("could not be read"));
        assert!(found.failed());
    });
}

#[cfg(unix)]
#[test]
fn an_untouched_hard_link_of_a_file_whose_restore_failed_is_reported_as_not_done() {
    if isolated("an_untouched_hard_link_of_a_file_whose_restore_failed_is_reported_as_not_done") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("links", &[("a", "a\n"), ("b", "b\n")]);
        write(&repository, "a", "edited\n");
        fs::remove_file(repository.join("b")).unwrap();
        fs::hard_link(repository.join("a"), repository.join("b")).unwrap();
        let failing = mode.with(
            "failing",
            &global_filter(
                mode,
                &repository,
                "fails",
                "\tsmudge = false\n\tclean = cat\n\trequired = true",
            ),
        );
        let request = restore_rows(&repository, &["a", "b"]);
        let found = results(failing.write_discard(&repository, &request));
        // Git removed `a`, which changed nothing of `b` but its link count.
        assert_eq!(
            outcome_of(&found, "a"),
            PathOutcome::Incomplete {
                file: FileAfter::Removed,
                staged_readable: true
            }
        );
        assert_eq!(outcome_of(&found, "b"), PathOutcome::NotDone);
        assert_eq!(read(&repository, "b"), "edited\n");
    });
}

#[cfg(unix)]
#[test]
fn a_file_left_empty_partly_written_or_untouched_is_reported_as_that() {
    if isolated("a_file_left_empty_partly_written_or_untouched_is_reported_as_that") {
        return;
    }
    each_mode(|mode| {
        let cases = [
            (": > f", FileAfter::Emptied),
            ("printf par > f", FileAfter::Changed),
            ("rm f", FileAfter::Removed),
        ];
        for (number, (left, after)) in cases.into_iter().enumerate() {
            let repository = mode.repository(&format!("r{number}"), &[("f", "f\n")]);
            write(&repository, "f", "edited\n");
            let runner = mode.with(
                &format!("leaves{number}"),
                &format!(
                    "case \"$*\" in *' restore --worktree'*) cd '{}'; {left}; echo 'fatal: stopped' >&2; exit 128 ;; esac",
                    repository.display()
                ),
            );
            let found =
                report(runner.write_discard(&repository, &restore_rows(&repository, &["f"])));
            assert_eq!(
                found.paths[0].outcome,
                PathOutcome::Incomplete {
                    file: after,
                    staged_readable: true
                }
            );
            assert!(found.message.unwrap().contains("stopped"));
        }
        // Absent before and after: nothing happened to it.
        let repository = mode.repository("absent", &[("f", "f\n")]);
        fs::remove_file(repository.join("f")).unwrap();
        let runner = mode.with(
            "nothing",
            "case \"$*\" in *' restore --worktree'*) echo 'fatal: stopped' >&2; exit 128 ;; esac",
        );
        let found = report(runner.write_discard(&repository, &restore_rows(&repository, &["f"])));
        assert_eq!(found.paths[0].outcome, PathOutcome::NotDone);
        // A staged object that is gone by the time it is read for the result.
        let repository = mode.repository("unreadable", &[("f", "f\n")]);
        write(&repository, "f", "edited\n");
        let id = git_run(&repository, &["rev-parse", ":f"]);
        let runner = mode.with(
            "loses",
            &format!(
                "case \"$*\" in *' restore --worktree'*) rm -f '{repo}/.git/objects/{}/{}' '{repo}/f'; exit 128 ;; esac",
                &id[..2],
                &id[2..],
                repo = repository.display()
            ),
        );
        let found = report(runner.write_discard(&repository, &restore_rows(&repository, &["f"])));
        assert_eq!(
            found.paths[0].outcome,
            PathOutcome::Incomplete {
                file: FileAfter::Removed,
                staged_readable: false
            }
        );
        // An entry that left the index is not called intact either.
        let repository = mode.repository("left", &[("f", "f\n")]);
        write(&repository, "f", "edited\n");
        let runner = mode.with(
            "leaves-index",
            &format!(
                "case \"$*\" in *' restore --worktree'*) git -C '{repo}' update-index --force-remove f; rm '{repo}/f'; exit 128 ;; esac",
                repo = repository.display()
            ),
        );
        let found = report(runner.write_discard(&repository, &restore_rows(&repository, &["f"])));
        assert_eq!(
            found.paths[0].outcome,
            PathOutcome::Incomplete {
                file: FileAfter::Removed,
                staged_readable: false
            }
        );
    });
}

#[cfg(unix)]
#[test]
fn a_partly_completed_discard_says_what_was_done_skipped_failed_and_not_attempted() {
    if isolated("a_partly_completed_discard_says_what_was_done_skipped_failed_and_not_attempted") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let mode = Mode::new(&base, "operands");
    let repository = many_files(&mode.base, 2000);
    git_run(&repository, &["add", "-A"]);
    // One is no longer staged when the discard runs.
    git_run(&repository, &["restore", "--staged", "many/f7.txt"]);
    let lock = repository.join(".git/index.lock");
    let runner = mode.with(
        "locking",
        &after_first_write(&base.join("flag"), &format!(": > '{}'", lock.display())),
    );
    let request = many_request(&repository, 2000, DiscardKind::Unstage);
    let found = report(runner.write_discard(&repository, &request));
    fs::remove_file(&lock).unwrap();
    assert!(found.failed());
    assert!(found.message.unwrap().contains("index.lock"));
    let count = |wanted: PathOutcome| {
        found
            .paths
            .iter()
            .filter(|result| result.outcome == wanted)
            .count()
    };
    let staged: std::collections::BTreeSet<String> = records(&repository)
        .into_iter()
        .filter(|record| !record.starts_with(' '))
        .map(|record| record[3..].to_owned())
        .collect();
    assert_eq!(
        count(PathOutcome::Skipped(SkipReason::NoLongerAsConfirmed)),
        1
    );
    assert_eq!(count(PathOutcome::Done), 2000 - 1 - staged.len());
    assert!(count(PathOutcome::Done) > 0);
    assert!(count(PathOutcome::NotDone) > 0);
    assert!(count(PathOutcome::NotAttempted) > 0);
    for result in &found.paths {
        let listed = staged.contains(result.path.to_str().unwrap());
        let kept = matches!(
            result.outcome,
            PathOutcome::NotDone | PathOutcome::NotAttempted
        );
        assert_eq!(listed, kept, "{result:?}");
    }
    assert_eq!(mode.writes(), 2, "no group started after the failed one");

    // The same for restores, in both modes: the first group is done.
    each_mode(|mode| {
        let repository = many_files(&mode.base, 200);
        let lock = repository.join(".git/index.lock");
        let runner = mode.with(
            "locking",
            &after_first_write(
                &mode.base.join("flag"),
                &format!(": > '{}'", lock.display()),
            ),
        );
        let request = many_request(&repository, 200, DiscardKind::Restore);
        let found = results(runner.write_discard(&repository, &request));
        fs::remove_file(&lock).unwrap();
        let count = |wanted: PathOutcome| {
            found
                .iter()
                .filter(|(_, outcome)| *outcome == wanted)
                .count()
        };
        assert_eq!(count(PathOutcome::Done), RESTORE_GROUP);
        assert_eq!(count(PathOutcome::NotDone), RESTORE_GROUP);
        assert_eq!(count(PathOutcome::NotAttempted), 200 - 2 * RESTORE_GROUP);
        assert_eq!(records(&repository).len(), 200 - RESTORE_GROUP);
    });
}

#[cfg(unix)]
#[test]
fn status_or_index_listings_that_are_not_whole_refuse_with_nothing_written() {
    if isolated("status_or_index_listings_that_are_not_whole_refuse_with_nothing_written") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("listings", &[("a", "a\n"), ("b", "b\n")]);
        write(&repository, "u", "u\n");
        write(&repository, "a", "edited\n");
        write(&repository, "b", "staged\n");
        git_run(&repository, &["add", "b"]);
        let before = (snapshot(&repository), index(&repository));
        let huge = "head -c 140000000 /dev/zero | tr '\\0' 'x'; exit 0";
        for (number, (command, output)) in [
            (" status ", huge),
            (" ls-files ", huge),
            (" status ", "git \"$@\" | head -c 4; exit 0"),
            (" ls-files ", "git \"$@\" | head -c 30; exit 0"),
            (" status ", "printf 'nonsense\\0'; exit 0"),
            (" status ", "printf 'ZZ a\\0'; exit 0"),
            (" status ", "printf ' M ../a\\0'; exit 0"),
            (" status ", "printf 'R  a\\0'; exit 0"),
            (" status ", "printf ' M a\\0\\0'; exit 0"),
            (" ls-files ", "printf 'H 100644 a\\0'; exit 0"),
            (" ls-files ", "printf 'H 100644 00 9\\ta\\0'; exit 0"),
            (" status ", "exit 128"),
            (" ls-files ", "exit 128"),
        ]
        .into_iter()
        .enumerate()
        {
            let runner = mode.with(
                &format!("listing{number}"),
                &format!("case \"$*\" in *'{command}'*) {output} ;; esac"),
            );
            for request in [restore(&repository, &[("a", 'M')]), unstage(&[("b", 'M')])] {
                let outcome = runner.write_discard(&repository, &request);
                assert!(
                    matches!(outcome, DiscardOutcome::Refused { .. }),
                    "{command}{output}: {outcome:?}"
                );
            }
            let mut guard = untracked(&runner, &repository, &["u"]);
            assert_eq!(
                runner.check_untracked(&mut guard, 0, &WriteControl::default()),
                Err(SkipReason::StateUnread),
                "{command}{output}"
            );
        }
        assert_eq!((snapshot(&repository), index(&repository)), before);
        assert_eq!(mode.writes(), 0);
    });
}

#[cfg(unix)]
#[test]
fn five_thousand_restores_run_in_small_groups_with_one_status_read_after_them() {
    if isolated("five_thousand_restores_run_in_small_groups_with_one_status_read_after_them") {
        return;
    }
    each_mode(|mode| {
        let repository = many_files(&mode.base, 5000);
        done(mode.run(
            &repository,
            &many_request(&repository, 5000, DiscardKind::Restore),
        ));
        assert_eq!(status(&repository), "");
        assert_eq!(mode.writes(), 5000_usize.div_ceil(RESTORE_GROUP));
        let log = fs::read_to_string(&mode.log).unwrap();
        assert_eq!(
            log.lines().filter(|line| line.contains(" status ")).count(),
            2,
            "one before, one after"
        );
        for line in writes_of(&mode.log, "--worktree") {
            assert!(line.matches("many/f").count() <= RESTORE_GROUP, "{line}");
        }
    });
}

#[cfg(unix)]
#[test]
fn listings_of_more_than_two_mebibytes_are_read_whole() {
    if isolated("listings_of_more_than_two_mebibytes_are_read_whole") {
        return;
    }
    each_mode(|mode| {
        let folder = ["d", "e", "f"].map(|part| part.repeat(200)).join("/");
        let names: Vec<String> = (0..3600).map(|at| format!("{folder}/{at}")).collect();
        let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "b\n")).collect();
        let repository = mode.repository("large", &files);
        for name in &names {
            write(&repository, name, "edited\n");
        }
        assert!(records(&repository).iter().map(String::len).sum::<usize>() > 2 << 20);
        let last = names.last().unwrap();
        done(mode.run(&repository, &restore(&repository, &[(last, 'M')])));
        assert_eq!(read(&repository, last), "b\n");
        assert_eq!(records(&repository).len(), 3599);
    });
}

#[cfg(unix)]
#[test]
fn redirection_variables_reach_no_git_process_of_a_discard() {
    use isolated_home::bounded_child::BoundedOutput as _;

    if isolated("redirection_variables_reach_no_git_process_of_a_discard") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = fixture(&base);
    let log = base.join("redirect.log");
    let git = logging_git(
        &base,
        "redirect-git",
        &base.join("args.log"),
        &format!("env | grep '^GIT_REDIRECT' >> '{}'", log.display()),
    );
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_discards_with_redirections", "--nocapture"])
        .env("MADE_DISCARD_REDIRECT", &repository)
        .env("MADE_DISCARD_GIT", &git)
        .env("GIT_REDIRECT_STDIN", base.join("in"))
        .env("GIT_REDIRECT_STDOUT", base.join("out"))
        .env("GIT_REDIRECT_STDERR", base.join("err"))
        .bounded_output(None);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let arguments = fs::read_to_string(base.join("args.log")).unwrap();
    assert!(arguments.contains(" restore --worktree"), "{arguments}");
    assert!(arguments.contains(" cat-file "), "{arguments}");
    assert_eq!(fs::read_to_string(&log).unwrap(), "");
    assert_eq!(read(&repository, "a.txt"), "one\n");
}

#[test]
fn child_discards_with_redirections() {
    let Some(repository) = std::env::var_os("MADE_DISCARD_REDIRECT") else {
        return;
    };
    isolated_home::private_home::require();
    let repository = PathBuf::from(repository);
    let runner = with_limits(
        std::env::var_os("MADE_DISCARD_GIT").unwrap(),
        GitLimits::BOUNDED,
    );
    fs::write(repository.join("a.txt"), "edited\n").unwrap();
    fs::write(repository.join("b.txt"), "staged\n").unwrap();
    git_run(&repository, &["add", "b.txt"]);
    done(runner.write_discard(&repository, &restore(&repository, &[("a.txt", 'M')])));
    done(runner.write_discard(&repository, &unstage(&[("b.txt", 'M')])));
}

#[cfg(unix)]
#[test]
fn names_that_are_not_valid_text_act_only_on_the_named_file() {
    if isolated("names_that_are_not_valid_text_act_only_on_the_named_file") {
        return;
    }
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    each_mode(|mode| {
        let names = [&b"bad-\xff.txt"[..], b"bad-\xfe.txt"]
            .map(|name| PathBuf::from(OsString::from_vec(name.to_vec())));
        assert_eq!(names[0].to_string_lossy(), names[1].to_string_lossy());
        // In the index on every filesystem.
        let repository = mode.repository("index", &[("x", "x\n")]);
        let id = git_run(&repository, &["rev-parse", ":x"]);
        for name in &names {
            let mut entry = OsString::from(format!("100644,{id},"));
            entry.push(name);
            let output = Command::new("git")
                .arg("-C")
                .arg(&repository)
                .args(["update-index", "--add", "--cacheinfo"])
                .arg(&entry)
                .output()
                .unwrap();
            assert!(output.status.success());
        }
        let staged = || {
            Command::new("git")
                .arg("-C")
                .arg(&repository)
                .args(["ls-files", "-z"])
                .output()
                .unwrap()
                .stdout
        };
        let request = unstage_of(vec![target_at(&names[0], 'A')]);
        done(mode.run(&repository, &request));
        let left = staged();
        assert!(!left.windows(1).any(|byte| byte == b"\xff"));
        assert!(left
            .windows(names[1].as_os_str().len())
            .any(|window| window == names[1].as_os_str().as_bytes()));

        // On disk where the filesystem can hold them.
        let repository = mode.repository("disk", &[("x", "x\n")]);
        if !names
            .iter()
            .all(|name| keeps_name(&repository, name.as_os_str()))
        {
            eprintln!("SKIPPED the restore: this filesystem refuses names that are not text");
            return;
        }
        git_run(&repository, &["add", "-A"]);
        git_run(&repository, &["commit", "-q", "-m", "names"]);
        for name in &names {
            fs::write(repository.join(name), "edited\n").unwrap();
        }
        let request = asked(
            &repository,
            DiscardRequest {
                kind: DiscardKind::Restore,
                root: PathBuf::new(),
                targets: vec![target_at(&names[0], 'M')],
            },
        );
        done(mode.run(&repository, &request));
        assert_eq!(fs::read(repository.join(&names[0])).unwrap(), b"base\n");
        assert_eq!(fs::read(repository.join(&names[1])).unwrap(), b"edited\n");
    });
}

// --- B2.12: the recorded state ------------------------------------------------------------

/// Write `text` over `path` in place, then give it the modification time it had.
#[cfg(unix)]
fn rewrite_keeping_time(path: &Path, text: &str) {
    let before = fs::metadata(path).unwrap().modified().unwrap();
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    fs::write(path, text).unwrap();
    file.set_modified(before).unwrap();
    assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), before);
}

#[cfg(unix)]
#[test]
fn a_file_that_changed_since_the_question_opened_is_left_alone() {
    if isolated("a_file_that_changed_since_the_question_opened_is_left_alone") {
        return;
    }
    each_mode(|mode| {
        type Change = fn(&Path);
        let changes: [(&str, Change); 8] = [
            ("other content", |path| {
                fs::write(path, "program\n").unwrap()
            }),
            ("the same size and time", |path| {
                rewrite_keeping_time(path, "EDITED\n");
            }),
            ("the same content under another identity", |path| {
                let time = fs::metadata(path).unwrap().modified().unwrap();
                let other = path.with_extension("new");
                fs::write(&other, "edited\n").unwrap();
                fs::File::open(&other).unwrap().set_modified(time).unwrap();
                fs::rename(&other, path).unwrap();
            }),
            ("a touch", |path| {
                let later = std::time::SystemTime::now() + Duration::from_secs(5);
                fs::File::open(path).unwrap().set_modified(later).unwrap();
            }),
            ("another mode", |path| {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
            }),
            ("a link", |path| {
                fs::remove_file(path).unwrap();
                std::os::unix::fs::symlink("keep", path).unwrap();
            }),
            ("larger than recorded content", |path| {
                fs::write(path, vec![b'x'; 3 << 20]).unwrap();
            }),
            ("an unreadable file", |path| {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
            }),
        ];
        for (number, (what, change)) in changes.into_iter().enumerate() {
            let repository = mode.repository(
                &format!("r{number}"),
                &[("f", "one\n"), ("keep", "k\n"), ("same", "s\n")],
            );
            write(&repository, "f", "edited\n");
            write(&repository, "same", "edited\n");
            let request = restore_rows(&repository, &["f", "same"]);
            // The untracked one is asked about at the same time.
            write(&repository, "u", "edited\n");
            let mut guard = untracked(&mode.runner, &repository, &["u"]);
            change(&repository.join("f"));
            change(&repository.join("u"));
            let kept = fs::symlink_metadata(repository.join("f")).unwrap();
            // Root may read a file without permission bits: the change of its
            // bits is seen then.
            let unreadable = fs::read(repository.join("f"))
                .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied);
            let found = results(mode.run(&repository, &request));
            let reason = match outcome_of(&found, "f") {
                PathOutcome::Skipped(reason) => reason,
                other => panic!("{what}: {other:?}"),
            };
            let expected = if unreadable {
                SkipReason::Unreadable
            } else {
                SkipReason::ChangedSinceAsked
            };
            assert_eq!(reason, expected, "{what}");
            assert_eq!(outcome_of(&found, "same"), PathOutcome::Done, "{what}");
            let now = fs::symlink_metadata(repository.join("f")).unwrap();
            assert_eq!(
                (now.len(), now.modified().unwrap()),
                (kept.len(), kept.modified().unwrap())
            );
            assert_eq!(
                mode.runner
                    .check_untracked(&mut guard, 0, &WriteControl::default()),
                Err(expected),
                "{what}"
            );
            // Asking again acts on what is there now.
            if what == "other content" {
                done(mode.run(&repository, &restore_rows(&repository, &["f"])));
                let mut guard = untracked(&mode.runner, &repository, &["u"]);
                assert_eq!(
                    mode.runner
                        .check_untracked(&mut guard, 0, &WriteControl::default()),
                    Ok(())
                );
            }
        }
        assert_eq!(
            SkipReason::ChangedSinceAsked.message(),
            "changed since you asked"
        );
    });
}

#[cfg(unix)]
#[test]
fn a_permission_change_while_the_question_is_open_is_left_alone() {
    if isolated("a_permission_change_while_the_question_is_open_is_left_alone") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    each_mode(|mode| {
        let repository = mode.repository("mode", &[("f", "one\n")]);
        write(&repository, "f", "edited\n");
        write(&repository, "u", "u\n");
        let request = restore_rows(&repository, &["f"]);
        let mut guard = untracked(&mode.runner, &repository, &["u"]);
        for name in ["f", "u"] {
            fs::set_permissions(repository.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        skipped(
            mode.run(&repository, &request),
            SkipReason::ChangedSinceAsked,
        );
        assert_eq!(
            mode.runner
                .check_untracked(&mut guard, 0, &WriteControl::default()),
            Err(SkipReason::ChangedSinceAsked)
        );
        assert_eq!(read(&repository, "f"), "edited\n");
        assert_eq!(read(&repository, "u"), "u\n");
        for name in ["f", "u"] {
            let mode = fs::metadata(repository.join(name)).unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o755);
        }
    });
}

#[cfg(unix)]
#[test]
fn a_large_file_rewritten_in_place_with_its_size_and_time_kept_is_left_alone() {
    if isolated("a_large_file_rewritten_in_place_with_its_size_and_time_kept_is_left_alone") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("large", &[("f", "one\n")]);
        let length = usize::try_from(MAX_RECORDED_CONTENT).unwrap() + 1;
        fs::write(repository.join("f"), "a".repeat(length)).unwrap();
        fs::write(repository.join("u"), "a".repeat(length)).unwrap();
        let request = restore_rows(&repository, &["f"]);
        let mut guard = untracked(&mode.runner, &repository, &["u"]);
        for name in ["f", "u"] {
            rewrite_keeping_time(&repository.join(name), &"b".repeat(length));
        }
        skipped(
            mode.run(&repository, &request),
            SkipReason::ChangedSinceAsked,
        );
        assert_eq!(
            mode.runner
                .check_untracked(&mut guard, 0, &WriteControl::default()),
            Err(SkipReason::ChangedSinceAsked)
        );
        assert!(read(&repository, "f").starts_with('b'));
    });
}

#[cfg(unix)]
#[test]
fn a_creation_and_a_removal_since_the_question_opened_are_left_alone() {
    if isolated("a_creation_and_a_removal_since_the_question_opened_are_left_alone") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("both", &[("gone", "g\n"), ("here", "h\n")]);
        fs::remove_file(repository.join("gone")).unwrap();
        write(&repository, "here", "edited\n");
        // Git still lists them as confirmed: the question is about the state.
        let listing = mode.with(
            "listing",
            "case \"$*\" in *' status '*) printf ' D gone\\0 M here\\0'; exit 0 ;; esac",
        );
        let request = restore_rows(&repository, &["gone", "here"]);
        write(&repository, "gone", "program\n");
        fs::remove_file(repository.join("here")).unwrap();
        for (path, outcome) in results(listing.write_discard(&repository, &request)) {
            assert_eq!(
                outcome,
                PathOutcome::Skipped(SkipReason::ChangedSinceAsked),
                "{path}"
            );
        }
        // Listed otherwise than confirmed, it says so instead.
        for (path, outcome) in results(mode.run(&repository, &request)) {
            assert_eq!(
                outcome,
                PathOutcome::Skipped(SkipReason::NoLongerAsConfirmed),
                "{path}"
            );
        }
        assert_eq!(read(&repository, "gone"), "program\n");
        assert!(!repository.join("here").exists());
    });
}

#[cfg(unix)]
#[test]
fn files_links_absent_files_and_large_files_are_recorded_and_unchanged_ones_are_done() {
    if isolated("files_links_absent_files_and_large_files_are_recorded_and_unchanged_ones_are_done")
    {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository(
            "kinds",
            &[
                ("file", "f\n"),
                ("link", "l\n"),
                ("absent", "a\n"),
                ("large", "x\n"),
            ],
        );
        write(&repository, "file", "edited\n");
        fs::remove_file(repository.join("link")).unwrap();
        std::os::unix::fs::symlink("somewhere", repository.join("link")).unwrap();
        fs::remove_file(repository.join("absent")).unwrap();
        let large = vec![b'x'; usize::try_from(MAX_RECORDED_CONTENT).unwrap() + 1];
        fs::write(repository.join("large"), &large).unwrap();
        let rows = ["file", "link", "absent", "large"];
        let request = restore_rows(&repository, &rows);
        for target in &request.targets {
            assert!(!target.state.as_ref().unwrap().is_unreadable());
        }
        // A link that points elsewhere, and a large file touched, changed.
        fs::remove_file(repository.join("link")).unwrap();
        std::os::unix::fs::symlink("elsewhere", repository.join("link")).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(repository.join("large"))
            .unwrap()
            .set_modified(std::time::SystemTime::now() + Duration::from_secs(9))
            .unwrap();
        let found = results(mode.run(&repository, &request));
        for (path, expected) in [
            ("file", PathOutcome::Done),
            ("absent", PathOutcome::Done),
            ("link", PathOutcome::Skipped(SkipReason::ChangedSinceAsked)),
            ("large", PathOutcome::Skipped(SkipReason::ChangedSinceAsked)),
        ] {
            assert_eq!(outcome_of(&found, path), expected, "{path}");
        }
        done(mode.run(&repository, &restore_rows(&repository, &["link", "large"])));
        assert_eq!(status(&repository), "");
        // The record travels as data and compares the same.
        write(&repository, "file", "edited\n");
        let mut request = restore_rows(&repository, &["file"]);
        let text = serde_json::to_string(&request.targets[0].state).unwrap();
        request.targets[0].state = serde_json::from_str(&text).unwrap();
        done(mode.run(&repository, &request));
    });
}

#[cfg(unix)]
#[test]
fn a_restore_or_deletion_without_a_usable_record_is_never_made() {
    if isolated("a_restore_or_deletion_without_a_usable_record_is_never_made") {
        return;
    }
    each_mode(|mode| {
        let repository = mode.repository("record", &[("f", "f\n")]);
        write(&repository, "f", "edited\n");
        let mut request = restore_rows(&repository, &["f"]);
        request.targets[0].state = None;
        assert!(matches!(
            mode.run(&repository, &request),
            DiscardOutcome::Invalid { .. }
        ));
        request.targets[0].state = Some(RecordedState::unreadable());
        skipped(mode.run(&repository, &request), SkipReason::Unreadable);
        let outside = record_states(&repository, &["../x".into(), "/etc/hosts".into()]);
        assert!(outside.iter().all(RecordedState::is_unreadable));
        assert_eq!(read(&repository, "f"), "edited\n");
        // Nor does an unstage take one.
        git_run(&repository, &["add", "f"]);
        let mut request = restore(&repository, &[("f", 'M')]);
        request.kind = DiscardKind::Unstage;
        assert!(matches!(
            mode.run(&repository, &request),
            DiscardOutcome::Invalid { .. }
        ));
        assert_eq!(mode.writes(), 0);
    });
}

// --- Windows ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn tracked_names_that_windows_reads_differently_are_left_alone() {
    if isolated("tracked_names_that_windows_reads_differently_are_left_alone") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let id = git_run(&repository, &["rev-parse", ":b.txt"]);
    for name in ["a.txt.", "a.txt ", "a.txt:stream", "NUL", "dir./d.txt"] {
        let entry = format!("100644,{id},{name}");
        git_run(
            &repository,
            &[
                "-c",
                "core.protectNTFS=false",
                "update-index",
                "--add",
                "--cacheinfo",
                &entry,
            ],
        );
        // Whatever git lists it as: the name alone settles it.
        for letter in ['M', 'D'] {
            skipped(
                plain().write_discard(&repository, &restore(&repository, &[(name, letter)])),
                SkipReason::MisreadName,
            );
        }
        skipped(
            plain().write_discard(&repository, &unstage(&[(name, 'A')])),
            SkipReason::MisreadName,
        );
    }
    assert_eq!(read(&repository, "a.txt"), "one\n");
    assert_eq!(read(&repository, "dir/d.txt"), "four\n");
}

/// A junction at `link` to the folder `target`.
#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let output = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[cfg(windows)]
#[test]
fn a_junction_in_the_place_of_a_file_or_a_parent_is_left_alone() {
    if isolated("a_junction_in_the_place_of_a_file_or_a_parent_is_left_alone") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    let outside = temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("d.txt"), "outside\n").unwrap();
    fs::remove_file(repository.join("a.txt")).unwrap();
    junction(&repository.join("a.txt"), &outside);
    fs::remove_dir_all(repository.join("dir")).unwrap();
    junction(&repository.join("dir"), &outside);
    let runner = plain();
    for (path, reason) in [
        ("a.txt", SkipReason::NotPlainFile),
        ("dir/d.txt", SkipReason::BlockedParent),
    ] {
        // Whichever letter git lists it with.
        let request = restore(&repository, &[(path, 'D')]);
        let found = results(runner.write_discard(&repository, &request));
        let found = match found[0].1 {
            PathOutcome::Skipped(SkipReason::NoLongerAsConfirmed) => {
                let request = restore(&repository, &[(path, 'M')]);
                results(runner.write_discard(&repository, &request))[0].1
            }
            other => other,
        };
        assert_eq!(found, PathOutcome::Skipped(reason), "{path}");
    }
    assert_eq!(
        fs::read_to_string(outside.join("d.txt")).unwrap(),
        "outside\n"
    );
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn a_short_name_is_not_the_exact_name() {
    if isolated("a_short_name_is_not_the_exact_name") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = fixture(temp.path());
    fs::write(repository.join("a-long-name.txt"), "long\n").unwrap();
    let short = "A-LONG~1.TXT";
    if fs::metadata(repository.join(short)).is_err() {
        eprintln!("SKIPPED: this volume makes no short names");
        return;
    }
    let id = git_run(&repository, &["rev-parse", ":a.txt"]);
    let entry = format!("100644,{id},{short}");
    git_run(
        &repository,
        &["update-index", "--add", "--cacheinfo", &entry],
    );
    git_run(&repository, &["commit", "-q", "-m", "short"]);
    // Whichever letter git lists it with: it may look for the short name among
    // the names of the folder, and not find it.
    let outcome = |letter| {
        let request = restore(&repository, &[(short, letter)]);
        results(plain().write_discard(&repository, &request))[0].1
    };
    let found = match outcome('D') {
        PathOutcome::Skipped(SkipReason::NoLongerAsConfirmed) => outcome('M'),
        other => other,
    };
    assert_eq!(
        found,
        PathOutcome::Skipped(SkipReason::NameNotExact),
        "{}",
        status(&repository)
    );
    assert_eq!(read(&repository, "a-long-name.txt"), "long\n");
}
