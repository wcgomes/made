//! Read-only worktree metadata tests with real temporary git repositories.

mod isolated_home;

use isolated_home::isolated;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use made_app::worktree::GitLimits;
use made_app::worktree::{
    is_read_only_git_args, ChangeKind, GitCommand, GitRunner, GitStatusRead, MetadataStatus,
    GIT_PROGRAM_ENV, GROUP_CHANGES, GROUP_MERGE, GROUP_STAGED, GROUP_UNTRACKED,
    READ_ONLY_GIT_ARGUMENTS, WORKTREE_MANAGEMENT_AVAILABLE,
};

fn run_git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Made Test")
        .env("GIT_AUTHOR_EMAIL", "made@example.invalid")
        .env("GIT_COMMITTER_NAME", "Made Test")
        .env("GIT_COMMITTER_EMAIL", "made@example.invalid")
        .output()
        .expect("git must be installed for the worktree tests");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn init_repo(root: &Path) {
    fs::create_dir_all(root).unwrap();
    run_git(root, &["init", "-q", "-b", "main"]);
    run_git(root, &["config", "user.name", "Made Test"]);
    run_git(root, &["config", "user.email", "made@example.invalid"]);
    fs::write(root.join("README.md"), "# fixture\n").unwrap();
    run_git(root, &["add", "README.md"]);
    run_git(root, &["commit", "-q", "-m", "initial"]);
}

fn runner() -> GitRunner {
    GitRunner::with_program("git")
}

#[test]
fn a_branch_with_no_commit_yet_is_the_known_head_line() {
    if isolated("a_branch_with_no_commit_yet_is_the_known_head_line") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let fresh = temp.path().join("fresh");
    fs::create_dir_all(&fresh).unwrap();
    run_git(&fresh, &["init", "-q", "-b", "trunk"]);

    let metadata = runner().read_metadata(&fresh);

    assert_eq!(metadata.status, MetadataStatus::Known);
    assert_eq!(metadata.branch.as_deref(), Some("trunk"));
    assert!(!metadata.detached);
}

#[cfg(unix)]
#[test]
fn a_branch_read_that_fails_for_another_reason_never_falls_back_to_the_symbolic_ref() {
    if isolated("a_branch_read_that_fails_for_another_reason_never_falls_back_to_the_symbolic_ref")
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().join("repo");
    init_repo(&repository);
    let log = temp.path().join("argv.log");
    // The branch read never finishes in time; everything else is real git.
    let hanging = script_in(
        temp.path(),
        "hanging-branch-git",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$*\" in *--abbrev-ref*) sleep 300 ;; esac\nexec git \"$@\"\n",
            log.display()
        ),
    );
    // Where the host is too slow to reach the branch read in time, with more.
    let reached = [400, 2_000, 10_000, 40_000].into_iter().any(|deadline| {
        let _ = fs::remove_file(&log);
        let runner = made_remote::git::GitRunner::with_limits(
            &hanging,
            GitLimits {
                deadline: Some(Duration::from_millis(deadline)),
                max_output_bytes: None,
            },
        );

        let metadata = runner.read_metadata(&repository);

        assert_ne!(metadata.status, MetadataStatus::Known);
        assert_eq!(metadata.branch, None);
        let logged = fs::read_to_string(&log).unwrap_or_default();
        assert!(
            !logged.contains("symbolic-ref"),
            "the fallback ran after a timeout: {logged}"
        );
        logged.contains("--abbrev-ref")
    });
    assert!(reached, "the branch was never read");
}

#[test]
fn main_checkout_metadata_has_branch_and_toplevel() {
    if isolated("main_checkout_metadata_has_branch_and_toplevel") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    init_repo(&main);

    let metadata = runner().read_metadata(&main);
    assert_eq!(metadata.status, MetadataStatus::Known);
    assert!(metadata.is_worktree);
    assert_eq!(metadata.toplevel, Some(fs::canonicalize(&main).unwrap()));
    assert_eq!(metadata.branch.as_deref(), Some("main"));
    assert!(!metadata.detached);
    assert!(metadata.commit_abbrev.is_none());
    assert!(metadata.commit_subject.is_none());
    assert!(!metadata.is_linked_worktree);
    assert_eq!(metadata.worktree_label.as_deref(), Some("main"));
    assert_eq!(metadata.worktree_count, 1);
    assert!(metadata.is_known());
    assert!(metadata.header_label().contains("main"));
}

#[test]
fn linked_worktree_is_classified_from_read_only_git_commands() {
    if isolated("linked_worktree_is_classified_from_read_only_git_commands") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    let linked = temp.path().join("linked");
    init_repo(&main);
    run_git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            linked.to_str().unwrap(),
        ],
    );

    let metadata = runner().read_metadata(&linked);
    assert_eq!(metadata.status, MetadataStatus::Known);
    assert!(metadata.is_worktree);
    assert_eq!(metadata.toplevel, Some(fs::canonicalize(&linked).unwrap()));
    assert_eq!(metadata.branch.as_deref(), Some("linked"));
    assert!(metadata.is_linked_worktree);
    assert_eq!(metadata.worktree_label.as_deref(), Some("linked"));
    assert_eq!(metadata.directory_name.as_deref(), Some("linked"));
    assert_eq!(metadata.worktree_count, 2);
    assert_ne!(metadata.git_dir, metadata.common_dir);
    assert!(metadata.header_label().contains("linked worktree"));
}

#[test]
fn a_subdirectory_resolves_to_its_worktree_root() {
    if isolated("a_subdirectory_resolves_to_its_worktree_root") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    init_repo(&main);
    let nested = main.join("src").join("nested");
    fs::create_dir_all(&nested).unwrap();

    let metadata = runner().read_metadata(&nested);
    assert_eq!(metadata.status, MetadataStatus::Known);
    assert_eq!(metadata.toplevel, Some(fs::canonicalize(&main).unwrap()));
    assert_eq!(metadata.branch.as_deref(), Some("main"));
    assert!(!metadata.is_linked_worktree);
    assert_eq!(metadata.git_dir, metadata.common_dir);
}

#[test]
fn non_git_directory_is_unknown_without_an_error() {
    if isolated("non_git_directory_is_unknown_without_an_error") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let plain = temp.path().join("plain");
    fs::create_dir_all(&plain).unwrap();

    let metadata = runner().read_metadata(&plain);
    assert_eq!(metadata.status, MetadataStatus::Unknown);
    assert!(!metadata.is_worktree);
    assert!(metadata.toplevel.is_none());
    assert!(metadata.branch.is_none());
    assert!(!metadata.is_linked_worktree);
    assert!(metadata.reason.is_some());
    assert!(metadata.header_label().contains("unknown"));
}

#[test]
fn missing_git_binary_is_unavailable_without_blocking() {
    if isolated("missing_git_binary_is_unavailable_without_blocking") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let plain = temp.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    let missing = temp.path().join("missing-git-binary");

    let metadata = GitRunner::with_program(&missing).read_metadata(&plain);
    assert_eq!(metadata.status, MetadataStatus::Unavailable);
    assert!(metadata
        .reason
        .as_deref()
        .unwrap()
        .contains("could not run git"));
    assert!(metadata.header_label().contains("unavailable"));
}

#[test]
fn the_git_binary_can_be_overridden_by_environment() {
    if isolated("the_git_binary_can_be_overridden_by_environment") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let plain = temp.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    let missing = temp.path().join("env-missing-git");

    let previous = env::var_os(GIT_PROGRAM_ENV);
    env::set_var(GIT_PROGRAM_ENV, &missing);
    let configured = GitRunner::from_env();
    let metadata = configured.read_metadata(&plain);
    match previous {
        Some(value) => env::set_var(GIT_PROGRAM_ENV, value),
        None => env::remove_var(GIT_PROGRAM_ENV),
    }

    assert_eq!(configured.program(), missing.as_os_str());
    assert_eq!(metadata.status, MetadataStatus::Unavailable);
}

#[test]
fn worktree_git_types_unify_with_the_shared_made_remote_contract() {
    // These parameters only accept the `made_remote::git` types. Passing the
    // app types proves they are re-exports, not a second implementation.
    fn remote_command(_: made_remote::git::GitCommand) {}
    fn remote_metadata(_: made_remote::git::WorktreeMetadata) {}
    fn remote_status(_: made_remote::git::GitStatusRead) {}

    remote_command(GitCommand::ShowToplevel);
    remote_metadata(made_app::worktree::WorktreeMetadata::unknown(
        "compatibility",
    ));
    remote_status(GitStatusRead::Failed {
        reason: String::new(),
    });
}

#[test]
fn git_argument_allowlist_contains_only_read_commands() {
    assert_eq!(GitCommand::ALL.len(), READ_ONLY_GIT_ARGUMENTS.len());
    for command in GitCommand::ALL {
        assert!(
            is_read_only_git_args(command.args()),
            "{} is not in the allowlist",
            command.label()
        );
        assert!(READ_ONLY_GIT_ARGUMENTS.contains(&command.args()));
    }

    let forbidden: &[&[&str]] = &[
        &["worktree", "add", "/tmp/x"],
        &["worktree", "remove", "/tmp/x"],
        &["worktree", "merge", "main"],
        &["worktree", "prune"],
        &["merge", "main"],
    ];
    for args in forbidden {
        assert!(!is_read_only_git_args(args));
    }
    const { assert!(!WORKTREE_MANAGEMENT_AVAILABLE) };
}

#[test]
fn detached_head_is_reported_without_a_branch_name() {
    if isolated("detached_head_is_reported_without_a_branch_name") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    init_repo(&main);
    run_git(&main, &["checkout", "-q", "--detach"]);

    let metadata = runner().read_metadata(&main);
    assert_eq!(metadata.status, MetadataStatus::Known);
    assert!(metadata.detached);
    assert!(metadata.branch.is_none());
    assert!(metadata.header_label().contains("detached HEAD"));
}

#[test]
fn detached_metadata_reads_an_eight_character_id_and_subject() {
    if isolated("detached_metadata_reads_an_eight_character_id_and_subject") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    init_repo(&main);
    run_git(
        &main,
        &["commit", "--allow-empty", "-q", "-m", "Fix the header"],
    );
    run_git(&main, &["checkout", "-q", "--detach"]);

    let abbrev = run_git(&main, &["rev-parse", "--short=8", "HEAD"]);
    let metadata = runner().read_metadata(&main);
    assert_eq!(metadata.status, MetadataStatus::Known);
    assert!(metadata.detached);
    assert!(metadata.branch.is_none());
    assert_eq!(metadata.commit_abbrev.as_deref(), Some(abbrev.as_str()));
    let id: String = abbrev.chars().take(8).collect();
    assert_eq!(id.chars().count(), 8);
    assert!(abbrev.starts_with(&id));
    assert_eq!(metadata.commit_subject.as_deref(), Some("Fix the header"));
}

#[test]
fn empty_commit_subject_is_read_as_empty() {
    if isolated("empty_commit_subject_is_read_as_empty") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    init_repo(&main);
    run_git(
        &main,
        &[
            "commit",
            "--allow-empty",
            "--allow-empty-message",
            "-q",
            "-m",
            "",
        ],
    );
    run_git(&main, &["checkout", "-q", "--detach"]);

    let metadata = runner().read_metadata(&main);
    assert!(metadata.detached);
    assert!(metadata
        .commit_abbrev
        .as_deref()
        .is_some_and(|id| { id.chars().count() >= 8 }));
    assert_eq!(metadata.commit_subject.as_deref(), Some(""));
}

fn row_letters(snapshot: &made_app::worktree::GitStatusSnapshot, name: &str) -> Vec<char> {
    snapshot
        .groups
        .iter()
        .flat_map(|group| group.rows.iter())
        .filter(|row| row.relative.ends_with(name))
        .map(|row| row.letter)
        .collect()
}

#[test]
fn status_of_a_temp_repo_groups_changes_and_hides_ignored_files() {
    if isolated("status_of_a_temp_repo_groups_changes_and_hides_ignored_files") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    init_repo(&main);
    fs::write(main.join("tracked.txt"), "one\n").unwrap();
    fs::write(main.join("gone.txt"), "gone\n").unwrap();
    run_git(&main, &["add", "tracked.txt", "gone.txt"]);
    run_git(&main, &["commit", "-q", "-m", "tracked"]);

    fs::write(main.join("tracked.txt"), "one\nstaged\n").unwrap();
    run_git(&main, &["add", "tracked.txt"]);
    fs::write(main.join("tracked.txt"), "one\nstaged\nunstaged\n").unwrap();
    fs::write(main.join("fresh.txt"), "new\n").unwrap();
    fs::write(main.join("skip.log"), "ignored\n").unwrap();
    fs::write(main.join(".gitignore"), "*.log\n").unwrap();
    fs::create_dir(main.join("vendor")).unwrap();
    fs::write(main.join("vendor").join("lib.txt"), "dep\n").unwrap();
    run_git(&main, &["mv", "README.md", "renamed.md"]);
    fs::remove_file(main.join("gone.txt")).unwrap();

    let canonical = fs::canonicalize(&main).unwrap();
    let GitStatusRead::Ready(snapshot) = runner().read_status(&main, Some(&canonical)) else {
        panic!("status should be ready");
    };
    let titles: Vec<_> = snapshot.groups.iter().map(|group| group.title).collect();
    assert!(titles.contains(&GROUP_STAGED));
    assert!(titles.contains(&GROUP_CHANGES));
    assert!(titles.contains(&GROUP_UNTRACKED));
    assert!(!titles.contains(&GROUP_MERGE));
    let partial = row_letters(&snapshot, "tracked.txt");
    assert!(partial.contains(&'M'));
    assert_eq!(partial.iter().filter(|letter| **letter == 'M').count(), 2);
    assert!(row_letters(&snapshot, "renamed.md").contains(&'R'));
    assert!(row_letters(&snapshot, "gone.txt").contains(&'D'));
    assert!(row_letters(&snapshot, "fresh.txt").contains(&'U'));
    assert!(snapshot.groups.iter().any(|group| {
        group.title == GROUP_UNTRACKED
            && group.rows.iter().any(|row| {
                row.relative.ends_with("lib.txt") && !row.is_directory && row.letter == 'U'
            })
    }));
    assert!(row_letters(&snapshot, "skip.log").is_empty());
    let vendor = snapshot
        .folders
        .get(&canonical.join("vendor"))
        .expect("untracked directory is a folder dot");
    assert_eq!(vendor.single(), Some(ChangeKind::New));
}

