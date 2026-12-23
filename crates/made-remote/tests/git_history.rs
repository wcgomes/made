//! Hardened commit history reads with real temporary repositories.

#[path = "../../made-app/tests/isolated_home/mod.rs"]
mod isolated_home;

use isolated_home::isolated;

use made_remote::git::{ChangeKind, GitLimits, GitRunner};
use made_remote::git_diff::{
    DiffContent, DiffLineKind, DiffRequest, DiffSide, DiffStatus, GitDiff, GitDiffRead,
};
use made_remote::git_history::{
    Commit, CommitFiles, CommitId, CommitList, CommitRef, HistoryQuery, HistoryRead,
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

fn empty_repository(base: &Path) -> PathBuf {
    let repository = base.join("repo");
    fs::create_dir_all(&repository).unwrap();
    git_run(&repository, &["init", "-q", "-b", "main"]);
    repository
}

fn commit(repository: &Path, file: &str, content: &str, message: &str) {
    let path = repository.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
    git_run(repository, &["add", "-A"]);
    git_run(repository, &["commit", "-q", "-m", message]);
}

fn read(repository: &Path, query: HistoryQuery) -> HistoryRead {
    GitRunner::new().read_history(repository, &query)
}

fn log(repository: &Path, limit: u32) -> CommitList {
    match read(repository, HistoryQuery::Log { limit, known: None }) {
        HistoryRead::Log(list) => list,
        other => panic!("expected a list, got {other:?}"),
    }
}

fn by_subject<'a>(list: &'a CommitList, subject: &str) -> &'a Commit {
    list.commits
        .iter()
        .find(|commit| commit.subject == subject)
        .unwrap_or_else(|| panic!("no commit {subject:?} in {list:?}"))
}

fn files(directory: &Path, commit: &Commit) -> CommitFiles {
    match read(
        directory,
        HistoryQuery::Files {
            commit: commit.id,
            parent: commit.parents.first().copied(),
        },
    ) {
        HistoryRead::Files(files) => files,
        other => panic!("expected files, got {other:?}"),
    }
}

fn rows(files: &CommitFiles) -> Vec<(ChangeKind, String, Option<String>)> {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    files
        .files
        .iter()
        .map(|file| {
            (
                file.kind,
                text(file.path.as_bytes()),
                file.original.as_ref().map(|path| text(path.as_bytes())),
            )
        })
        .collect()
}

fn diff(directory: &Path, side: DiffSide, path: &str, original: Option<&str>) -> GitDiff {
    let request = DiffRequest {
        side,
        path: path.into(),
        original: original.map(PathBuf::from),
    };
    match GitRunner::new().read_diff(directory, &request) {
        GitDiffRead::Ready(diff) => diff,
        other => panic!("expected a diff, got {other:?}"),
    }
}

fn lines(diff: &GitDiff, kind: DiffLineKind) -> Vec<&str> {
    let DiffContent::Text(hunks) = &diff.content else {
        panic!("expected text, got {diff:?}")
    };
    hunks
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .filter(|line| line.kind == kind)
        .map(|line| line.text.as_str())
        .collect()
}

fn local(name: &str, current: bool) -> CommitRef {
    CommitRef::Local {
        name: name.into(),
        current,
    }
}