#[test]
fn new_files_in_tracked_and_untracked_directories_are_marked_and_ignored_paths_are_not() {
    if isolated(
        "new_files_in_tracked_and_untracked_directories_are_marked_and_ignored_paths_are_not",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    init_repo(&main);
    fs::create_dir(main.join("tracked")).unwrap();
    fs::create_dir(main.join("edited")).unwrap();
    fs::write(main.join("tracked").join("keep.txt"), "keep\n").unwrap();
    fs::write(main.join("edited").join("keep.txt"), "keep\n").unwrap();
    fs::write(main.join(".gitignore"), "*.log\n").unwrap();
    run_git(
        &main,
        &["add", "tracked/keep.txt", "edited/keep.txt", ".gitignore"],
    );
    run_git(&main, &["commit", "-q", "-m", "tracked dirs"]);
    fs::write(main.join("tracked").join("fresh.txt"), "new\n").unwrap();
    fs::create_dir(main.join("newdir")).unwrap();
    fs::write(main.join("newdir").join("inside.txt"), "nested\n").unwrap();
    fs::create_dir(main.join("ignored")).unwrap();
    fs::write(main.join("ignored").join("skip.log"), "secret\n").unwrap();
    fs::write(main.join("edited").join("keep.txt"), "changed\n").unwrap();
    fs::write(main.join("gone.txt"), "gone\n").unwrap();
    run_git(&main, &["add", "gone.txt"]);
    run_git(&main, &["commit", "-q", "-m", "gone"]);
    fs::remove_file(main.join("gone.txt")).unwrap();

    let canonical = fs::canonicalize(&main).unwrap();
    let GitStatusRead::Ready(snapshot) = runner().read_status(&main, Some(&canonical)) else {
        panic!("status should be ready");
    };
    let fresh = snapshot
        .groups
        .iter()
        .flat_map(|group| group.rows.iter())
        .find(|row| row.relative.ends_with("fresh.txt"))
        .expect("new file in a tracked directory");
    assert_eq!(fresh.letter, 'U');
    assert!(!fresh.is_directory);
    let inside = snapshot
        .groups
        .iter()
        .flat_map(|group| group.rows.iter())
        .find(|row| row.relative.ends_with("inside.txt"))
        .expect("file inside an untracked directory");
    assert_eq!(inside.letter, 'U');
    assert!(!inside.is_directory);
    assert!(row_letters(&snapshot, "skip.log").is_empty());
    assert!(row_letters(&snapshot, "keep.txt").contains(&'M'));
    assert!(row_letters(&snapshot, "gone.txt").contains(&'D'));
    assert_eq!(
        snapshot
            .folders
            .get(&canonical.join("tracked"))
            .expect("tracked parent")
            .single(),
        Some(ChangeKind::New)
    );
    assert_eq!(
        snapshot
            .folders
            .get(&canonical.join("newdir"))
            .expect("untracked parent")
            .single(),
        Some(ChangeKind::New)
    );
    assert_eq!(
        snapshot
            .folders
            .get(&canonical.join("edited"))
            .expect("modified parent")
            .single(),
        Some(ChangeKind::Modified)
    );
    assert!(!snapshot.folders.contains_key(&canonical.join("ignored")));
}

#[test]
fn subdirectory_status_uses_cwd_and_pathspec_dot() {
    if isolated("subdirectory_status_uses_cwd_and_pathspec_dot") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    init_repo(&main);
    let sub = main.join("sub");
    fs::create_dir(&sub).unwrap();
    fs::create_dir(sub.join("nested")).unwrap();
    fs::write(sub.join("nested").join("inside.txt"), "in\n").unwrap();
    run_git(&main, &["add", "sub/nested/inside.txt"]);
    run_git(&main, &["commit", "-q", "-m", "inside"]);
    fs::write(main.join("outside.txt"), "out\n").unwrap();
    fs::write(sub.join("nested").join("inside.txt"), "changed\n").unwrap();
    fs::write(sub.join("extra.txt"), "extra\n").unwrap();

    let toplevel = fs::canonicalize(&main).unwrap();
    let sub_root = fs::canonicalize(&sub).unwrap();
    let GitStatusRead::Ready(snapshot) = runner().read_status(&sub_root, Some(&toplevel)) else {
        panic!("subdirectory status should be ready");
    };
    let relatives: Vec<_> = snapshot
        .groups
        .iter()
        .flat_map(|group| group.rows.iter().map(|row| row.relative.clone()))
        .collect();
    assert!(relatives.iter().any(|path| path.ends_with("inside.txt")));
    assert!(relatives.iter().any(|path| path.ends_with("extra.txt")));
    assert!(!relatives.iter().any(|path| path.ends_with("outside.txt")));
    assert!(snapshot
        .groups
        .iter()
        .flat_map(|group| group.rows.iter())
        .all(|row| row.path.starts_with(&sub_root)));
    let mark = snapshot
        .folders
        .get(&sub_root.join("nested"))
        .expect("collapsed nested folder is marked from the full status list");
    assert_eq!(mark.single(), Some(ChangeKind::Modified));
}

#[test]
fn conflicted_merge_is_grouped_as_merge_changes() {
    if isolated("conflicted_merge_is_grouped_as_merge_changes") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    init_repo(&main);
    fs::write(main.join("clash.txt"), "base\n").unwrap();
    run_git(&main, &["add", "clash.txt"]);
    run_git(&main, &["commit", "-q", "-m", "base"]);
    run_git(&main, &["checkout", "-q", "-b", "other"]);
    fs::write(main.join("clash.txt"), "left\n").unwrap();
    run_git(&main, &["commit", "-q", "-am", "left"]);
    run_git(&main, &["checkout", "-q", "main"]);
    fs::write(main.join("clash.txt"), "right\n").unwrap();
    run_git(&main, &["commit", "-q", "-am", "right"]);
    let merge = Command::new("git")
        .arg("-C")
        .arg(&main)
        .args(["merge", "--no-commit", "--no-ff", "other"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        !merge.status.success(),
        "expected a conflict: {}",
        String::from_utf8_lossy(&merge.stderr)
    );

    let canonical = fs::canonicalize(&main).unwrap();
    let GitStatusRead::Ready(snapshot) = runner().read_status(&main, Some(&canonical)) else {
        panic!("conflict status should be ready");
    };
    assert_eq!(snapshot.groups[0].title, GROUP_MERGE);
    assert!(row_letters(&snapshot, "clash.txt").contains(&'C'));
    assert!(!snapshot.groups.iter().skip(1).any(|group| group
        .rows
        .iter()
        .any(|row| row.relative.ends_with("clash.txt"))));
}

#[test]
fn missing_directory_is_unknown_and_never_panics() {
    if isolated("missing_directory_is_unknown_and_never_panics") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let missing: PathBuf = temp.path().join("missing");
    let metadata = runner().read_metadata(&missing);
    assert_eq!(metadata.status, MetadataStatus::Unknown);
    assert!(metadata
        .reason
        .as_deref()
        .is_some_and(|reason| reason.contains("cannot inspect")));
}

/// What a git of [`gated_git`] waits for until the test lets it go on, five
/// minutes at most. It opens at the end of its test, however that ends:
/// declared after what it holds up, it is dropped first.
#[cfg(unix)]
struct Gate(PathBuf);

#[cfg(unix)]
impl Gate {
    fn of(temp: &Path) -> Self {
        Self(temp.join("gate-open"))
    }

    /// Shell that waits for the gate in `temp`.
    fn wait(temp: &Path) -> String {
        format!(
            "n=0; while [ -d '{0}' ] && [ ! -e '{0}/gate-open' ] && [ $n -lt 3000 ]; do sleep 0.1; n=$((n+1)); done; [ -d '{0}' ] || exit 1",
            temp.display()
        )
    }

    fn open(&self) {
        fs::write(&self.0, "").unwrap();
    }
}

#[cfg(unix)]
impl Drop for Gate {
    fn drop(&mut self) {
        let _ = fs::write(&self.0, "");
    }
}

/// A git whose commands that match `pattern` say in `started` that they run
/// and wait for the gate in `temp`.
#[cfg(unix)]
fn gated_git(temp: &Path, pattern: &str) -> PathBuf {
    script_in(
        temp,
        "gated-git",
        &format!(
            "#!/bin/sh\ncase \"$*\" in {pattern}) echo \"$*\" >> '{}'; {} ;; esac\nexec git \"$@\"\n",
            temp.join("started").display(),
            Gate::wait(temp)
        ),
    )
}

/// What a script wrote to `file`, once it did.
#[cfg(unix)]
fn written(file: &Path) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let text = fs::read_to_string(file).unwrap_or_default();
        if !text.trim().is_empty() {
            return text.trim().to_owned();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "nothing was written to {}",
            file.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The process was killed: dead, or a zombie waiting to be reaped, which takes
/// the system a moment.
#[cfg(unix)]
fn assert_killed(pid: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let state = Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .unwrap_or_default();
        if state.is_empty() || state.starts_with('Z') {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the write's child was still running after quitting: {state:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Far more than a request takes, and far less than it would take behind a
/// [`Gate`].
#[cfg(unix)]
const NOT_BLOCKED: Duration = Duration::from_secs(20);

#[cfg(unix)]
fn script_in(directory: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = directory.join(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[cfg(unix)]
#[test]
fn spawn_and_git_failures_keep_their_os_stderr_and_exit_details() {
    if isolated("spawn_and_git_failures_keep_their_os_stderr_and_exit_details") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("plain");
    fs::create_dir(&directory).unwrap();
    let failing = script_in(
        temp.path(),
        "failing.sh",
        "#!/bin/sh\nprintf boom >&2\nexit 3\n",
    );

    let metadata = GitRunner::with_program(&failing).read_metadata(&directory);
    assert_eq!(metadata.status, MetadataStatus::Unknown);
    assert_eq!(
        metadata.reason.as_deref(),
        Some("not a git repository or git failed: boom")
    );
    let status = GitRunner::with_program(&failing).read_status(&directory, None);
    assert_eq!(
        status,
        GitStatusRead::Failed {
            reason: "git exited with 3: boom".to_owned()
        }
    );

    let missing = temp.path().join("missing-git-binary");
    let metadata = GitRunner::with_program(&missing).read_metadata(&directory);
    assert_eq!(metadata.status, MetadataStatus::Unavailable);
    let reason = metadata.reason.as_deref().unwrap();
    assert!(reason.contains("could not run git"));
    assert!(
        reason.to_lowercase().contains("no such file")
            || reason.to_lowercase().contains("cannot find"),
        "the spawn OS reason is preserved: {reason}"
    );

    let non_executable = script_in(temp.path(), "non-executable.sh", "#!/bin/sh\nexit 0\n");
    fs::set_permissions(&non_executable, fs::Permissions::from_mode(0o600)).unwrap();
    let metadata = GitRunner::with_program(&non_executable).read_metadata(&directory);
    assert_eq!(metadata.status, MetadataStatus::Unavailable);
    assert!(metadata
        .reason
        .as_deref()
        .is_some_and(|reason| reason.to_lowercase().contains("permission denied")));
}

#[cfg(unix)]
#[test]
fn local_runner_keeps_unbounded_output_and_deadline_behavior() {
    if isolated("local_runner_keeps_unbounded_output_and_deadline_behavior") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let large = script_in(
        temp.path(),
        "large-status.sh",
        "#!/bin/sh\ncase \"$*\" in *--get-regexp*) exit 1 ;; esac\ndd if=/dev/zero bs=2097153 count=1 2>/dev/null | tr '\\0' 'a'\n",
    );
    let slow = script_in(
        temp.path(),
        "slow-status.sh",
        "#!/bin/sh\ncase \"$*\" in *--get-regexp*) exit 1 ;; esac\nsleep 0.3\nprintf '?? local.txt\\0'\n",
    );

    let local = GitRunner::with_program(&large);
    assert_eq!(local.limits(), GitLimits::UNBOUNDED);
    assert!(matches!(
        local.read_status(temp.path(), None),
        GitStatusRead::Ready(_)
    ));

    let remote = made_remote::git::GitRunner::with_limits(
        &slow,
        made_remote::git::GitLimits {
            deadline: Some(Duration::from_millis(50)),
            max_output_bytes: None,
        },
    );
    assert!(matches!(
        remote.read_status(temp.path(), None),
        GitStatusRead::Failed { reason } if reason.contains("deadline")
    ));
    let GitStatusRead::Ready(snapshot) =
        GitRunner::with_program(&slow).read_status(temp.path(), None)
    else {
        panic!("the local compatibility runner must not inherit the remote deadline");
    };
    assert!(snapshot
        .groups
        .iter()
        .flat_map(|group| &group.rows)
        .any(|row| row.relative.ends_with("local.txt")));
}

// open-workspace-redesign: the Open workspace screen's bounded, off-thread,
// read-only worktree list and change counts.

use made_app::open_workspace::{CountsState, GitState, WorktreeItem};
use made_app::worktree::{ChangeCounts, WorktreeReadUpdate, WorktreeReads};

/// A repository at `made` with linked worktrees `made-wt/feature-a` (branch
/// `feature-a`) and `made-wt/fix` (detached). Returns canonical paths.
fn repository_with_worktrees(temp: &tempfile::TempDir) -> (PathBuf, PathBuf, PathBuf) {
    let main = temp.path().join("made");
    init_repo(&main);
    fs::create_dir_all(main.join("crates")).unwrap();
    let feature = temp.path().join("made-wt").join("feature-a");
    let fix = temp.path().join("made-wt").join("fix");
    run_git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature-a",
            feature.to_str().unwrap(),
        ],
    );
    run_git(
        &main,
        &["worktree", "add", "-q", "--detach", fix.to_str().unwrap()],
    );
    (
        fs::canonicalize(main).unwrap(),
        fs::canonicalize(feature).unwrap(),
        fs::canonicalize(fix).unwrap(),
    )
}

fn worktree_paths(state: &GitState) -> Vec<PathBuf> {
    match state {
        GitState::Repository { worktrees, .. } => {
            worktrees.iter().map(|item| item.path.clone()).collect()
        }
        GitState::NoRepository => Vec::new(),
    }
}

fn toplevel(state: &GitState) -> Option<&Path> {
    match state {
        GitState::Repository { toplevel, .. } => Some(toplevel),
        GitState::NoRepository => None,
    }
}

fn head_commit(directory: &Path) -> String {
    run_git(directory, &["rev-parse", "HEAD"])
}

#[test]
fn repository_root_lists_main_first_then_linked_worktrees() {
    if isolated("repository_root_lists_main_first_then_linked_worktrees") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (main, feature, fix) = repository_with_worktrees(&temp);
    let state = runner().read_open_workspace_target(&main);
    assert_eq!(toplevel(&state), Some(main.as_path()));
    let GitState::Repository {
        worktrees, counts, ..
    } = &state
    else {
        panic!("a repository");
    };
    let short: String = head_commit(&fix).chars().take(8).collect();
    assert_eq!(
        worktrees,
        &vec![
            WorktreeItem {
                path: main.clone(),
                label: Some("main".to_owned()),
                missing: false,
                counts: CountsState::Pending,
            },
            WorktreeItem {
                path: feature,
                label: Some("feature-a".to_owned()),
                missing: false,
                counts: CountsState::Pending,
            },
            WorktreeItem {
                path: fix,
                label: Some(short),
                missing: false,
                counts: CountsState::Pending,
            },
        ]
    );
    assert_eq!(*counts, CountsState::Pending);
}

#[test]
fn a_linked_worktree_root_reads_the_same_list_as_the_main_root() {
    if isolated("a_linked_worktree_root_reads_the_same_list_as_the_main_root") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (main, feature, _) = repository_with_worktrees(&temp);
    let from_main = runner().read_open_workspace_target(&main);
    let from_linked = runner().read_open_workspace_target(&feature);
    assert_eq!(toplevel(&from_linked), Some(feature.as_path()));
    assert_eq!(worktree_paths(&from_linked), worktree_paths(&from_main));
    assert_eq!(worktree_paths(&from_linked)[0], main, "main first");
    match (&from_main, &from_linked) {
        (GitState::Repository { worktrees: a, .. }, GitState::Repository { worktrees: b, .. }) => {
            assert_eq!(a, b)
        }
        _ => panic!("both are repositories"),
    }
}

#[test]
fn subdirectory_single_worktree_and_non_repository_targets() {
    if isolated("subdirectory_single_worktree_and_non_repository_targets") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (main, _, _) = repository_with_worktrees(&temp);
    // A subdirectory reports its working tree's top level, not itself.
    let sub = runner().read_open_workspace_target(&main.join("crates"));
    assert_eq!(toplevel(&sub), Some(main.as_path()));

    let single = temp.path().join("single");
    init_repo(&single);
    let single = fs::canonicalize(single).unwrap();
    let state = runner().read_open_workspace_target(&single);
    assert_eq!(toplevel(&state), Some(single.as_path()));
    assert_eq!(worktree_paths(&state), vec![single.clone()]);

    let plain = temp.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    assert_eq!(
        runner().read_open_workspace_target(&plain),
        GitState::NoRepository
    );
    assert_eq!(
        GitRunner::with_program(temp.path().join("missing-git")).read_open_workspace_target(&main),
        GitState::NoRepository,
        "git missing degrades to no indicator"
    );
    assert_eq!(
        GitRunner::with_program(temp.path().join("missing-git")).read_change_counts(&main),
        CountsState::Failed
    );
}

#[test]
fn a_deleted_linked_worktree_is_missing() {
    if isolated("a_deleted_linked_worktree_is_missing") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (main, feature, _) = repository_with_worktrees(&temp);
    fs::remove_dir_all(&feature).unwrap();
    let GitState::Repository { worktrees, .. } = runner().read_open_workspace_target(&main) else {
        panic!("a repository");
    };
    assert_eq!(worktrees.len(), 3);
    assert!(!worktrees[0].missing);
    assert!(worktrees[1].missing, "{worktrees:?}");
    assert!(!worktrees[2].missing);
}

#[test]
fn change_counts_cover_the_whole_working_tree_with_the_grouped_classification() {
    if isolated("change_counts_cover_the_whole_working_tree_with_the_grouped_classification") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (main, feature, _) = repository_with_worktrees(&temp);
    fs::write(main.join(".gitignore"), "*.log\n").unwrap();
    fs::write(main.join("a.txt"), "a\n").unwrap();
    fs::write(main.join("crates").join("b.txt"), "b\n").unwrap();
    run_git(&main, &["add", ".gitignore", "a.txt", "crates/b.txt"]);
    run_git(&main, &["commit", "-q", "-m", "tracked"]);
    // Partially staged: once staged, once modified.
    fs::write(main.join("a.txt"), "a2\n").unwrap();
    run_git(&main, &["add", "a.txt"]);
    fs::write(main.join("a.txt"), "a3\n").unwrap();
    // A change outside the `crates` subfolder still counts.
    fs::write(main.join("README.md"), "changed\n").unwrap();
    fs::write(main.join("crates").join("b.txt"), "b2\n").unwrap();
    fs::write(main.join("build.log"), "ignored\n").unwrap();
    for index in 0..4 {
        fs::write(feature.join(format!("new-{index}.txt")), "n\n").unwrap();
    }

    assert_eq!(
        runner().read_change_counts(&main),
        CountsState::Ready(ChangeCounts {
            conflicted: 0,
            staged: 1,
            modified: 3,
            untracked: 0,
        })
    );
    assert_eq!(
        runner().read_change_counts(&feature),
        CountsState::Ready(ChangeCounts {
            untracked: 4,
            ..ChangeCounts::default()
        })
    );
    let clean = temp.path().join("clean");
    init_repo(&clean);
    assert_eq!(
        runner().read_change_counts(&clean),
        CountsState::Ready(ChangeCounts::default())
    );
}

/// Updates of `generation` until its target and `counts` count updates came.
fn collect(reads: &mut WorktreeReads, counts: usize) -> Vec<WorktreeReadUpdate> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut updates = Vec::new();
    loop {
        updates.extend(reads.poll());
        let targets = updates
            .iter()
            .filter(|update| matches!(update, WorktreeReadUpdate::Target { .. }))
            .count();
        let counted = updates
            .iter()
            .filter(|update| matches!(update, WorktreeReadUpdate::Counts { .. }))
            .count();
        if targets == 1 && counted == counts {
            return updates;
        }
        assert!(std::time::Instant::now() < deadline, "{updates:?}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn off_thread_reads_count_every_listed_worktree_or_only_the_toplevel() {
    if isolated("off_thread_reads_count_every_listed_worktree_or_only_the_toplevel") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (main, feature, fix) = repository_with_worktrees(&temp);
    let mut reads = WorktreeReads::new(runner());
    reads.request(1, main.clone());
    let updates = collect(&mut reads, 3);
    let mut counted: Vec<_> = updates
        .iter()
        .filter_map(|update| match update {
            WorktreeReadUpdate::Counts {
                generation, path, ..
            } => {
                assert_eq!(*generation, 1);
                Some(path.clone())
            }
            WorktreeReadUpdate::Target { .. } => None,
        })
        .collect();
    counted.sort();
    let mut expected = vec![main.clone(), feature, fix];
    expected.sort();
    assert_eq!(counted, expected);

    // A subdirectory shows no list: only its working tree is counted.
    reads.request(2, main.join("crates"));
    let updates = collect(&mut reads, 1);
    assert!(updates.iter().any(|update| matches!(
        update,
        WorktreeReadUpdate::Counts { generation: 2, path, .. } if *path == main
    )));
}

#[cfg(unix)]
#[test]
fn stale_generations_are_discarded() {
    if isolated("stale_generations_are_discarded") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (main, _, _) = repository_with_worktrees(&temp);
    let plain = temp.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    // Reads of the repository are slow; the plain folder answers at once.
    let slow_git = script_in(
        temp.path(),
        "slow-git",
        &format!(
            "#!/bin/sh\nprev=\nfor arg in \"$@\"; do [ \"$prev\" = -C ] && dir=$arg; prev=$arg; done\ncase \"$dir\" in {main}|{main}/*) sleep 1 ;; esac\nexec git \"$@\"\n",
            main = main.display()
        ),
    );
    let mut reads = WorktreeReads::new(GitRunner::with_program(&slow_git));
    reads.request(1, main.clone());
    reads.request(2, plain.clone());
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    let mut updates = Vec::new();
    while std::time::Instant::now() < deadline {
        updates.extend(reads.poll());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        updates,
        vec![WorktreeReadUpdate::Target {
            generation: 2,
            state: GitState::NoRepository,
        }],
        "the late repository read is discarded"
    );
}

#[cfg(unix)]
#[test]
fn the_screen_reads_issue_only_read_only_git_arguments() {
    if isolated("the_screen_reads_issue_only_read_only_git_arguments") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (main, feature, _) = repository_with_worktrees(&temp);
    let log = temp.path().join("git-args.log");
    let logging_git = script_in(
        temp.path(),
        "logging-git",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n",
            log.display()
        ),
    );
    let runner = GitRunner::with_program(&logging_git);
    let mut reads = WorktreeReads::new(runner.clone());
    reads.request(1, main.clone());
    collect(&mut reads, 3);
    reads.request(2, feature.clone());
    collect(&mut reads, 3);
    let _ = runner.read_open_workspace_target(&main.join("crates"));
    let _ = runner.read_change_counts(&main);

    let logged = fs::read_to_string(&log).unwrap();
    assert!(!logged.is_empty());
    for line in logged.lines() {
        // The forced read-only configuration (and, for status, the disabled
        // filter drivers), `-C <directory>`, then the fixed argument vector.
        let (settings, rest) = line.split_once(" -C ").expect(line);
        assert!(
            settings.starts_with(
                "-c core.fsmonitor=false -c log.showSignature=false -c protocol.allow=never "
            ),
            "{line}"
        );
        assert!(settings
            .strip_prefix("-c ")
            .expect(line)
            .split(" -c ")
            .all(|setting| !setting.is_empty() && !setting.contains(' ')));
        let args = READ_ONLY_GIT_ARGUMENTS
            .iter()
            .find(|args| rest.ends_with(&format!(" {}", args.join(" "))));
        assert!(args.is_some(), "not a read-only git invocation: {line}");
    }
    assert!(logged.contains("worktree list --porcelain"));
    assert!(logged.contains("status --porcelain=v1"));
    assert!(logged.contains("config --show-scope --name-only --get-regexp"));
}

/// Drive the screen model with the real reader until the target and its
/// counts are applied.
fn read_into(model: &mut made_app::open_workspace::OpenWorkspace, reads: &mut WorktreeReads) {
    let request = model.sync().expect("target changed");
    reads.request(request.generation, request.target);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        for update in reads.poll() {
            match update {
                WorktreeReadUpdate::Target { generation, state } => {
                    model.apply_git(generation, state);
                }
                WorktreeReadUpdate::Counts {
                    generation,
                    path,
                    counts,
                } => {
                    model.apply_counts(generation, &path, counts);
                }
            }
        }
        let pending = match model.git_state() {
            None => true,
            Some(GitState::NoRepository) => false,
            Some(GitState::Repository {
                counts, worktrees, ..
            }) => {
                if model.worktrees_shown() {
                    worktrees
                        .iter()
                        .any(|item| !item.missing && item.counts == CountsState::Pending)
                } else {
                    *counts == CountsState::Pending
                }
            }
        };
        if !pending {
            return;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn the_screen_preselects_the_navigated_working_tree_from_real_reads() {
    if isolated("the_screen_preselects_the_navigated_working_tree_from_real_reads") {
        return;
    }
    use made_app::open_workspace::OpenWorkspace;

    let temp = tempfile::tempdir().unwrap();
    let (main, feature, _) = repository_with_worktrees(&temp);
    fs::write(feature.join("new.txt"), "n\n").unwrap();
    let mut reads = WorktreeReads::new(runner());

    // Repository root: the root is preselected and is the effective path.
    let mut model = OpenWorkspace::new(made_app::integrations::PRODUCT, Vec::new(), None, &main);
    read_into(&mut model, &mut reads);
    assert!(model.git_indicator() && model.worktrees_shown());
    assert_eq!(model.worktree_selection(), Some(0));
    assert_eq!(model.effective_launch_path(), Some(main.clone()));
    assert_eq!(
        model.worktrees()[1].counts,
        CountsState::Ready(ChangeCounts {
            untracked: 1,
            ..ChangeCounts::default()
        })
    );
    assert_eq!(
        model.worktrees()[0].counts,
        CountsState::Ready(ChangeCounts::default())
    );

    // Pasted linked worktree root: that worktree, not the main root.
    model
        .local_picker_mut()
        .unwrap()
        .navigate_to(&feature.to_string_lossy())
        .unwrap();
    read_into(&mut model, &mut reads);
    assert!(model.worktrees_shown());
    assert_eq!(model.worktrees()[0].path, main);
    assert_eq!(model.worktree_selection(), Some(1));
    assert_eq!(model.effective_launch_path(), Some(feature.clone()));

    // Subdirectory: indicator and the working tree's counts, no list.
    model
        .local_picker_mut()
        .unwrap()
        .navigate_to(&main.join("crates").to_string_lossy())
        .unwrap();
    read_into(&mut model, &mut reads);
    assert!(model.git_indicator() && !model.worktrees_shown());
    assert_eq!(model.effective_launch_path(), Some(main.join("crates")));
    assert!(matches!(
        model.git_state(),
        Some(GitState::Repository {
            counts: CountsState::Ready(_),
            ..
        })
    ));
}

#[cfg(unix)]
#[test]
fn rapid_target_changes_run_one_git_process_at_a_time() {
    if isolated("rapid_target_changes_run_one_git_process_at_a_time") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let log = temp.path().join("runs.log");
    // Every read takes a while and logs when it starts and ends.
    let slow_git = script_in(
        temp.path(),
        "slow-git",
        &format!(
            "#!/bin/sh\necho start >> '{log}'\nsleep 0.2\necho end >> '{log}'\nexit 1\n",
            log = log.display()
        ),
    );
    let mut reads = WorktreeReads::new(GitRunner::with_program(&slow_git));
    // Holding Down: one target change per frame.
    let requesting = std::time::Instant::now();
    for generation in 1..=30 {
        reads.request(generation, temp.path().join(format!("dir-{generation}")));
        std::thread::sleep(Duration::from_millis(5));
    }
    // Each read holds the single worker for at least 200 ms, so a latest-wins
    // slot starts at most one read per 200 ms while requests arrive, plus the
    // final one. A loaded runner stretches the request loop, not this bound's
    // meaning: a backlog would still start one read per request.
    let span = requesting.elapsed().as_millis();
    let max_runs = usize::try_from(span / 200 + 2).unwrap();
    assert!(max_runs < 30, "the request loop took {span} ms");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut updates = Vec::new();
    while !updates
        .iter()
        .any(|update| matches!(update, WorktreeReadUpdate::Target { generation: 30, .. }))
    {
        assert!(std::time::Instant::now() < deadline, "{updates:?}");
        updates.extend(reads.poll());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        updates,
        vec![WorktreeReadUpdate::Target {
            generation: 30,
            state: GitState::NoRepository,
        }]
    );
    // Give stray workers, if any, time to log.
    std::thread::sleep(Duration::from_millis(500));
    let logged = fs::read_to_string(&log).unwrap();
    let (mut running, mut peak, mut runs) = (0i32, 0i32, 0);
    for line in logged.lines() {
        if line == "start" {
            running += 1;
            runs += 1;
            peak = peak.max(running);
        } else {
            running -= 1;
        }
    }
    assert_eq!(peak, 1, "git reads overlapped:\n{logged}");
    assert!(
        runs <= max_runs,
        "superseded targets kept forking git: {runs} runs in a {span} ms request loop"
    );
}

#[cfg(unix)]
#[test]
fn local_screen_reads_never_run_a_repository_fsmonitor_hook() {
    if isolated("local_screen_reads_never_run_a_repository_fsmonitor_hook") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("repo");
    init_repo(&main);
    let marker = temp.path().join("marker");
    let hook = script_in(
        temp.path(),
        "hook.sh",
        &format!("#!/bin/sh\necho ran >> '{}'\n", marker.display()),
    );
    run_git(&main, &["config", "core.fsmonitor", hook.to_str().unwrap()]);
    fs::write(main.join("README.md"), "changed\n").unwrap();
    let main = fs::canonicalize(main).unwrap();
    let mut reads = WorktreeReads::new(runner());
    reads.request(1, main.clone());
    collect(&mut reads, 1);
    assert_eq!(
        runner().read_change_counts(&main),
        CountsState::Ready(ChangeCounts {
            modified: 1,
            ..ChangeCounts::default()
        })
    );
    let _ = runner().read_metadata(&main);
    assert!(matches!(
        runner().read_status(&main, Some(&main)),
        GitStatusRead::Ready(_)
    ));
    assert!(!marker.exists(), "the repository's fsmonitor hook ran");
}

// --- change diff reads (explorer-editing-and-git-actions, D1) -----------------

#[cfg(unix)]
mod diff_reads {
    use super::*;
    use made_app::worktree::{
        DiffContent, DiffRequest, DiffSide, GitDiffRead, GitDiffReads, GitGate,
    };
    use made_explorer::root_switch::RootGeneration;
    use std::time::Instant;

    fn request(side: DiffSide, path: &str) -> DiffRequest {
        DiffRequest {
            side,
            path: path.into(),
            original: None,
        }
    }

    fn gate(generation: u64, epoch: u64) -> GitGate {
        GitGate {
            generation: RootGeneration::new(generation),
            epoch,
        }
    }

    fn drain(
        reads: &mut GitDiffReads,
        current: GitGate,
        wait: Duration,
    ) -> Vec<made_app::worktree::GitDiffReply> {
        let deadline = Instant::now() + wait;
        let mut replies = Vec::new();
        while Instant::now() < deadline {
            replies.extend(reads.poll(current));
            if !replies.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        replies
    }

    #[test]
    fn the_diff_reads_are_read_only_allowlist_entries() {
        let diffs = [
            GitCommand::DiffStaged,
            GitCommand::DiffWorkingTree,
            GitCommand::DiffUntracked,
        ];
        assert_eq!(GitCommand::ALL.len(), 31);
        assert_eq!(GitCommand::ALL.len(), READ_ONLY_GIT_ARGUMENTS.len());
        for command in diffs {
            assert!(is_read_only_git_args(command.args()), "{}", command.label());
            assert!(READ_ONLY_GIT_ARGUMENTS.contains(&command.args()));
            assert!(command.args().contains(&"--no-ext-diff"));
            assert!(command.args().contains(&"--no-textconv"));
        }
        // Nothing else that writes or converts is in the set.
        for args in READ_ONLY_GIT_ARGUMENTS {
            let verb = args[0];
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
                .contains(&verb),
                "{args:?}"
            );
            // The only `restore` of the read set prints usage and changes nothing.
            assert!(verb != "restore" || *args == ["restore", "-h"], "{args:?}");
            // The object reads print types or one raw file content.
            assert!(
                verb != "cat-file"
                    || [&["cat-file", "--batch-check"][..], &["cat-file", "blob"]].contains(args),
                "{args:?}"
            );
        }
        for args in [
            &["diff", "--ext-diff", "--"][..],
            &["diff", "HEAD"],
            &["show", "HEAD"],
            &["apply", "--index", "p.patch"],
            &["checkout", "--", "a.txt"],
            &["restore", "--staged", "a.txt"],
            &["add", "-N", "a.txt"],
        ] {
            assert!(!is_read_only_git_args(args), "{args:?}");
        }
    }

    #[test]
    fn diff_reads_run_off_the_ui_thread_tagged_with_the_root_generation() {
        if crate::isolated_home::isolated(
            "diff_reads::diff_reads_run_off_the_ui_thread_tagged_with_the_root_generation",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = fs::canonicalize({
            let main = temp.path().join("main");
            init_repo(&main);
            fs::write(main.join("README.md"), "# changed\n").unwrap();
            main
        })
        .unwrap();
        // Diff reads wait; everything else is the real git.
        let slow_git = gated_git(temp.path(), "*' diff '*");
        let mut reads = GitDiffReads::new(GitRunner::with_program(&slow_git));
        let held = Gate::of(temp.path());
        let started = Instant::now();
        reads.request(
            gate(7, 0),
            main.clone(),
            request(DiffSide::WorkingTree, "README.md"),
        );
        assert!(
            started.elapsed() < NOT_BLOCKED,
            "requesting a diff blocked the caller"
        );
        assert!(
            reads.poll(gate(7, 0)).is_empty(),
            "the read is still running"
        );
        held.open();
        let replies = drain(&mut reads, gate(7, 0), Duration::from_secs(20));
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].generation, RootGeneration::new(7));
        assert_eq!(replies[0].epoch, 0);
        assert_eq!(
            replies[0].request,
            request(DiffSide::WorkingTree, "README.md")
        );
        let GitDiffRead::Ready(diff) = &replies[0].read else {
            panic!("{:?}", replies[0].read);
        };
        assert!(matches!(&diff.content, DiffContent::Text(hunks) if hunks.len() == 1));
    }

    #[test]
    fn replies_of_a_previous_root_or_connection_are_not_applied() {
        if crate::isolated_home::isolated(
            "diff_reads::replies_of_a_previous_root_or_connection_are_not_applied",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = fs::canonicalize({
            let main = temp.path().join("main");
            init_repo(&main);
            fs::write(main.join("README.md"), "# changed\n").unwrap();
            main
        })
        .unwrap();
        let mut reads = GitDiffReads::new(runner());
        let wait = Duration::from_millis(1500);

        // The root changed (generation 8) while the diff of generation 7 ran.
        reads.request(
            gate(7, 0),
            main.clone(),
            request(DiffSide::WorkingTree, "README.md"),
        );
        assert!(drain(&mut reads, gate(8, 0), wait).is_empty());
        // The connection changed (epoch 4) while the diff of epoch 3 ran.
        reads.request(
            gate(8, 3),
            main.clone(),
            request(DiffSide::WorkingTree, "README.md"),
        );
        assert!(drain(&mut reads, gate(8, 4), wait).is_empty());
        // Closing the diff drops the read in flight.
        reads.request(
            gate(9, 0),
            main.clone(),
            request(DiffSide::WorkingTree, "README.md"),
        );
        reads.clear();
        assert!(drain(&mut reads, gate(9, 0), wait).is_empty());
        // A matching generation and epoch is applied.
        reads.request(
            gate(9, 0),
            main.clone(),
            request(DiffSide::WorkingTree, "README.md"),
        );
        assert_eq!(
            drain(&mut reads, gate(9, 0), Duration::from_secs(20)).len(),
            1
        );
    }

    #[test]
    fn only_the_newest_diff_request_is_answered() {
        if crate::isolated_home::isolated("diff_reads::only_the_newest_diff_request_is_answered") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = fs::canonicalize({
            let main = temp.path().join("main");
            init_repo(&main);
            fs::write(main.join("README.md"), "# changed\n").unwrap();
            fs::write(main.join("new.txt"), "new\n").unwrap();
            main
        })
        .unwrap();
        let log = temp.path().join("started");
        let slow_git = gated_git(temp.path(), "*' diff '*");
        let mut reads = GitDiffReads::new(GitRunner::with_program(&slow_git));
        let held = Gate::of(temp.path());
        let current = gate(1, 0);
        reads.request(
            current,
            main.clone(),
            request(DiffSide::WorkingTree, "README.md"),
        );
        // Let the first read start, then click through two more rows.
        written(&log);
        reads.request(
            current,
            main.clone(),
            request(DiffSide::Staged, "README.md"),
        );
        reads.request(
            current,
            main.clone(),
            request(DiffSide::Untracked, "new.txt"),
        );
        held.open();
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut replies = Vec::new();
        while replies.is_empty() && Instant::now() < deadline {
            replies.extend(reads.poll(current));
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(900));
        replies.extend(reads.poll(current));
        assert_eq!(replies.len(), 1, "{replies:?}");
        assert_eq!(replies[0].request, request(DiffSide::Untracked, "new.txt"));
        let logged = fs::read_to_string(&log).unwrap();
        assert!(
            !logged.contains("--cached"),
            "the superseded staged read still ran: {logged}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn diff_reads_issue_only_allowlisted_invocations() {
        if crate::isolated_home::isolated(
            "diff_reads::diff_reads_issue_only_allowlisted_invocations",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = fs::canonicalize({
            let main = temp.path().join("main");
            init_repo(&main);
            fs::write(main.join("README.md"), "# changed\n").unwrap();
            fs::write(main.join("new.txt"), "new\n").unwrap();
            main
        })
        .unwrap();
        let log = temp.path().join("git-args.log");
        let logging_git = script_in(
            temp.path(),
            "logging-git",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n",
                log.display()
            ),
        );
        let runner = GitRunner::with_program(&logging_git);
        for (side, path) in [
            (DiffSide::Staged, "README.md"),
            (DiffSide::WorkingTree, "README.md"),
            (DiffSide::Untracked, "new.txt"),
        ] {
            assert!(matches!(
                runner.read_diff(&main, &request(side, path)),
                GitDiffRead::Ready(_)
            ));
        }
        let logged = fs::read_to_string(&log).unwrap();
        let mut diffs = 0;
        for line in logged.lines() {
            let (settings, rest) = line.split_once(" -C ").expect(line);
            assert!(
                settings.starts_with(
                    "-c core.fsmonitor=false -c log.showSignature=false -c protocol.allow=never "
                ),
                "{line}"
            );
            let args = READ_ONLY_GIT_ARGUMENTS
                .iter()
                .find(|args| {
                    rest.contains(&format!(" {} ", args.join(" ")))
                        || rest.ends_with(&format!(" {}", args.join(" ")))
                })
                .unwrap_or_else(|| panic!("not a read-only git invocation: {line}"));
            if args[0] == "diff" {
                diffs += 1;
                assert!(!line.contains("--ext-diff "), "{line}");
            }
        }
        assert_eq!(diffs, 3, "{logged}");
    }
}

#[cfg(unix)]
#[test]
fn the_recoverability_wrapper_issues_only_allowlisted_reads_and_answers_for_the_link() {
    if isolated("the_recoverability_wrapper_issues_only_allowlisted_reads_and_answers_for_the_link")
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = fs::canonicalize({
        let main = temp.path().join("main");
        init_repo(&main);
        fs::write(main.join("new.txt"), "new\n").unwrap();
        main
    })
    .unwrap();
    let log = temp.path().join("git-args.log");
    let logging_git = script_in(
        temp.path(),
        "logging-git",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n",
            log.display()
        ),
    );
    let runner = GitRunner::with_program(&logging_git);

    assert!(runner
        .read_recoverability(&main.join("README.md"))
        .is_recoverable());
    assert!(!runner
        .read_recoverability(&main.join("new.txt"))
        .is_recoverable());
    assert!(!runner.read_recoverability(Path::new("")).is_recoverable());

    let logged = fs::read_to_string(&log).unwrap();
    assert!(!logged.is_empty());
    for line in logged.lines() {
        let (settings, rest) = line.split_once(" -C ").expect(line);
        assert!(
            settings.starts_with(
                "-c core.fsmonitor=false -c log.showSignature=false -c protocol.allow=never "
            ),
            "{line}"
        );
        assert!(
            READ_ONLY_GIT_ARGUMENTS.iter().any(|args| {
                rest.contains(&format!(" {} ", args.join(" ")))
                    || rest.ends_with(&format!(" {}", args.join(" ")))
                    || rest.contains(&format!(" {}", args.join(" ")))
            }),
            "not a read-only git invocation: {line}"
        );
    }
    assert!(logged.contains(" ls-files -v -s -z -- "), "{logged}");
    assert!(logged.contains(" --ignored=matching "), "{logged}");
}

// --- branch reads and writes (explorer-editing-and-git-actions, E1) ---------------

#[cfg(unix)]
mod branch_ops {
    use super::*;
    use made_app::worktree::{
        is_branch_write_args, BranchBusy, BranchListRead, BranchOps, BranchOutcome, BranchReply,
        BranchWrite, GitGate, BRANCH_WRITE_ARGUMENTS,
    };
    use made_explorer::root_switch::RootGeneration;
    use std::time::Instant;

    fn gate(generation: u64, epoch: u64) -> GitGate {
        GitGate {
            generation: RootGeneration::new(generation),
            epoch,
        }
    }

    fn repository(temp: &Path) -> PathBuf {
        let main = temp.join("main");
        init_repo(&main);
        run_git(&main, &["branch", "feature"]);
        run_git(&main, &["branch", "fix-b"]);
        fs::canonicalize(main).unwrap()
    }

    fn drain(ops: &mut BranchOps, current: GitGate, wait: Duration) -> Vec<BranchReply> {
        let deadline = Instant::now() + wait;
        let mut replies = Vec::new();
        while Instant::now() < deadline {
            replies.extend(ops.poll(current));
            if !replies.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        replies
    }

    /// Replies until no write runs, however slow the host is.
    fn finished(ops: &mut BranchOps, current: GitGate) -> Vec<BranchReply> {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut replies = Vec::new();
        while ops.is_writing() {
            assert!(Instant::now() < deadline, "the write never ended");
            std::thread::sleep(Duration::from_millis(10));
            replies.extend(ops.poll(current));
        }
        replies
    }

    fn switch(name: &str) -> BranchWrite {
        BranchWrite::Switch { name: name.into() }
    }

    #[test]
    fn the_only_writes_are_the_branch_operations() {
        assert_eq!(BRANCH_WRITE_ARGUMENTS.len(), 5);
        for args in BRANCH_WRITE_ARGUMENTS {
            assert!(is_branch_write_args(args));
            assert!(!is_read_only_git_args(args));
            assert!(["switch", "branch"].contains(&args[0]));
        }
        for args in [
            &["branch", "-D", "x"][..],
            &["switch", "--force", "x"],
            &["reset", "--hard"],
            &["stash", "push"],
            &["commit", "-m", "x"],
        ] {
            assert!(!is_branch_write_args(args), "{args:?}");
            assert!(!is_read_only_git_args(args), "{args:?}");
        }
    }

    #[test]
    fn branch_reads_and_writes_run_off_the_ui_thread_with_one_write_at_a_time() {
        if crate::isolated_home::isolated(
            "branch_ops::branch_reads_and_writes_run_off_the_ui_thread_with_one_write_at_a_time",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        // A switch waits; everything else is the real git.
        let slow_git = gated_git(temp.path(), "*' switch '*");
        let mut ops = BranchOps::new(GitRunner::with_program(&slow_git))
            // No word of a write that takes long in between, however slow the
            // host is.
            .with_soft_deadline(Duration::from_secs(600));
        let held = Gate::of(temp.path());
        let current = gate(3, 0);
        let started = Instant::now();
        ops.request_list(current, main.clone());
        assert_eq!(ops.write(current, main.clone(), switch("feature")), Ok(()));
        assert!(
            started.elapsed() < NOT_BLOCKED,
            "requesting blocked the caller"
        );
        assert!(ops.is_writing());
        // No second write starts while one runs.
        assert_eq!(
            ops.write(current, main.clone(), switch("fix-b")),
            Err(BranchBusy)
        );
        let mut replies = drain(&mut ops, current, Duration::from_secs(20));
        held.open();
        let deadline = Instant::now() + Duration::from_secs(20);
        while replies.len() < 2 && Instant::now() < deadline {
            replies.extend(ops.poll(current));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!ops.is_writing());
        let BranchReply::List {
            generation,
            epoch,
            read,
        } = &replies[0]
        else {
            panic!("{replies:?}");
        };
        assert_eq!((*generation, *epoch), (RootGeneration::new(3), 0));
        let BranchListRead::Ready(list) = read else {
            panic!("{read:?}");
        };
        assert_eq!(list.current.as_deref(), Some("main"));
        let BranchReply::Write {
            generation,
            epoch,
            write,
            outcome,
        } = &replies[1]
        else {
            panic!("{replies:?}");
        };
        assert_eq!((*generation, *epoch), (RootGeneration::new(3), 0));
        assert_eq!(write, &switch("feature"));
        assert_eq!(outcome, &BranchOutcome::Done);
        assert_eq!(
            run_git(&main, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "feature"
        );
        // The next write is accepted once the first finished.
        assert_eq!(ops.write(current, main.clone(), switch("main")), Ok(()));
        assert_eq!(drain(&mut ops, current, Duration::from_secs(20)).len(), 1);
    }

    #[test]
    fn results_of_a_previous_root_or_connection_are_not_applied_but_the_write_is_not_rolled_back() {
        if crate::isolated_home::isolated("branch_ops::results_of_a_previous_root_or_connection_are_not_applied_but_the_write_is_not_rolled_back") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let mut ops = BranchOps::new(runner());
        let wait = Duration::from_millis(1500);

        // The root changed while the switch ran.
        assert_eq!(
            ops.write(gate(1, 0), main.clone(), switch("feature")),
            Ok(())
        );
        assert!(drain(&mut ops, gate(2, 0), wait).is_empty());
        assert!(finished(&mut ops, gate(2, 0)).is_empty());
        assert_eq!(
            run_git(&main, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "feature"
        );
        assert!(!ops.is_writing());
        // The connection changed while it ran.
        assert_eq!(ops.write(gate(2, 5), main.clone(), switch("main")), Ok(()));
        assert!(drain(&mut ops, gate(2, 6), wait).is_empty());
        assert!(finished(&mut ops, gate(2, 6)).is_empty());
        assert_eq!(
            run_git(&main, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "main"
        );
        // The same for list reads.
        ops.request_list(gate(2, 6), main.clone());
        assert!(drain(&mut ops, gate(3, 6), wait).is_empty());
        // A matching gate is applied.
        ops.request_list(gate(3, 6), main.clone());
        let replies = drain(&mut ops, gate(3, 6), Duration::from_secs(20));
        assert!(matches!(
            replies.as_slice(),
            [BranchReply::List {
                read: BranchListRead::Ready(_),
                ..
            }]
        ));
    }

    #[test]
    fn a_refusal_comes_back_as_git_s_message_and_changes_nothing() {
        if crate::isolated_home::isolated(
            "branch_ops::a_refusal_comes_back_as_git_s_message_and_changes_nothing",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        run_git(&main, &["switch", "-q", "feature"]);
        fs::write(main.join("README.md"), "feature\n").unwrap();
        run_git(&main, &["commit", "-q", "-am", "feature"]);
        run_git(&main, &["switch", "-q", "main"]);
        fs::write(main.join("README.md"), "local edit\n").unwrap();
        let mut ops = BranchOps::new(runner());
        let current = gate(1, 0);
        assert_eq!(ops.write(current, main.clone(), switch("feature")), Ok(()));
        let replies = drain(&mut ops, current, Duration::from_secs(20));
        let [BranchReply::Write {
            outcome: BranchOutcome::Refused { message },
            ..
        }] = replies.as_slice()
        else {
            panic!("{replies:?}");
        };
        assert!(message.contains("README.md"), "{message}");
        assert_eq!(
            run_git(&main, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "main"
        );
        assert_eq!(
            fs::read_to_string(main.join("README.md")).unwrap(),
            "local edit\n"
        );
    }

    #[test]
    fn the_wrapper_issues_only_allowlisted_invocations() {
        if crate::isolated_home::isolated(
            "branch_ops::the_wrapper_issues_only_allowlisted_invocations",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let log = temp.path().join("git-args.log");
        let logging_git = script_in(
            temp.path(),
            "logging-git",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n",
                log.display()
            ),
        );
        let runner = GitRunner::with_program(&logging_git);
        assert!(matches!(
            runner.read_branches(&main),
            BranchListRead::Ready(_)
        ));
        for write in [
            BranchWrite::Create {
                name: "topic".into(),
            },
            switch("main"),
            BranchWrite::Delete {
                name: "topic".into(),
            },
        ] {
            assert_eq!(runner.write_branch(&main, &write), BranchOutcome::Done);
        }
        let logged = fs::read_to_string(&log).unwrap();
        let (mut reads, mut writes) = (0, 0);
        for line in logged.lines() {
            let (_, rest) = line.split_once(" -C ").expect(line);
            let is_read = READ_ONLY_GIT_ARGUMENTS
                .iter()
                .any(|args| rest.ends_with(&format!(" {}", args.join(" "))));
            let is_write = BRANCH_WRITE_ARGUMENTS
                .iter()
                .any(|args| rest.contains(&format!(" {} ", args.join(" "))));
            assert!(is_read || is_write, "not an allowlisted invocation: {line}");
            if is_write {
                writes += 1;
                assert!(line.contains("-c core.hooksPath=/dev/null"), "{line}");
            } else {
                reads += 1;
            }
        }
        assert!(reads >= 2 && writes == 3, "{logged}");
    }
}

// --- review findings ---------------------------------------------------------------

#[cfg(unix)]
mod review_findings {
    use super::*;
    use made_app::worktree::{
        BranchListRead, BranchOps, BranchOutcome, BranchReply, BranchWrite, DiffRequest, DiffSide,
        GitDiffRead, GitDiffReads, GitGate, BRANCH_PENDING_AFTER,
    };
    use made_explorer::root_switch::RootGeneration;
    use std::time::Instant;

    fn gate(generation: u64, epoch: u64) -> GitGate {
        GitGate {
            generation: RootGeneration::new(generation),
            epoch,
        }
    }

    fn repository(temp: &Path) -> PathBuf {
        let main = temp.join("main");
        init_repo(&main);
        run_git(&main, &["branch", "feature"]);
        fs::canonicalize(main).unwrap()
    }

    fn gated_switch_git(temp: &Path) -> PathBuf {
        gated_git(temp, "*' switch '*")
    }

    fn switch(name: &str) -> BranchWrite {
        BranchWrite::Switch { name: name.into() }
    }

    fn collect(ops: &mut BranchOps, current: GitGate, count: usize) -> Vec<BranchReply> {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut replies = Vec::new();
        while replies.len() < count && Instant::now() < deadline {
            replies.extend(ops.poll(current));
            std::thread::sleep(Duration::from_millis(10));
        }
        replies
    }

    #[test]
    fn a_diff_worker_that_cannot_start_answers_unavailable_instead_of_loading_forever() {
        if crate::isolated_home::isolated("review_findings::a_diff_worker_that_cannot_start_answers_unavailable_instead_of_loading_forever") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let mut reads = GitDiffReads::new(runner()).without_worker();
        let current = gate(1, 0);
        let request = DiffRequest {
            side: DiffSide::WorkingTree,
            path: "README.md".into(),
            original: None,
        };
        reads.request(current, main, request.clone());
        let replies = reads.poll(current);
        assert_eq!(
            replies.len(),
            1,
            "no answer for a worker that never started"
        );
        assert_eq!(replies[0].request, request);
        assert!(matches!(replies[0].read, GitDiffRead::Unavailable { .. }));
    }

    #[test]
    fn a_branch_worker_that_cannot_start_answers_unavailable_and_is_not_left_busy() {
        if crate::isolated_home::isolated("review_findings::a_branch_worker_that_cannot_start_answers_unavailable_and_is_not_left_busy") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let mut ops = BranchOps::new(runner()).without_worker();
        let current = gate(1, 0);
        ops.request_list(current, main.clone());
        assert!(matches!(
            ops.poll(current).as_slice(),
            [BranchReply::List {
                read: BranchListRead::Unavailable { .. },
                ..
            }]
        ));
        assert_eq!(ops.write(current, main, switch("feature")), Ok(()));
        assert!(!ops.is_writing());
        assert!(matches!(
            ops.poll(current).as_slice(),
            [BranchReply::Write {
                outcome: BranchOutcome::Unavailable { .. },
                ..
            }]
        ));
    }

    #[test]
    fn a_slow_write_is_reported_pending_and_its_result_still_arrives() {
        if crate::isolated_home::isolated(
            "review_findings::a_slow_write_is_reported_pending_and_its_result_still_arrives",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let slow_git = gated_switch_git(temp.path());
        let mut ops = BranchOps::new(GitRunner::with_program(&slow_git))
            .with_soft_deadline(Duration::from_millis(300));
        let held = Gate::of(temp.path());
        let current = gate(2, 0);
        assert_eq!(ops.write(current, main.clone(), switch("feature")), Ok(()));
        let mut replies = collect(&mut ops, current, 1);
        held.open();
        replies.extend(collect(&mut ops, current, 1));
        assert!(
            matches!(
                replies.as_slice(),
                [
                    BranchReply::Pending { write, .. },
                    BranchReply::Write { outcome: BranchOutcome::Done, .. },
                ] if *write == switch("feature")
            ),
            "{replies:?}"
        );
        assert!(!ops.is_writing());
        assert_eq!(
            run_git(&main, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "feature"
        );
        assert!(!main.join(".git/index.lock").exists());
    }

    #[test]
    fn abandon_on_quit_kills_a_running_write_and_its_children() {
        if crate::isolated_home::isolated(
            "review_findings::abandon_on_quit_kills_a_running_write_and_its_children",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let pid_file = temp.path().join("child.pid");
        let slow_git = script_in(
            temp.path(),
            "slow-git",
            &format!(
                "#!/bin/sh\ncase \"$*\" in *' switch '*) sleep 30 &\necho $$ $! > '{}'\nwait ;; esac\nexec git \"$@\"\n",
                pid_file.display()
            ),
        );
        let mut ops = BranchOps::new(GitRunner::with_program(&slow_git));
        assert_eq!(ops.write(gate(1, 0), main, switch("feature")), Ok(()));
        let pids = written(&pid_file);
        let quitting = Instant::now();
        ops.abandon_on_quit();
        assert!(
            quitting.elapsed() < Duration::from_secs(5),
            "quitting waited for git"
        );
        assert!(!ops.is_writing(), "quitting did not stop the write");
        // Git itself and its child.
        for pid in pids.split_whitespace() {
            assert_killed(pid);
        }
    }

    #[test]
    fn dropping_the_operations_does_not_kill_a_running_write() {
        if crate::isolated_home::isolated(
            "review_findings::dropping_the_operations_does_not_kill_a_running_write",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let slow_git = gated_switch_git(temp.path());
        let mut ops = BranchOps::new(GitRunner::with_program(&slow_git));
        let held = Gate::of(temp.path());
        assert_eq!(
            ops.write(gate(1, 0), main.clone(), switch("feature")),
            Ok(())
        );
        written(&temp.path().join("started"));
        drop(ops);
        held.open();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if run_git(&main, &["rev-parse", "--abbrev-ref", "HEAD"]) == "feature"
                && !main.join(".git/index.lock").exists()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the write was killed when the operations were dropped"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn a_list_read_is_answered_while_a_write_is_running() {
        if crate::isolated_home::isolated(
            "review_findings::a_list_read_is_answered_while_a_write_is_running",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let slow_git = gated_switch_git(temp.path());
        let mut ops = BranchOps::new(GitRunner::with_program(&slow_git))
            // No word of a write that takes long in between, however slow the
            // host is.
            .with_soft_deadline(Duration::from_secs(600));
        let held = Gate::of(temp.path());
        let current = gate(1, 0);
        assert_eq!(ops.write(current, main.clone(), switch("feature")), Ok(()));
        written(&temp.path().join("started"));
        ops.request_list(current, main);
        let replies = collect(&mut ops, current, 1);
        assert!(
            matches!(
                replies.as_slice(),
                [BranchReply::List {
                    read: BranchListRead::Ready(_),
                    ..
                }]
            ),
            "the list read waited behind the write: {replies:?}"
        );
        assert!(ops.is_writing(), "the write was already done");
        held.open();
        assert_eq!(collect(&mut ops, current, 1).len(), 1);
    }

    #[test]
    fn a_write_is_reported_pending_after_three_seconds_by_default() {
        if crate::isolated_home::isolated(
            "review_findings::a_write_is_reported_pending_after_three_seconds_by_default",
        ) {
            return;
        }
        assert_eq!(BRANCH_PENDING_AFTER, Duration::from_secs(3));
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let slow_git = gated_switch_git(temp.path());
        let mut ops = BranchOps::new(GitRunner::with_program(&slow_git));
        let held = Gate::of(temp.path());
        let current = gate(1, 0);
        let started = Instant::now();
        assert_eq!(ops.write(current, main, switch("feature")), Ok(()));
        let mut replies = collect(&mut ops, current, 1);
        assert!(started.elapsed() >= BRANCH_PENDING_AFTER);
        held.open();
        replies.extend(collect(&mut ops, current, 1));
        assert!(
            matches!(
                replies.as_slice(),
                [
                    BranchReply::Pending { .. },
                    BranchReply::Write {
                        outcome: BranchOutcome::Done,
                        ..
                    },
                ]
            ),
            "{replies:?}"
        );
    }

    /// A descendant that inherited git's pipes and outlives it must not hold
    /// the worker: the list read returns, and the descendant is swept.
    #[test]
    fn a_descendant_holding_the_pipes_does_not_stall_the_worker() {
        if crate::isolated_home::isolated(
            "review_findings::a_descendant_holding_the_pipes_does_not_stall_the_worker",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let pid_file = temp.path().join("holder.pid");
        let holding_git = script_in(
            temp.path(),
            "holding-git",
            &format!(
                "#!/bin/sh\ncase \"$*\" in *for-each-ref*) sleep 30 &\necho $! > '{}'\nexit 0 ;; esac\nexec git \"$@\"\n",
                pid_file.display()
            ),
        );
        let mut ops = BranchOps::new(GitRunner::with_program(&holding_git));
        let current = gate(1, 0);
        let started = Instant::now();
        ops.request_list(current, main);
        let replies = collect(&mut ops, current, 1);
        assert_eq!(replies.len(), 1);
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "the read waited for the holder: {:?}",
            started.elapsed()
        );
        let pid = fs::read_to_string(&pid_file).unwrap().trim().to_owned();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let alive = Command::new("kill")
                .args(["-0", &pid])
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false);
            if !alive {
                break;
            }
            assert!(Instant::now() < deadline, "the pipe holder survived");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

// --- discard writes (git-discard-and-rich-preview, B1) -----------------------------

#[cfg(unix)]
mod discard_ops {
    use super::*;
    use made_app::worktree::{
        is_discard_write_args, record_states, DiscardBusy, DiscardKind, DiscardOps, DiscardOutcome,
        DiscardPoint, DiscardReply, DiscardReport, DiscardRequest, DiscardTarget, GitGate,
        PathOutcome, PathResult, RecordedState, DISCARD_PENDING_AFTER, DISCARD_WRITE_ARGUMENTS,
    };
    use made_explorer::root_switch::RootGeneration;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::time::Instant;

    /// A runner of `program` that prepares its lists below the test's folder.
    fn runner_at(temp: &Path, program: impl Into<std::ffi::OsString>) -> GitRunner {
        GitRunner::with_program(program).with_list_directory(temp.join("lists"))
    }

    fn gate(generation: u64, epoch: u64) -> GitGate {
        GitGate {
            generation: RootGeneration::new(generation),
            epoch,
        }
    }

    /// A repository whose `README.md` has an unstaged edit.
    fn repository(temp: &Path) -> PathBuf {
        let main = temp.join("main");
        init_repo(&main);
        fs::write(main.join("README.md"), "edited\n").unwrap();
        fs::canonicalize(main).unwrap()
    }

    /// The restore of `README.md` in `main`, asked now.
    fn restore_readme(main: &Path) -> DiscardRequest {
        DiscardRequest {
            kind: DiscardKind::Restore,
            root: PathBuf::new(),
            targets: vec![DiscardTarget {
                path: "README.md".into(),
                original: None,
                letter: 'M',
                state: record_states(main, &["README.md".into()]).pop(),
            }],
        }
    }

    fn done() -> DiscardOutcome {
        DiscardOutcome::Finished(DiscardReport {
            paths: vec![PathResult {
                path: "README.md".into(),
                outcome: PathOutcome::Done,
            }],
            message: None,
        })
    }

    /// Replies until `count` arrived or twenty seconds passed.
    fn collect(ops: &mut DiscardOps, current: GitGate, count: usize) -> Vec<DiscardReply> {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut replies = Vec::new();
        while replies.len() < count && Instant::now() < deadline {
            replies.extend(ops.poll(current));
            std::thread::sleep(Duration::from_millis(10));
        }
        replies
    }

    /// A git that holds every discard write until the gate in `temp` opens.
    fn gated_restore_git(temp: &Path) -> PathBuf {
        gated_git(temp, "*' restore --'*")
    }

    #[test]
    fn the_only_discard_writes_are_the_eight_restore_vectors() {
        assert_eq!(DISCARD_WRITE_ARGUMENTS.len(), 8);
        for args in DISCARD_WRITE_ARGUMENTS {
            assert!(is_discard_write_args(args));
            assert!(!is_read_only_git_args(args));
            assert_eq!(args[0], "restore");
        }
        for args in [
            &["restore", "--source=HEAD", "--"][..],
            &["reset", "--hard"],
            &["checkout", "--", "x"],
            &["clean", "-fd"],
            &["rm", "--cached", "x"],
            &["stash", "push"],
        ] {
            assert!(!is_discard_write_args(args), "{args:?}");
        }
    }

    #[test]
    fn discards_run_off_the_ui_thread_with_one_write_at_a_time() {
        if crate::isolated_home::isolated(
            "discard_ops::discards_run_off_the_ui_thread_with_one_write_at_a_time",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let slow_git = gated_restore_git(temp.path());
        let mut ops = DiscardOps::new(runner_at(temp.path(), &slow_git))
            // No word of a write that takes long in between, however slow the
            // host is.
            .with_soft_deadline(Duration::from_secs(600));
        let held = Gate::of(temp.path());
        let current = gate(3, 0);
        let asked = restore_readme(&main);
        let started = Instant::now();
        assert_eq!(ops.write(current, main.clone(), asked.clone()), Ok(()));
        assert!(
            started.elapsed() < NOT_BLOCKED,
            "requesting blocked the caller"
        );
        assert!(ops.is_writing());
        // No second write starts while one runs.
        assert_eq!(
            ops.write(current, main.clone(), restore_readme(&main)),
            Err(DiscardBusy)
        );
        held.open();
        let replies = collect(&mut ops, current, 1);
        assert!(!ops.is_writing());
        let [DiscardReply::Write {
            generation,
            epoch,
            request,
            outcome,
        }] = replies.as_slice()
        else {
            panic!("{replies:?}");
        };
        assert_eq!((*generation, *epoch), (RootGeneration::new(3), 0));
        assert_eq!(request, &asked);
        assert_eq!(outcome, &done());
        assert_eq!(
            fs::read_to_string(main.join("README.md")).unwrap(),
            "# fixture\n"
        );
        // The next write is accepted once the first finished.
        fs::write(main.join("README.md"), "edited again\n").unwrap();
        assert_eq!(
            ops.write(current, main.clone(), restore_readme(&main)),
            Ok(())
        );
        assert_eq!(collect(&mut ops, current, 1).len(), 1);
        assert_eq!(
            fs::read_to_string(main.join("README.md")).unwrap(),
            "# fixture\n"
        );
    }

    #[test]
    fn results_of_a_previous_root_or_connection_are_not_applied_but_the_discard_is_not_rolled_back()
    {
        if crate::isolated_home::isolated("discard_ops::results_of_a_previous_root_or_connection_are_not_applied_but_the_discard_is_not_rolled_back") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let mut ops = DiscardOps::new(runner_at(temp.path(), "git"));
        let wait = Duration::from_millis(1500);
        let drain = |ops: &mut DiscardOps, current: GitGate| {
            let asked = Instant::now();
            let mut replies = Vec::new();
            // Until no write runs, however slow the host is.
            while asked.elapsed() < wait || ops.is_writing() {
                assert!(asked.elapsed() < Duration::from_secs(60), "never ended");
                replies.extend(ops.poll(current));
                std::thread::sleep(Duration::from_millis(10));
            }
            replies
        };

        // The root changed while the discard ran.
        assert_eq!(
            ops.write(gate(1, 0), main.clone(), restore_readme(&main)),
            Ok(())
        );
        assert!(drain(&mut ops, gate(2, 0)).is_empty());
        assert_eq!(
            fs::read_to_string(main.join("README.md")).unwrap(),
            "# fixture\n"
        );
        assert!(!ops.is_writing());
        // The connection changed while it ran.
        fs::write(main.join("README.md"), "edited\n").unwrap();
        assert_eq!(
            ops.write(gate(2, 5), main.clone(), restore_readme(&main)),
            Ok(())
        );
        assert!(drain(&mut ops, gate(2, 6)).is_empty());
        assert_eq!(
            fs::read_to_string(main.join("README.md")).unwrap(),
            "# fixture\n"
        );
        // A matching gate is applied.
        fs::write(main.join("README.md"), "edited\n").unwrap();
        assert_eq!(
            ops.write(gate(3, 6), main.clone(), restore_readme(&main)),
            Ok(())
        );
        let replies = collect(&mut ops, gate(3, 6), 1);
        assert!(matches!(
            replies.as_slice(),
            [DiscardReply::Write {
                outcome: DiscardOutcome::Finished(_),
                ..
            }]
        ));
    }

    #[test]
    fn a_refusal_comes_back_as_git_s_message_and_changes_nothing() {
        if crate::isolated_home::isolated(
            "discard_ops::a_refusal_comes_back_as_git_s_message_and_changes_nothing",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        fs::write(main.join(".git/index.lock"), "").unwrap();
        let mut ops = DiscardOps::new(runner_at(temp.path(), "git"));
        let current = gate(1, 0);
        assert_eq!(
            ops.write(current, main.clone(), restore_readme(&main)),
            Ok(())
        );
        let replies = collect(&mut ops, current, 1);
        let [DiscardReply::Write {
            outcome: DiscardOutcome::Finished(report),
            ..
        }] = replies.as_slice()
        else {
            panic!("{replies:?}");
        };
        assert!(report.failed(), "{report:?}");
        assert!(report.message.as_ref().unwrap().contains("index.lock"));
        assert_eq!(
            fs::read_to_string(main.join("README.md")).unwrap(),
            "edited\n"
        );
        assert!(!ops.is_writing());
    }

    #[test]
    fn a_worker_that_cannot_start_answers_unavailable_and_is_not_left_busy() {
        if crate::isolated_home::isolated(
            "discard_ops::a_worker_that_cannot_start_answers_unavailable_and_is_not_left_busy",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let mut ops = DiscardOps::new(runner_at(temp.path(), "git")).without_worker();
        let current = gate(1, 0);
        assert_eq!(
            ops.write(current, main.clone(), restore_readme(&main)),
            Ok(())
        );
        assert!(!ops.is_writing());
        assert!(matches!(
            ops.poll(current).as_slice(),
            [DiscardReply::Write {
                outcome: DiscardOutcome::Unavailable { .. },
                ..
            }]
        ));
    }

    #[test]
    fn a_slow_discard_is_reported_pending_and_its_result_still_arrives() {
        if crate::isolated_home::isolated(
            "discard_ops::a_slow_discard_is_reported_pending_and_its_result_still_arrives",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let slow_git = gated_restore_git(temp.path());
        let mut ops = DiscardOps::new(runner_at(temp.path(), &slow_git))
            .with_soft_deadline(Duration::from_millis(300));
        let held = Gate::of(temp.path());
        let current = gate(2, 0);
        let asked = restore_readme(&main);
        assert_eq!(ops.write(current, main.clone(), asked.clone()), Ok(()));
        let mut replies = collect(&mut ops, current, 1);
        held.open();
        replies.extend(collect(&mut ops, current, 1));
        assert!(
            matches!(
                replies.as_slice(),
                [
                    DiscardReply::Pending { request, .. },
                    DiscardReply::Write { outcome: DiscardOutcome::Finished(_), .. },
                ] if *request == asked
            ),
            "{replies:?}"
        );
        assert!(!ops.is_writing());
        assert_eq!(
            fs::read_to_string(main.join("README.md")).unwrap(),
            "# fixture\n"
        );
        assert!(!main.join(".git/index.lock").exists());
    }

    #[test]
    fn a_discard_is_reported_pending_after_three_seconds_by_default() {
        assert_eq!(DISCARD_PENDING_AFTER, Duration::from_secs(3));
    }

    #[test]
    fn abandon_on_quit_kills_a_running_discard_and_its_children() {
        if crate::isolated_home::isolated(
            "discard_ops::abandon_on_quit_kills_a_running_discard_and_its_children",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let pid_file = temp.path().join("child.pid");
        let slow_git = script_in(
            temp.path(),
            "slow-git",
            &format!(
                "#!/bin/sh\ncase \"$*\" in *' restore --'*) sleep 30 &\necho $$ $! > '{}'\nwait ;; esac\nexec git \"$@\"\n",
                pid_file.display()
            ),
        );
        let mut ops = DiscardOps::new(runner_at(temp.path(), &slow_git));
        assert_eq!(
            ops.write(gate(1, 0), main.clone(), restore_readme(&main)),
            Ok(())
        );
        let pids = written(&pid_file);
        let quitting = Instant::now();
        ops.abandon_on_quit();
        assert!(
            quitting.elapsed() < Duration::from_secs(5),
            "quitting waited for git"
        );
        assert!(!ops.is_writing(), "quitting did not stop the write");
        // Git itself and its child.
        for pid in pids.split_whitespace() {
            assert_killed(pid);
        }
    }

    #[test]
    fn dropping_the_operations_does_not_kill_a_running_discard() {
        if crate::isolated_home::isolated(
            "discard_ops::dropping_the_operations_does_not_kill_a_running_discard",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let slow_git = gated_restore_git(temp.path());
        let mut ops = DiscardOps::new(runner_at(temp.path(), &slow_git));
        let held = Gate::of(temp.path());
        assert_eq!(
            ops.write(gate(1, 0), main.clone(), restore_readme(&main)),
            Ok(())
        );
        written(&temp.path().join("started"));
        drop(ops);
        held.open();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            // Git removes the file before it writes it, and its lock after.
            if fs::read_to_string(main.join("README.md")).is_ok_and(|text| text == "# fixture\n")
                && !main.join(".git/index.lock").exists()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the write was killed when the operations were dropped"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn the_wrapper_issues_only_allowlisted_invocations() {
        if crate::isolated_home::isolated(
            "discard_ops::the_wrapper_issues_only_allowlisted_invocations",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let log = temp.path().join("git-args.log");
        let logging_git = script_in(
            temp.path(),
            "logging-git",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n",
                log.display()
            ),
        );
        let runner = runner_at(temp.path(), &logging_git);
        assert_eq!(runner.write_discard(&main, &restore_readme(&main)), done());
        fs::write(main.join("README.md"), "staged\n").unwrap();
        run_git(&main, &["add", "README.md"]);
        let mut unstage = restore_readme(&main);
        unstage.kind = DiscardKind::Unstage;
        unstage.targets[0].state = None;
        assert_eq!(runner.write_discard(&main, &unstage), done());
        // An empty directory is refused before git runs.
        assert!(matches!(
            runner.write_discard(Path::new(""), &restore_readme(&main)),
            DiscardOutcome::Unavailable { .. }
        ));
        let logged = fs::read_to_string(&log).unwrap();
        let (mut reads, mut writes) = (0, 0);
        for line in logged.lines() {
            let (_, rest) = line.split_once(" -C ").expect(line);
            let is_read = READ_ONLY_GIT_ARGUMENTS
                .iter()
                .any(|args| rest.ends_with(&format!(" {}", args.join(" "))));
            let is_write = DISCARD_WRITE_ARGUMENTS
                .iter()
                .any(|args| rest.contains(&format!(" {}", args.join(" "))));
            assert!(is_read || is_write, "not an allowlisted invocation: {line}");
            if is_write {
                writes += 1;
                assert!(line.contains("-c core.hooksPath=/dev/null"), "{line}");
            } else {
                reads += 1;
            }
        }
        assert!(reads >= 4 && writes == 2, "{logged}");
    }

    /// Operations whose worker panics the first time it reaches `point`.
    fn panicking(runner: GitRunner, point: DiscardPoint) -> DiscardOps {
        let first = AtomicBool::new(true);
        DiscardOps::new(runner).with_probe(move |at| {
            if at == point && first.swap(false, Ordering::SeqCst) {
                panic!("injected at {point:?}");
            }
        })
    }

    #[test]
    fn a_panic_before_during_or_after_git_is_an_unknown_outcome_and_the_next_discard_runs() {
        if crate::isolated_home::isolated("discard_ops::a_panic_before_during_or_after_git_is_an_unknown_outcome_and_the_next_discard_runs") {
            return;
        }
        for point in [
            DiscardPoint::BeforeWrite,
            DiscardPoint::DuringWrite,
            DiscardPoint::AfterWrite,
        ] {
            let temp = tempfile::tempdir().unwrap();
            let main = repository(temp.path());
            let ended = temp.path().join("ended");
            let slow = script_in(
                temp.path(),
                "slow-git",
                &format!(
                    "#!/bin/sh\ncase \"$*\" in *' restore --worktree'*) {}; sleep 1; git \"$@\"; code=$?; : > '{}'; exit $code ;; esac\nexec git \"$@\"\n",
                    Gate::wait(temp.path()),
                    ended.display()
                ),
            );
            // Git goes on once it was found to take long.
            let (first, go) = (AtomicBool::new(true), temp.path().join("gate-open"));
            let mut ops = DiscardOps::new(runner_at(temp.path(), &slow))
                .with_probe(move |at| {
                    if at == DiscardPoint::DuringWrite {
                        fs::write(&go, "").unwrap();
                    }
                    if at == point && first.swap(false, Ordering::SeqCst) {
                        panic!("injected at {point:?}");
                    }
                })
                .with_soft_deadline(Duration::from_millis(200));
            let held = Gate::of(temp.path());
            let current = gate(1, 0);
            assert_eq!(
                ops.write(current, main.clone(), restore_readme(&main)),
                Ok(())
            );
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut replies = Vec::new();
            loop {
                // The flag is never free while git of this discard runs.
                let free = !ops.is_writing();
                if free && point != DiscardPoint::BeforeWrite {
                    assert!(ended.exists(), "{point:?}: released while git runs");
                }
                replies.extend(ops.poll(current));
                if free
                    && replies
                        .iter()
                        .any(|r| matches!(r, DiscardReply::Write { .. }))
                {
                    break;
                }
                assert!(Instant::now() < deadline, "{point:?}: {replies:?}");
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(
                matches!(
                    replies.last(),
                    Some(DiscardReply::Write {
                        outcome: DiscardOutcome::Unknown { .. },
                        ..
                    })
                ),
                "{point:?}: {replies:?}"
            );
            // Git was not killed.
            let text = fs::read_to_string(main.join("README.md")).unwrap();
            let written = point != DiscardPoint::BeforeWrite;
            assert_eq!(text == "# fixture\n", written, "{point:?}");
            assert!(!main.join(".git/index.lock").exists());

            // The worker still works.
            if written {
                fs::remove_file(&held.0).unwrap();
            }
            fs::write(main.join("README.md"), "edited again\n").unwrap();
            assert_eq!(
                ops.write(current, main.clone(), restore_readme(&main)),
                Ok(())
            );
            let replies = collect(&mut ops, current, 2);
            assert!(
                replies
                    .iter()
                    .any(|reply| matches!(reply, DiscardReply::Write { outcome, .. } if *outcome == done())),
                "{point:?}: {replies:?}"
            );
            assert!(!ops.is_writing());
        }
    }

    #[test]
    fn quitting_stops_the_git_of_a_discard_whose_worker_panicked() {
        if crate::isolated_home::isolated(
            "discard_ops::quitting_stops_the_git_of_a_discard_whose_worker_panicked",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let pid_file = temp.path().join("child.pid");
        let slow = script_in(
            temp.path(),
            "slow-git",
            &format!(
                "#!/bin/sh\ncase \"$*\" in *' restore --worktree'*) sleep 30 &\necho $$ $! > '{}'\nwait ;; esac\nexec git \"$@\"\n",
                pid_file.display()
            ),
        );
        let mut ops = panicking(runner_at(temp.path(), &slow), DiscardPoint::DuringWrite)
            .with_soft_deadline(Duration::from_millis(100));
        let request = restore_readme(&main);
        assert_eq!(ops.write(gate(1, 0), main, request), Ok(()));
        let pids = written(&pid_file);
        std::thread::sleep(Duration::from_millis(500));
        assert!(ops.is_writing(), "git still runs");
        let quitting = Instant::now();
        ops.abandon_on_quit();
        assert!(quitting.elapsed() < Duration::from_secs(2));
        assert!(!ops.is_writing());
        for pid in pids.split_whitespace() {
            assert_killed(pid);
        }
    }

    #[test]
    fn states_are_recorded_off_the_ui_thread_without_taking_the_write_flag() {
        if crate::isolated_home::isolated(
            "discard_ops::states_are_recorded_off_the_ui_thread_without_taking_the_write_flag",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let hold = Arc::new(AtomicBool::new(true));
        let held = Arc::clone(&hold);
        let mut ops = DiscardOps::new(runner_at(temp.path(), "git")).with_probe(move |at| {
            while at == DiscardPoint::Recording && held.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let current = gate(4, 2);
        let asked = Instant::now();
        let question = ops.record(
            current,
            main.clone(),
            vec!["README.md".into(), "absent".into()],
        );
        assert!(asked.elapsed() < NOT_BLOCKED);
        assert!(!ops.is_writing());
        // A write runs while states are recorded.
        let request = restore_readme(&main);
        assert_eq!(ops.write(current, main.clone(), request), Ok(()));
        let replies = collect(&mut ops, current, 1);
        assert!(matches!(replies.as_slice(), [DiscardReply::Write { .. }]));
        hold.store(false, Ordering::SeqCst);
        let replies = collect(&mut ops, current, 1);
        let [DiscardReply::Recorded {
            generation,
            epoch,
            question: answered,
            states,
        }] = replies.as_slice()
        else {
            panic!("{replies:?}");
        };
        assert_eq!((*generation, *epoch), (RootGeneration::new(4), 2));
        assert_eq!(*answered, question);
        assert_eq!(
            *states,
            record_states(&main, &["README.md".into(), "absent".into()])
        );
        assert!(states.iter().all(|state| !state.is_unreadable()));
    }

    #[test]
    fn states_for_a_previous_root_or_a_closed_question_are_dropped() {
        if crate::isolated_home::isolated(
            "discard_ops::states_for_a_previous_root_or_a_closed_question_are_dropped",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let mut ops = DiscardOps::new(runner_at(temp.path(), "git"));
        let settle = |ops: &mut DiscardOps, current: GitGate| {
            let deadline = Instant::now() + Duration::from_millis(600);
            let mut replies = Vec::new();
            while Instant::now() < deadline {
                replies.extend(ops.poll(current));
                std::thread::sleep(Duration::from_millis(10));
            }
            replies
        };
        let paths = || vec![PathBuf::from("README.md")];
        ops.record(gate(1, 0), main.clone(), paths());
        assert!(settle(&mut ops, gate(2, 0)).is_empty());
        ops.record(gate(2, 0), main.clone(), paths());
        assert!(settle(&mut ops, gate(2, 1)).is_empty());
        let closed = ops.record(gate(2, 1), main.clone(), paths());
        ops.close_question(closed);
        let kept = ops.record(gate(2, 1), main.clone(), paths());
        let mut replies = collect(&mut ops, gate(2, 1), 1);
        replies.extend(settle(&mut ops, gate(2, 1)));
        assert!(
            matches!(
                replies.as_slice(),
                [DiscardReply::Recorded { question, .. }] if *question == kept
            ),
            "{replies:?}"
        );
    }

    #[test]
    fn a_panic_while_recording_reports_every_state_as_unreadable() {
        if crate::isolated_home::isolated(
            "discard_ops::a_panic_while_recording_reports_every_state_as_unreadable",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let mut ops = panicking(runner_at(temp.path(), "git"), DiscardPoint::Recording);
        let current = gate(1, 0);
        for panics in [true, false] {
            ops.record(
                current,
                main.clone(),
                vec!["README.md".into(), "absent".into()],
            );
            let replies = collect(&mut ops, current, 1);
            let [DiscardReply::Recorded { states, .. }] = replies.as_slice() else {
                panic!("{replies:?}");
            };
            assert_eq!(states.len(), 2);
            assert!(states.iter().all(|state| state.is_unreadable() == panics));
        }
        assert!(!ops.is_writing());
        // Without a thread to record on, nothing waits forever either.
        let mut ops = DiscardOps::new(runner_at(temp.path(), "git")).without_worker();
        ops.record(current, main, vec!["README.md".into()]);
        assert!(matches!(
            ops.poll(current).as_slice(),
            [DiscardReply::Recorded { states, .. }]
                if states.iter().all(RecordedState::is_unreadable)
        ));
    }

    #[test]
    fn the_explorer_root_reaches_the_discard() {
        if crate::isolated_home::isolated("discard_ops::the_explorer_root_reaches_the_discard") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = repository(temp.path());
        let mut ops = DiscardOps::new(runner_at(temp.path(), "git"));
        let current = gate(1, 0);
        let mut request = restore_readme(&main);
        request.root = "sub".into();
        assert_eq!(ops.write(current, main.clone(), request), Ok(()));
        assert!(matches!(
            collect(&mut ops, current, 1).as_slice(),
            [DiscardReply::Write {
                outcome: DiscardOutcome::Invalid { .. },
                ..
            }]
        ));
        assert_eq!(
            fs::read_to_string(main.join("README.md")).unwrap(),
            "edited\n"
        );
    }
}

// Deleting a linked worktree.

#[test]
fn a_linked_worktree_is_deleted_without_forcing_and_its_branch_stays() {
    if isolated("a_linked_worktree_is_deleted_without_forcing_and_its_branch_stays") {
        return;
    }
    use made_app::worktree::{WorktreeRemoval, WORKTREE_DIRTY_MESSAGE};
    let temp = tempfile::tempdir().unwrap();
    let (main, feature, fix) = repository_with_worktrees(&temp);
    let runner = GitRunner::from_env();

    // Untracked work is never thrown away.
    fs::write(feature.join("new.txt"), "work").unwrap();
    assert_eq!(
        runner.remove_linked_worktree(&main, &feature).message(),
        Some(WORKTREE_DIRTY_MESSAGE)
    );
    assert!(feature.join("new.txt").is_file());
    fs::remove_file(feature.join("new.txt")).unwrap();

    // The main worktree, and a folder that is no worktree, are refused.
    for refused in [&main, &temp.path().to_path_buf()] {
        assert!(matches!(
            runner.remove_linked_worktree(&fix, refused),
            WorktreeRemoval::Refused { .. }
        ));
    }
    assert!(main.join(".git").is_dir());

    // A locked one is refused by git.
    run_git(&main, &["worktree", "lock", fix.to_str().unwrap()]);
    assert!(matches!(
        runner.remove_linked_worktree(&main, &fix),
        WorktreeRemoval::Refused { .. }
    ));
    assert!(fix.is_dir());

    assert_eq!(
        runner.remove_linked_worktree(&main, &feature),
        WorktreeRemoval::Removed
    );
    assert!(!feature.exists());
    assert!(run_git(&main, &["branch", "--list", "feature-a"]).contains("feature-a"));

    // One whose folder is gone leaves the list.
    run_git(&main, &["worktree", "unlock", fix.to_str().unwrap()]);
    fs::remove_dir_all(&fix).unwrap();
    assert_eq!(
        runner.remove_linked_worktree(&main, &fix),
        WorktreeRemoval::Removed
    );
    assert_eq!(
        worktree_paths(&runner.read_open_workspace_target(&main)),
        [main]
    );
}

#[cfg(unix)]
#[test]
fn deleting_a_worktree_runs_nothing_the_repository_configures() {
    if isolated("deleting_a_worktree_runs_nothing_the_repository_configures") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (main, feature, _) = repository_with_worktrees(&temp);
    let ran = temp.path().join("ran");
    let touch = format!("touch '{}'; cat", ran.display());
    // A file whose content git must look at again, through a filter.
    let tracked = run_git(&feature, &["ls-files"]);
    let name = tracked.lines().next().expect("a tracked file").to_owned();
    fs::write(main.join(".git/info/attributes"), "* filter=evil\n").unwrap();
    run_git(&main, &["config", "filter.evil.clean", &touch]);
    run_git(&main, &["config", "core.fsmonitor", &touch]);
    run_git(&main, &["config", "hook.evil.command", &touch]);
    run_git(
        &main,
        &["config", "hook.evil.event", "reference-transaction"],
    );
    let content = fs::read(feature.join(&name)).unwrap();
    fs::write(feature.join(&name), content).unwrap();
    let outcome = GitRunner::from_env().remove_linked_worktree(&main, &feature);
    assert_eq!(outcome, made_app::worktree::WorktreeRemoval::Removed);
    assert!(!ran.exists(), "a program of the repository ran");
}

// Adding a worktree with a new branch.

fn branch_upstream(directory: &Path, name: &str) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(["config", "--get", &format!("branch.{name}.merge")])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[test]
fn a_worktree_is_added_beside_the_project_with_a_new_branch_at_its_base() {
    if isolated("a_worktree_is_added_beside_the_project_with_a_new_branch_at_its_base") {
        return;
    }
    use made_app::worktree::{WorktreeBase, WriteControl};
    let temp = tempfile::tempdir().unwrap();
    let (main, feature, _fix) = repository_with_worktrees(&temp);
    fs::write(feature.join("f.txt"), "feature").unwrap();
    run_git(&feature, &["add", "f.txt"]);
    run_git(&feature, &["commit", "-q", "-m", "feature"]);
    // A remote-tracking branch, as a fetch would leave it.
    run_git(
        &main,
        &["remote", "add", "origin", "https://example.invalid/r.git"],
    );
    run_git(
        &main,
        &[
            "update-ref",
            "refs/remotes/origin/dev",
            &head_commit(&feature),
        ],
    );
    // A hook that would leave a mark if it ran.
    let hooks = main.join(".git").join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    let marker = temp.path().join("hook-ran");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let hook = hooks.join("post-checkout");
        fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let runner = GitRunner::from_env();
    let control = WriteControl::default();
    let parent = main.parent().unwrap();

    let local = WorktreeBase::Local {
        name: "feature-a".to_owned(),
    };
    let expected = parent.join("worktrees").join("made").join("feat-login");
    assert_added(
        runner.add_worktree(&main, "feat/login", &local, &control),
        &expected,
    );
    assert!(expected.join("f.txt").is_file());
    assert_eq!(
        run_git(&expected, &["branch", "--show-current"]),
        "feat/login"
    );
    assert_eq!(head_commit(&expected), head_commit(&feature));
    assert_eq!(branch_upstream(&main, "feat/login"), "");
    assert!(!marker.exists(), "post-checkout ran");

    // From a linked worktree the path is still beside the main one, and a
    // remote-tracking base gives no upstream either.
    let remote = WorktreeBase::Remote {
        remote: "origin".to_owned(),
        name: "dev".to_owned(),
    };
    let next = parent.join("worktrees").join("made").join("next");
    assert_added(
        runner.add_worktree(&feature, "next", &remote, &control),
        &next,
    );
    assert_eq!(head_commit(&next), head_commit(&feature));
    assert_eq!(branch_upstream(&main, "next"), "");
    assert!(worktree_paths(&runner.read_open_workspace_target(&main))
        .iter()
        .any(|path| fs::canonicalize(path).unwrap() == fs::canonicalize(&next).unwrap()));
}

/// The worktree was added where expected; git may spell the path its own
/// way on Windows.
fn assert_added(outcome: made_app::worktree::WorktreeAddition, expected: &Path) {
    match outcome {
        made_app::worktree::WorktreeAddition::Added { path } => assert_eq!(
            fs::canonicalize(path).unwrap(),
            fs::canonicalize(expected).unwrap()
        ),
        outcome => panic!("{outcome:?}"),
    }
}

#[test]
fn a_refused_worktree_addition_creates_nothing() {
    if isolated("a_refused_worktree_addition_creates_nothing") {
        return;
    }
    use made_app::worktree::{
        WorktreeAddition, WorktreeBase, WriteControl, WORKTREE_FILTERS_MESSAGE,
    };
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("made");
    init_repo(&main);
    let main = fs::canonicalize(main).unwrap();
    run_git(&main, &["branch", "dev"]);
    let runner = GitRunner::from_env();
    let control = WriteControl::default();
    let base = WorktreeBase::Local {
        name: "main".to_owned(),
    };
    let branches = || run_git(&main, &["branch", "--list"]);
    let before = branches();
    let worktrees = temp.path().join("worktrees").join("made");

    // An existing branch.
    assert!(matches!(
        runner.add_worktree(&main, "dev", &base, &control),
        WorktreeAddition::Refused { .. }
    ));
    assert!(!worktrees.join("dev").exists());

    // A folder that is not empty.
    fs::create_dir_all(worktrees.join("taken")).unwrap();
    fs::write(worktrees.join("taken").join("x"), "x").unwrap();
    assert!(matches!(
        runner.add_worktree(&main, "taken", &base, &control),
        WorktreeAddition::Refused { .. }
    ));
    assert_eq!(branches(), before);

    // Names refused before git runs, and a base the repository does not list.
    for name in ["", " ", "-x", "a@{1}", "@", "..", ".", "a\u{7}"] {
        assert!(
            matches!(
                runner.add_worktree(&main, name, &base, &control),
                WorktreeAddition::Invalid { .. }
            ),
            "{name:?}"
        );
    }
    let gone = WorktreeBase::Local {
        name: "gone".to_owned(),
    };
    assert!(matches!(
        runner.add_worktree(&main, "ok", &gone, &control),
        WorktreeAddition::Invalid { .. }
    ));

    // A name git refuses leaves no folder behind.
    assert!(matches!(
        runner.add_worktree(&main, "a..b", &base, &control),
        WorktreeAddition::Refused { .. }
    ));
    assert_eq!(branches(), before);
    assert!(fs::read_dir(&worktrees)
        .unwrap()
        .all(|entry| entry.unwrap().file_name() == "taken"));
    fs::remove_dir_all(temp.path().join("worktrees")).unwrap();
    assert!(matches!(
        runner.add_worktree(&main, "c..d", &base, &control),
        WorktreeAddition::Refused { .. }
    ));
    assert!(!temp.path().join("worktrees").exists());

    // A registered worktree whose folder is gone, reached by another name.
    assert!(matches!(
        runner.add_worktree(&main, "feat/x", &base, &control),
        WorktreeAddition::Added { .. }
    ));
    fs::remove_dir_all(worktrees.join("feat-x")).unwrap();
    let registered = branches();
    assert!(matches!(
        runner.add_worktree(&main, "feat-x", &base, &control),
        WorktreeAddition::Refused { message } if message.starts_with("A worktree is already registered at")
    ));
    assert_eq!(branches(), registered);

    // A parent folder that cannot be made.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked = tempfile::tempdir().unwrap();
        let other = locked.path().join("other");
        init_repo(&other);
        let other = fs::canonicalize(other).unwrap();
        let before = run_git(&other, &["branch", "--list"]);
        fs::set_permissions(locked.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let outcome = runner.add_worktree(&other, "feat/y", &base, &control);
        fs::set_permissions(locked.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            matches!(&outcome, WorktreeAddition::Refused { message } if message.contains("cannot be created")),
            "{outcome:?}"
        );
        assert_eq!(run_git(&other, &["branch", "--list"]), before);
    }

    // A filter driver the repository defines.
    run_git(&main, &["config", "filter.x.smudge", "cat"]);
    assert_eq!(
        runner.add_worktree(&main, "ok", &base, &control),
        WorktreeAddition::Refused {
            message: WORKTREE_FILTERS_MESSAGE.to_owned()
        }
    );
    assert_eq!(branches(), registered);
    assert!(!worktrees.join("ok").exists());
}

#[test]
fn the_new_worktree_path_sits_beside_the_main_worktree() {
    use made_app::worktree::{check_worktree_name, new_worktree_path};
    let main = Path::new("/u/Repos/made");
    assert_eq!(
        new_worktree_path(main, "feat/a/b"),
        Some(PathBuf::from("/u/Repos/worktrees/made/feat-a-b"))
    );
    assert_eq!(new_worktree_path(main, ".."), None);
    assert_eq!(new_worktree_path(Path::new("/"), "x"), None);
    assert!(check_worktree_name("feat/x").is_ok());
    assert!(check_worktree_name("..").is_err());
    assert!(check_worktree_name("-x").is_err());
}

#[test]
fn every_status_read_carries_the_sync_counts() {
    if isolated("every_status_read_carries_the_sync_counts") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    init_repo(&main);
    run_git(&main, &["remote", "add", "origin", "/nowhere/origin.git"]);
    fs::write(main.join("fresh.txt"), "new\n").unwrap();
    let canonical = fs::canonicalize(&main).unwrap();
    let GitStatusRead::Ready(snapshot) = runner().read_status(&main, Some(&canonical)) else {
        panic!("status should be ready");
    };
    let sync = snapshot
        .sync
        .as_ref()
        .expect("the counts ride on the status read");
    assert_eq!(sync.branch.as_deref(), Some("main"));
    assert_eq!(sync.upstream, None);
    assert_eq!(sync.sync_remote.as_deref(), Some("origin"));
    assert_eq!(sync.remote_count, 1);
    assert!(row_letters(&snapshot, "fresh.txt").contains(&'U'));
}