#[test]
fn branches_merges_remote_commits_and_tags_are_listed_children_first() {
    if isolated("branches_merges_remote_commits_and_tags_are_listed_children_first") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = empty_repository(temp.path());
    commit(&repository, "a", "1", "base");
    git_run(&repository, &["tag", "-a", "v1", "-m", "one"]);
    git_run(&repository, &["switch", "-qc", "topic"]);
    commit(&repository, "b", "1", "on topic");
    git_run(&repository, &["switch", "-q", "main"]);
    commit(&repository, "a", "2", "on main");
    git_run(
        &repository,
        &["merge", "-q", "--no-ff", "topic", "-m", "merge topic"],
    );
    git_run(&repository, &["switch", "-qc", "upstream-only"]);
    commit(&repository, "c", "1", "only remote");
    git_run(
        &repository,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    git_run(
        &repository,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    git_run(&repository, &["switch", "-q", "main"]);
    git_run(&repository, &["branch", "-qD", "upstream-only"]);
    // A stash is not part of the history shown, and a repository cannot hide
    // its references.
    fs::write(repository.join("a"), "stashed").unwrap();
    git_run(&repository, &["stash", "-q"]);
    git_run(
        &repository,
        &["config", "log.excludeDecoration", "refs/tags/*"],
    );

    // A tag of the same name makes git spell the branch `heads/main`.
    git_run(&repository, &["tag", "main", "v1"]);
    let list = log(&repository, 200);
    let head = by_subject(&list, "merge topic");
    assert_eq!(head.refs, [local("main", true)]);
    git_run(&repository, &["tag", "-d", "main"]);

    let list = log(&repository, 200);
    assert_eq!(list.commits.len(), 5, "{list:?}");
    assert!(!list.more);
    for (at, commit) in list.commits.iter().enumerate() {
        for parent in &commit.parents {
            let below = list.commits.iter().position(|c| c.id == *parent).unwrap();
            assert!(below > at, "a parent comes after its child");
        }
    }
    let merge = by_subject(&list, "merge topic");
    assert_eq!(
        merge.parents,
        [
            by_subject(&list, "on main").id,
            by_subject(&list, "on topic").id
        ]
    );
    assert_eq!(merge.refs, [local("main", true)]);
    assert_eq!(merge.author, "Made Test");
    assert_eq!(merge.date.len(), "2026-01-31 09:30:00 +0100".len());
    assert_eq!(by_subject(&list, "on topic").refs, [local("topic", false)]);
    assert_eq!(
        by_subject(&list, "only remote").refs,
        [CommitRef::Remote {
            name: "origin/main".into()
        }]
    );
    assert_eq!(
        by_subject(&list, "base").refs,
        [CommitRef::Tag { name: "v1".into() }]
    );
}

#[test]
fn detached_unborn_and_empty_repositories_are_listed() {
    if isolated("detached_unborn_and_empty_repositories_are_listed") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = empty_repository(temp.path());
    let empty = log(&repository, 200);
    assert!(empty.commits.is_empty() && !empty.more);
    commit(&repository, "a", "1", "first");
    commit(&repository, "a", "2", "second");
    git_run(&repository, &["checkout", "-q", "--detach", "HEAD~1"]);
    let list = log(&repository, 200);
    assert_eq!(by_subject(&list, "first").refs, [CommitRef::Head]);
    assert_eq!(by_subject(&list, "second").refs, [local("main", false)]);
    git_run(&repository, &["switch", "-q", "--orphan", "fresh"]);
    assert_eq!(log(&repository, 200).commits.len(), 2);
    // A folder that is no repository is a failure, not an empty history.
    let outside = tempfile::tempdir().unwrap();
    assert!(matches!(
        read(
            outside.path(),
            HistoryQuery::Log {
                limit: 200,
                known: None
            }
        ),
        HistoryRead::Unavailable { .. }
    ));
}

#[test]
fn pages_and_the_reference_fingerprint_bound_the_walk() {
    if isolated("pages_and_the_reference_fingerprint_bound_the_walk") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = empty_repository(temp.path());
    for number in 0..3 {
        commit(&repository, "a", &number.to_string(), &format!("c{number}"));
    }
    let two = log(&repository, 2);
    assert_eq!((two.commits.len(), two.more), (2, true));
    let three = log(&repository, 3);
    assert_eq!((three.commits.len(), three.more), (3, false));
    let again = |known| {
        read(
            &repository,
            HistoryQuery::Log {
                limit: 3,
                known: Some(known),
            },
        )
    };
    let mut known = three.refs;
    fs::write(repository.join("a"), "edited").unwrap();
    assert_eq!(again(known), HistoryRead::Unchanged);
    // A branch and a switch that stays on the same commit both count.
    for change in [&["branch", "other"][..], &["switch", "-q", "other"][..]] {
        git_run(&repository, change);
        let HistoryRead::Log(list) = again(known) else {
            panic!("{change:?} went unnoticed")
        };
        known = list.refs;
        assert_eq!(again(known), HistoryRead::Unchanged);
    }
}

#[test]
fn a_commit_lists_its_files_against_its_first_parent() {
    if isolated("a_commit_lists_its_files_against_its_first_parent") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = empty_repository(temp.path());
    let long = "one\ntwo\nthree\nfour\nfive\n";
    fs::write(repository.join("gone.txt"), "x\n").unwrap();
    fs::write(repository.join("old name.txt"), long).unwrap();
    commit(&repository, "kept.txt", "1\n", "root");
    git_run(&repository, &["switch", "-qc", "side"]);
    commit(&repository, "side.txt", "s\n", "side");
    git_run(&repository, &["switch", "-q", "main"]);
    git_run(&repository, &["rm", "-q", "gone.txt"]);
    git_run(&repository, &["mv", "old name.txt", "new.txt"]);
    fs::write(repository.join("added.txt"), "a\n").unwrap();
    commit(&repository, "kept.txt", "2\n", "all kinds");
    git_run(
        &repository,
        &["merge", "-q", "--no-ff", "side", "-m", "merge"],
    );
    git_run(
        &repository,
        &["commit", "-q", "--allow-empty", "-m", "empty"],
    );
    let list = log(&repository, 200);
    let new = |path: &str| (ChangeKind::New, path.to_owned(), None);
    assert_eq!(
        rows(&files(&repository, by_subject(&list, "root"))),
        [new("gone.txt"), new("kept.txt"), new("old name.txt")]
    );
    assert_eq!(
        rows(&files(&repository, by_subject(&list, "all kinds"))),
        [
            new("added.txt"),
            (ChangeKind::Deleted, "gone.txt".into(), None),
            (ChangeKind::Modified, "kept.txt".into(), None),
            (
                ChangeKind::Renamed,
                "new.txt".into(),
                Some("old name.txt".into())
            ),
        ]
    );
    assert_eq!(
        rows(&files(&repository, by_subject(&list, "merge"))),
        [new("side.txt")]
    );
    assert!(files(&repository, by_subject(&list, "empty"))
        .files
        .is_empty());
}

#[test]
fn repository_settings_hide_neither_commits_nor_submodules_nor_text() {
    if isolated("repository_settings_hide_neither_commits_nor_submodules_nor_text") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = empty_repository(temp.path());
    let bump = |id: &str| {
        let entry = format!("160000,{id},lib");
        git_run(
            &repository,
            &["update-index", "--add", "--cacheinfo", &entry],
        );
    };
    fs::write(
        repository.join(".gitmodules"),
        "[submodule \"lib\"]\n\tpath = lib\n\turl = ./lib\n\tignore = all\n",
    )
    .unwrap();
    git_run(&repository, &["add", ".gitmodules"]);
    bump(&"1".repeat(40));
    git_run(&repository, &["commit", "-q", "-m", "base"]);
    bump(&"2".repeat(40));
    git_run(&repository, &["commit", "-q", "-m", "Correção"]);
    for encoding in ["UTF-16", "ISO-8859-1"] {
        git_run(&repository, &["config", "i18n.logOutputEncoding", encoding]);
        let list = log(&repository, 200);
        assert_eq!(list.commits.len(), 2, "{encoding}");
        let commit = by_subject(&list, "Correção");
        let files = files(&repository, commit);
        assert_eq!(
            rows(&files),
            [(ChangeKind::Modified, "lib".to_owned(), None)]
        );
        assert!(files.files[0].submodule);
    }
}

#[test]
fn a_commit_keeps_its_many_tags() {
    if isolated("a_commit_keeps_its_many_tags") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = empty_repository(temp.path());
    commit(&repository, "a", "1", "base");
    let id = git_run(&repository, &["rev-parse", "HEAD"]);
    let packed: String = (0..101)
        .map(|tag| format!("{id} refs/tags/v{tag:03}\n"))
        .collect();
    fs::write(repository.join(".git/packed-refs"), packed).unwrap();
    assert_eq!(log(&repository, 200).commits[0].refs.len(), 102);
}

#[test]
fn a_subfolder_lists_its_own_files_and_counts_the_others() {
    if isolated("a_subfolder_lists_its_own_files_and_counts_the_others") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = empty_repository(temp.path());
    let text = |name: &str| format!("{name}\nsecond\nthird\nfourth\nfifth\n");
    for name in ["in/leaves", "enters", "in/stays", "x", "y"] {
        let path = repository.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text(name)).unwrap();
    }
    // A sibling folder whose name begins the same is outside.
    commit(&repository, "in2/z", "z\n", "root");
    git_run(&repository, &["mv", "in/leaves", "left"]);
    git_run(&repository, &["mv", "enters", "in/entered"]);
    fs::write(repository.join("x"), "changed\n").unwrap();
    fs::write(repository.join("y"), "changed\n").unwrap();
    commit(&repository, "in2/z", "changed\n", "moves");
    let folder = repository.join("in");
    let moves = by_subject(&log(&folder, 200), "moves").clone();
    let listed = files(&folder, &moves);
    assert_eq!(
        rows(&listed),
        [
            (ChangeKind::New, "entered".into(), None),
            (ChangeKind::Deleted, "leaves".into(), None),
        ]
    );
    assert_eq!(listed.outside, 3);
    let side = DiffSide::CommitChange {
        commit: moves.id,
        parent: moves.parents.first().copied(),
    };
    assert_eq!(
        diff(&folder, side, "entered", None).status,
        DiffStatus::Added
    );
    assert_eq!(
        diff(&folder, side, "leaves", None).status,
        DiffStatus::Deleted
    );
    let request = DiffRequest {
        side,
        path: "../x".into(),
        original: None,
    };
    assert!(matches!(
        GitRunner::new().read_diff(&folder, &request),
        GitDiffRead::Unavailable { .. }
    ));
}

#[test]
fn one_file_shows_the_change_the_content_and_the_distance_to_disk() {
    if isolated("one_file_shows_the_change_the_content_and_the_distance_to_disk") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = empty_repository(temp.path());
    commit(&repository, "f[1].txt", "one\n", "first");
    commit(&repository, "f[1].txt", "one\ntwo\n", "second");
    commit(&repository, "f[1].txt", "one\ntwo\nthree\n", "third");
    fs::write(repository.join("f[1].txt"), "one\ntwo\nthree\ndisk\n").unwrap();
    let list = log(&repository, 200);
    let second = by_subject(&list, "second");
    let change = DiffSide::CommitChange {
        commit: second.id,
        parent: second.parents.first().copied(),
    };
    let shown = diff(&repository, change, "f[1].txt", None);
    assert_eq!(lines(&shown, DiffLineKind::Added), ["two"]);
    let content = DiffSide::CommitContent { commit: second.id };
    let shown = diff(&repository, content, "f[1].txt", None);
    assert_eq!(lines(&shown, DiffLineKind::Added), ["one", "two"]);
    let current = DiffSide::CommitToWorkingTree { commit: second.id };
    let shown = diff(&repository, current, "f[1].txt", None);
    assert_eq!(lines(&shown, DiffLineKind::Added), ["three", "disk"]);
    fs::remove_file(repository.join("f[1].txt")).unwrap();
    assert_eq!(
        diff(&repository, current, "f[1].txt", None).status,
        DiffStatus::Deleted
    );
    let first = by_subject(&list, "first");
    let root = DiffSide::CommitChange {
        commit: first.id,
        parent: None,
    };
    assert_eq!(
        diff(&repository, root, "f[1].txt", None).status,
        DiffStatus::Added
    );
}

#[test]
fn a_committed_rename_shows_both_paths() {
    if isolated("a_committed_rename_shows_both_paths") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = empty_repository(temp.path());
    commit(&repository, "old", "1\n2\n3\n4\n5\n6\n", "root");
    git_run(&repository, &["mv", "old", "new"]);
    commit(&repository, "new", "1\n2\n3\n4\n5\n6\n7\n", "renamed");
    let list = log(&repository, 200);
    let renamed = by_subject(&list, "renamed");
    let side = DiffSide::CommitChange {
        commit: renamed.id,
        parent: renamed.parents.first().copied(),
    };
    let shown = diff(&repository, side, "new", Some("old"));
    assert_eq!(
        shown.status,
        DiffStatus::Renamed {
            from: "old".into(),
            to: "new".into()
        }
    );
    assert_eq!(lines(&shown, DiffLineKind::Added), ["7"]);
}

#[test]
fn a_sha256_repository_uses_its_own_empty_tree() {
    if isolated("a_sha256_repository_uses_its_own_empty_tree") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().join("repo");
    fs::create_dir(&repository).unwrap();
    git_run(
        &repository,
        &["init", "-q", "-b", "main", "--object-format=sha256"],
    );
    commit(&repository, "a", "1\n", "root");
    let list = log(&repository, 200);
    let root = &list.commits[0];
    assert_eq!(root.id.as_str().len(), 64);
    assert_eq!(files(&repository, root).files.len(), 1);
    let content = DiffSide::CommitContent { commit: root.id };
    assert_eq!(
        lines(&diff(&repository, content, "a", None), DiffLineKind::Added),
        ["1"]
    );
}

#[test]
fn an_unknown_commit_and_a_failing_git_are_unavailable() {
    if isolated("an_unknown_commit_and_a_failing_git_are_unavailable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repository = empty_repository(temp.path());
    commit(&repository, "a", "1\n", "root");
    let unknown = CommitId::parse(&"1".repeat(40)).unwrap();
    assert!(matches!(
        read(
            &repository,
            HistoryQuery::Files {
                commit: unknown,
                parent: None
            }
        ),
        HistoryRead::Unavailable { .. }
    ));
    let missing = GitRunner::with_limits(temp.path().join("no-git"), GitLimits::BOUNDED);
    assert!(matches!(
        missing.read_history(
            &repository,
            &HistoryQuery::Log {
                limit: 1,
                known: None
            }
        ),
        HistoryRead::Unavailable { .. }
    ));
}

#[cfg(unix)]
#[test]
fn no_repository_program_runs_for_any_history_read() {
    use std::os::unix::fs::PermissionsExt;
    if isolated("no_repository_program_runs_for_any_history_read") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = empty_repository(&base);
    fs::write(
        repository.join(".gitattributes"),
        "*.txt diff=evil filter=evil\n",
    )
    .unwrap();
    commit(&repository, "a.txt", "1\n", "root");
    commit(&repository, "a.txt", "2\n", "second");
    let marker = base.join("marker");
    let program = base.join("evil.sh");
    fs::write(
        &program,
        format!("#!/bin/sh\necho ran >> '{}'\ncat\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let evil = program.to_str().unwrap();
    for (key, value) in [
        ("core.fsmonitor", evil),
        ("core.pager", evil),
        ("pager.log", evil),
        ("diff.external", evil),
        ("diff.evil.textconv", evil),
        ("diff.evil.command", evil),
        ("filter.evil.clean", evil),
        ("gpg.program", evil),
        ("log.showSignature", "true"),
    ] {
        git_run(&repository, &["config", key, value]);
    }
    let _ = fs::remove_file(&marker);
    fs::write(repository.join("a.txt"), "3\n").unwrap();
    let list = log(&repository, 200);
    let second = by_subject(&list, "second");
    files(&repository, second);
    let parent = second.parents.first().copied();
    for side in [
        DiffSide::CommitChange {
            commit: second.id,
            parent,
        },
        DiffSide::CommitContent { commit: second.id },
        DiffSide::CommitToWorkingTree { commit: second.id },
    ] {
        diff(&repository, side, "a.txt", None);
    }
    assert!(!marker.exists(), "a repository program ran");
}
