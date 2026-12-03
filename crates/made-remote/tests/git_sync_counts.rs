//! The local-only sync counts read: branch, upstream, ahead and behind, and the
//! sync remote, from real temporary repositories.

#[path = "../../made-app/tests/isolated_home/mod.rs"]
mod isolated_home;

use isolated_home::isolated;

use made_remote::git::{is_read_only_git_args, GitCommand, GitRunner, SyncInfo};
use made_remote::git_sync::{valid_remote_name, SyncControl, SyncOp, SyncOutcome, SyncRefusal};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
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

/// `path` as git takes it for a repository: a canonical Windows path has a
/// `\\?\` prefix that git reads as a host name.
fn git_url(path: &Path) -> String {
    let path = path.to_str().unwrap();
    path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
}

/// `count` empty commits on `reference` of the repository at `directory`.
fn bulk_commits(directory: &Path, reference: &str, count: u32, epoch: u32) {
    let mut script = String::new();
    for index in 0..count {
        script.push_str(&format!(
            "commit {reference}\ncommitter T <t@example.invalid> {} +0000\ndata 1\nx\n",
            epoch + index
        ));
        if index == 0 {
            script.push_str(&format!("from {reference}^0\n"));
        }
        script.push('\n');
    }
    let mut child = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(["fast-import", "--force", "--quiet"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
}

/// A bare `origin` and a clone of it with one commit on `main`, which tracks
/// `origin/main`.
struct Fixture {
    _temp: tempfile::TempDir,
    base: PathBuf,
    clone: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let origin = base.join("origin.git");
        fs::create_dir(&origin).unwrap();
        git_run(&origin, &["init", "--bare", "-b", "main"]);
        let seed = base.join("seed");
        fs::create_dir(&seed).unwrap();
        git_run(&seed, &["init", "-b", "main"]);
        fs::write(seed.join("a.txt"), "a").unwrap();
        git_run(&seed, &["add", "-A"]);
        git_run(&seed, &["commit", "-m", "one"]);
        git_run(&seed, &["remote", "add", "origin", &git_url(&origin)]);
        git_run(&seed, &["push", "-u", "origin", "main"]);
        let clone = base.join("clone");
        git_run(&base, &["clone", &git_url(&origin), &git_url(&clone)]);
        Self {
            _temp: temp,
            base,
            clone,
        }
    }

    fn origin(&self) -> PathBuf {
        self.base.join("origin.git")
    }

    /// `count` commits another clone pushes to `origin/main`, fetched here.
    fn behind(&self, count: u32) {
        let other = self.base.join("other");
        if !other.exists() {
            git_run(
                &self.base,
                &["clone", &git_url(&self.origin()), &git_url(&other)],
            );
        }
        bulk_commits(&other, "refs/heads/main", count, 1_700_000_000);
        git_run(&other, &["push", "origin", "main"]);
        git_run(&self.clone, &["fetch", "origin"]);
    }

    fn read(&self) -> Option<SyncInfo> {
        GitRunner::with_program("git").read_sync(&self.clone)
    }
}

fn info(fixture: &Fixture) -> SyncInfo {
    fixture.read().expect("the counts read")
}

#[test]
fn the_command_is_a_fixed_read_only_vector() {
    assert!(GitCommand::ALL.contains(&GitCommand::SyncCounts));
    assert!(is_read_only_git_args(GitCommand::SyncCounts.args()));
    assert_eq!(GitCommand::SyncCounts.label(), "sync-counts");
    for argument in GitCommand::SyncCounts.args() {
        for network in ["fetch", "pull", "push", "ls-remote", "clone"] {
            assert_ne!(*argument, network);
        }
    }
}

#[test]
fn up_to_date_branch_has_zero_counts() {
    if isolated("up_to_date_branch_has_zero_counts") {
        return;
    }
    let fixture = Fixture::new();
    assert_eq!(
        info(&fixture),
        SyncInfo {
            branch: Some("main".into()),
            upstream: Some("origin/main".into()),
            upstream_present: true,
            foreign_upstream: None,
            ahead: 0,
            behind: 0,
            sync_remote: Some("origin".into()),
            remote_count: 1,
        }
    );
}

#[test]
fn ahead_behind_and_both_are_counted() {
    if isolated("ahead_behind_and_both_are_counted") {
        return;
    }
    let fixture = Fixture::new();
    bulk_commits(&fixture.clone, "refs/heads/main", 2, 1_800_000_000);
    let ahead = info(&fixture);
    assert_eq!((ahead.ahead, ahead.behind), (2, 0));

    let fixture = Fixture::new();
    fixture.behind(3);
    let behind = info(&fixture);
    assert_eq!((behind.ahead, behind.behind), (0, 3));
    assert_eq!(behind.upstream.as_deref(), Some("origin/main"));
    assert!(behind.upstream_present);

    let fixture = Fixture::new();
    fixture.behind(3);
    bulk_commits(&fixture.clone, "refs/heads/main", 2, 1_800_000_000);
    let both = info(&fixture);
    assert_eq!((both.ahead, both.behind), (2, 3));
}

#[test]
fn counts_are_raw_numbers_without_a_cap() {
    if isolated("counts_are_raw_numbers_without_a_cap") {
        return;
    }
    let fixture = Fixture::new();
    bulk_commits(&fixture.clone, "refs/heads/main", 1005, 1_800_000_000);
    let ahead = info(&fixture);
    assert_eq!(ahead.ahead, 1005);

    let fixture = Fixture::new();
    fixture.behind(1003);
    let behind = info(&fixture);
    assert_eq!(behind.behind, 1003);
}

#[test]
fn detached_head_has_no_branch_and_no_upstream() {
    if isolated("detached_head_has_no_branch_and_no_upstream") {
        return;
    }
    let fixture = Fixture::new();
    git_run(&fixture.clone, &["checkout", "--detach"]);
    assert_eq!(
        info(&fixture),
        SyncInfo {
            branch: None,
            upstream: None,
            upstream_present: false,
            foreign_upstream: None,
            ahead: 0,
            behind: 0,
            sync_remote: Some("origin".into()),
            remote_count: 1,
        }
    );
}

#[test]
fn a_branch_without_upstream_falls_back_to_origin() {
    if isolated("a_branch_without_upstream_falls_back_to_origin") {
        return;
    }
    let fixture = Fixture::new();
    git_run(&fixture.clone, &["checkout", "-b", "topic"]);
    assert_eq!(
        info(&fixture),
        SyncInfo {
            branch: Some("topic".into()),
            upstream: None,
            upstream_present: false,
            foreign_upstream: None,
            ahead: 0,
            behind: 0,
            sync_remote: Some("origin".into()),
            remote_count: 1,
        }
    );
}

#[test]
fn an_unborn_branch_has_no_upstream() {
    if isolated("an_unborn_branch_has_no_upstream") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    git_run(temp.path(), &["init", "-b", "fresh"]);
    let read = GitRunner::with_program("git")
        .read_sync(temp.path())
        .expect("the counts read");
    assert_eq!(read.branch.as_deref(), Some("fresh"));
    assert_eq!(read.upstream, None);
    assert!(!read.upstream_present);
    assert_eq!((read.ahead, read.behind), (0, 0));
    assert_eq!((read.sync_remote, read.remote_count), (None, 0));
}

#[test]
fn an_upstream_whose_reference_is_gone_is_not_present() {
    if isolated("an_upstream_whose_reference_is_gone_is_not_present") {
        return;
    }
    let fixture = Fixture::new();
    git_run(
        &fixture.clone,
        &["update-ref", "-d", "refs/remotes/origin/main"],
    );
    let read = info(&fixture);
    assert_eq!(read.branch.as_deref(), Some("main"));
    assert_eq!(read.upstream.as_deref(), Some("origin/main"));
    assert!(!read.upstream_present);
    assert_eq!((read.ahead, read.behind), (0, 0));
    assert_eq!(read.foreign_upstream, None);
    assert_eq!(read.sync_remote.as_deref(), Some("origin"));
}

#[test]
fn an_upstream_that_is_not_a_named_remote_is_foreign() {
    if isolated("an_upstream_that_is_not_a_named_remote_is_foreign") {
        return;
    }
    for foreign in [
        "https://example.invalid/team/repo.git",
        "/some/where.git",
        ".",
    ] {
        let fixture = Fixture::new();
        git_run(&fixture.clone, &["config", "branch.main.remote", foreign]);
        let read = info(&fixture);
        assert_eq!(read.branch.as_deref(), Some("main"), "{foreign}");
        assert_eq!(read.foreign_upstream.as_deref(), Some(foreign));
        assert_eq!(read.upstream, None, "{foreign}");
        assert!(!read.upstream_present, "{foreign}");
        assert_eq!((read.ahead, read.behind), (0, 0), "{foreign}");
        assert_eq!(read.sync_remote, None, "{foreign}");
        assert_eq!(read.remote_count, 1);
    }
}

#[test]
fn several_remotes_with_origin_use_origin_and_without_it_none() {
    if isolated("several_remotes_with_origin_use_origin_and_without_it_none") {
        return;
    }
    let fixture = Fixture::new();
    git_run(
        &fixture.clone,
        &["remote", "add", "other", "/nowhere/a.git"],
    );
    git_run(&fixture.clone, &["checkout", "-b", "topic"]);
    let with_origin = info(&fixture);
    assert_eq!(with_origin.sync_remote.as_deref(), Some("origin"));
    assert_eq!(with_origin.remote_count, 2);

    git_run(&fixture.clone, &["remote", "rename", "origin", "first"]);
    let without = info(&fixture);
    assert_eq!(without.sync_remote, None);
    assert_eq!(without.remote_count, 2);
    assert_eq!(without.upstream, None);
}

#[test]
fn the_upstream_remote_wins_over_origin() {
    if isolated("the_upstream_remote_wins_over_origin") {
        return;
    }
    let fixture = Fixture::new();
    git_run(
        &fixture.clone,
        &["remote", "add", "other", "/nowhere/a.git"],
    );
    git_run(
        &fixture.clone,
        &[
            "update-ref",
            "refs/remotes/other/main",
            "refs/remotes/origin/main",
        ],
    );
    git_run(
        &fixture.clone,
        &["branch", "--set-upstream-to=other/main", "main"],
    );
    let read = info(&fixture);
    assert_eq!(read.upstream.as_deref(), Some("other/main"));
    assert!(read.upstream_present);
    assert_eq!(read.sync_remote.as_deref(), Some("other"));
    assert_eq!(read.remote_count, 2);
}

#[test]
fn a_single_remote_that_is_not_origin_is_the_sync_remote() {
    if isolated("a_single_remote_that_is_not_origin_is_the_sync_remote") {
        return;
    }
    let fixture = Fixture::new();
    git_run(&fixture.clone, &["remote", "rename", "origin", "upstream"]);
    let tracked = info(&fixture);
    assert_eq!(tracked.upstream.as_deref(), Some("upstream/main"));
    assert_eq!(tracked.sync_remote.as_deref(), Some("upstream"));

    git_run(&fixture.clone, &["checkout", "-b", "topic"]);
    let untracked = info(&fixture);
    assert_eq!(untracked.upstream, None);
    assert_eq!(untracked.sync_remote.as_deref(), Some("upstream"));
    assert_eq!(untracked.remote_count, 1);
}

#[test]
fn no_remote_means_no_sync_remote() {
    if isolated("no_remote_means_no_sync_remote") {
        return;
    }
    let fixture = Fixture::new();
    git_run(&fixture.clone, &["remote", "remove", "origin"]);
    let read = info(&fixture);
    assert_eq!(read.sync_remote, None);
    assert_eq!(read.remote_count, 0);
    assert_eq!(read.upstream, None);
}

#[test]
fn a_tag_named_like_the_branch_keeps_its_upstream() {
    if isolated("a_tag_named_like_the_branch_keeps_its_upstream") {
        return;
    }
    let fixture = Fixture::new();
    git_run(&fixture.clone, &["tag", "main"]);
    bulk_commits(&fixture.clone, "refs/heads/main", 2, 1_800_000_000);
    let read = info(&fixture);
    assert_eq!(read.branch.as_deref(), Some("main"));
    assert_eq!(read.upstream.as_deref(), Some("origin/main"));
    assert!(read.upstream_present);
    assert_eq!((read.ahead, read.behind), (2, 0));
    assert_eq!(read.sync_remote.as_deref(), Some("origin"));
}

/// Remotes named like options still count: `a` and `-x` make two remotes and
/// none is `origin`; `-x` alone is the sync remote, which sync refuses.
#[test]
fn every_remote_counts_whatever_its_name() {
    if isolated("every_remote_counts_whatever_its_name") {
        return;
    }
    let fixture = Fixture::new();
    git_run(&fixture.clone, &["checkout", "-b", "topic"]);
    git_run(&fixture.clone, &["remote", "rename", "origin", "a"]);
    git_run(
        &fixture.clone,
        &["config", "remote.-x.url", "/nowhere/x.git"],
    );
    let two = info(&fixture);
    assert_eq!(two.remote_count, 2);
    assert_eq!(two.sync_remote, None);

    git_run(&fixture.clone, &["remote", "remove", "a"]);
    let only = info(&fixture);
    assert_eq!(only.remote_count, 1);
    assert_eq!(only.sync_remote.as_deref(), Some("-x"));
}

/// `branch.<name>.remote` without `branch.<name>.merge` is no upstream: the
/// sync remote is `origin`, not the configured remote.
#[test]
fn a_configured_remote_without_merge_is_no_upstream() {
    if isolated("a_configured_remote_without_merge_is_no_upstream") {
        return;
    }
    let fixture = Fixture::new();
    git_run(&fixture.clone, &["checkout", "-b", "topic"]);
    git_run(
        &fixture.clone,
        &["remote", "add", "other", "/nowhere/a.git"],
    );
    git_run(&fixture.clone, &["config", "branch.topic.remote", "other"]);
    let read = info(&fixture);
    assert_eq!(read.upstream, None);
    assert_eq!(read.foreign_upstream, None);
    assert_eq!(read.sync_remote.as_deref(), Some("origin"));
}

/// The configurations of the count tests, each in a fixture of its own.
fn matrix() -> Vec<(&'static str, Fixture)> {
    let case = |name, setup: &dyn Fn(&Path)| {
        let fixture = Fixture::new();
        setup(&fixture.clone);
        (name, fixture)
    };
    vec![
        case("tracked", &|_| {}),
        case("same-named tag", &|clone| {
            git_run(clone, &["tag", "main"]);
        }),
        case("no upstream", &|clone| {
            git_run(clone, &["checkout", "-b", "topic"]);
        }),
        case("detached", &|clone| {
            git_run(clone, &["checkout", "--detach"]);
        }),
        case("foreign", &|clone| {
            git_run(clone, &["config", "branch.main.remote", "/some/where.git"]);
        }),
        case("upstream on another remote", &|clone| {
            git_run(clone, &["remote", "add", "other", "/nowhere/a.git"]);
            git_run(
                clone,
                &[
                    "update-ref",
                    "refs/remotes/other/main",
                    "refs/remotes/origin/main",
                ],
            );
            git_run(clone, &["branch", "--set-upstream-to=other/main", "main"]);
        }),
        case("several remotes without origin", &|clone| {
            git_run(clone, &["remote", "add", "other", "/nowhere/a.git"]);
            git_run(clone, &["remote", "rename", "origin", "first"]);
            git_run(clone, &["checkout", "-b", "topic"]);
        }),
        case("-x beside another remote", &|clone| {
            git_run(clone, &["checkout", "-b", "topic"]);
            git_run(clone, &["remote", "rename", "origin", "a"]);
            git_run(clone, &["config", "remote.-x.url", "/nowhere/x.git"]);
        }),
        case("-x alone", &|clone| {
            git_run(clone, &["checkout", "-b", "topic"]);
            git_run(clone, &["remote", "remove", "origin"]);
            git_run(clone, &["config", "remote.-x.url", "/nowhere/x.git"]);
        }),
        case("remote without merge", &|clone| {
            git_run(clone, &["checkout", "-b", "topic"]);
            git_run(clone, &["remote", "add", "other", "/nowhere/a.git"]);
            git_run(clone, &["config", "branch.topic.remote", "other"]);
        }),
        case("several merge values", &|clone| {
            git_run(
                clone,
                &["config", "--add", "branch.main.merge", "refs/heads/second"],
            );
        }),
        case("a branch named with =", &|clone| {
            git_run(
                clone,
                &["checkout", "-b", "release=1", "--track", "origin/main"],
            );
        }),
        case("a remote named with =", &|clone| {
            git_run(clone, &["remote", "rename", "origin", "up=x"]);
        }),
        case("no remote", &|clone| {
            git_run(clone, &["remote", "remove", "origin"]);
        }),
    ]
}

/// The count read and the sync planner see the same branch, upstream and
/// sync remote: the planner's refusals before any git write say which.
#[test]
fn the_count_read_and_the_planner_agree() {
    if isolated("the_count_read_and_the_planner_agree") {
        return;
    }
    // No system credential helper (Apple git's osxkeychain) ever runs.
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    fs::write(home.join(".gitconfig"), "[credential]\n\thelper =\n").unwrap();
    let runner = GitRunner::with_program("git");
    let sync =
        |fixture: &Fixture, op: SyncOp| runner.sync(&fixture.clone, &op, &SyncControl::default());
    let publish = |remote: &str| SyncOp::Publish {
        remote: remote.to_owned(),
    };
    for (name, fixture) in matrix() {
        let read = info(&fixture);
        // The sync remote: publishing elsewhere is refused for the reason the
        // count read gives.
        let elsewhere = sync(&fixture, publish("not-a-remote"));
        let expected = if read.branch.is_none() {
            SyncOutcome::Refused(SyncRefusal::NoUpstream)
        } else if read.foreign_upstream.is_some() {
            SyncOutcome::Refused(SyncRefusal::ForeignUpstream)
        } else {
            match read.sync_remote.as_deref() {
                None if read.remote_count == 0 => SyncOutcome::Refused(SyncRefusal::NoRemote),
                None => SyncOutcome::Refused(SyncRefusal::AmbiguousRemote),
                Some(remote) if !valid_remote_name(remote) => {
                    SyncOutcome::Refused(SyncRefusal::InvalidName)
                }
                Some(_) => SyncOutcome::Refused(SyncRefusal::NotSyncRemote),
            }
        };
        assert_eq!(elsewhere, expected, "{name}: {read:?}");
        // The upstream: a pull is refused for want of one exactly when the
        // count read has none.
        if expected == SyncOutcome::Refused(SyncRefusal::NotSyncRemote) {
            let pull = sync(&fixture, SyncOp::Pull);
            assert_eq!(
                pull == SyncOutcome::Refused(SyncRefusal::NoUpstream),
                read.upstream.is_none(),
                "{name}: {read:?} {pull:?}"
            );
            // The branch and the sync remote: publishing to the count read's
            // sync remote pushes the count read's branch there.
            let remote = read.sync_remote.clone().unwrap();
            let branch = read.branch.clone().unwrap();
            let outcome = sync(&fixture, publish(&remote));
            if remote == "origin" {
                assert_eq!(outcome, SyncOutcome::Done, "{name}");
                git_run(
                    &fixture.origin(),
                    &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
                );
            } else {
                assert!(
                    matches!(outcome, SyncOutcome::Failed { .. }),
                    "{name}: {outcome:?}"
                );
            }
        }
    }
}

#[test]
fn a_failed_read_yields_no_counts() {
    if isolated("a_failed_read_yields_no_counts") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    assert_eq!(GitRunner::with_program("git").read_sync(temp.path()), None);
    let missing = temp.path().join("missing");
    assert_eq!(GitRunner::with_program("git").read_sync(&missing), None);
    assert_eq!(
        GitRunner::with_program("/definitely/not/git").read_sync(temp.path()),
        None
    );
}

/// Every process of the read gets the read hardening: no transport name that a
/// repository could use, protocol denial on the command line, and no network
/// subcommand.
#[cfg(unix)]
#[test]
fn the_count_read_uses_no_transport() {
    if isolated("the_count_read_uses_no_transport") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    git_run(
        &fixture.clone,
        &["remote", "add", "web", "https://example.invalid/r.git"],
    );
    let log = fixture.base.join("calls.log");
    let wrapper = fixture.base.join("git-wrapper.sh");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nprintf 'PROTOCOL=%s\\n' \"$GIT_ALLOW_PROTOCOL\" >> '{log}'\nprintf 'ARGS=%s\\n' \"$*\" >> '{log}'\nexec git \"$@\"\n",
            log = log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let read = GitRunner::with_program(&wrapper).read_sync(&fixture.clone);
    assert!(read.is_some());
    let text = fs::read_to_string(&log).unwrap();
    let protocols: Vec<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix("PROTOCOL="))
        .collect();
    let calls: Vec<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix("ARGS="))
        .collect();
    assert!(!calls.is_empty());
    assert_eq!(protocols.len(), calls.len());
    for protocol in protocols {
        assert!(!protocol.is_empty());
        assert_ne!(protocol, "https:ssh:git");
        assert!(!protocol.contains("https") && !protocol.contains("ssh"));
    }
    for call in calls {
        assert!(call.contains("protocol.allow=never"), "{call}");
        assert!(call.contains("protocol.https.allow=never"), "{call}");
        assert!(call.contains("protocol.ssh.allow=never"), "{call}");
        for network in ["fetch", "pull", "push", "ls-remote", "clone"] {
            assert!(!call.split(' ').any(|word| word == network), "{call}");
        }
    }
}

mod in_a_status_read {
    use made_remote::git::{
        parse_porcelain_v1_z, status_with_sync, sync_of_status, SyncInfo, MAX_STATUS_SYNC_BYTES,
    };

    fn info() -> SyncInfo {
        SyncInfo {
            branch: Some("main".into()),
            upstream: Some("origin/main".into()),
            upstream_present: true,
            foreign_upstream: None,
            ahead: 2,
            behind: 3,
            sync_remote: Some("origin".into()),
            remote_count: 1,
        }
    }

    #[test]
    fn the_counts_come_first_and_git_s_output_follows_unchanged() {
        if super::isolated(
            "in_a_status_read::the_counts_come_first_and_git_s_output_follows_unchanged",
        ) {
            return;
        }
        let status = b" M a.txt\0?? b.txt\0".to_vec();
        let sent = status_with_sync(status.clone(), Some(&info()));
        assert_eq!(sync_of_status(&sent), Some(info()));
        let start = sent.iter().position(|b| *b == 0).unwrap() + 1;
        assert_eq!(&sent[start..], status.as_slice());
        // A reader that does not know the record skips it as an ignored one.
        assert_eq!(parse_porcelain_v1_z(&sent), parse_porcelain_v1_z(&status));
    }

    #[test]
    fn no_counts_or_none_that_fit_leave_the_output_as_git_wrote_it() {
        if super::isolated(
            "in_a_status_read::no_counts_or_none_that_fit_leave_the_output_as_git_wrote_it",
        ) {
            return;
        }
        let status = b" M a.txt\0".to_vec();
        assert_eq!(status_with_sync(status.clone(), None), status);
        assert_eq!(sync_of_status(&status), None);
        let huge = SyncInfo {
            branch: Some("b".repeat(MAX_STATUS_SYNC_BYTES)),
            ..info()
        };
        assert_eq!(status_with_sync(status.clone(), Some(&huge)), status);
        // Nothing grows a read past what the client accepts.
        let full = vec![b'x'; made_remote::protocol::MAX_GIT_BYTES as usize];
        assert_eq!(status_with_sync(full.clone(), Some(&info())), full);
    }

    #[test]
    fn counts_with_the_longest_names_git_allows_fit() {
        if super::isolated("in_a_status_read::counts_with_the_longest_names_git_allows_fit") {
            return;
        }
        let long = |c: &str| Some(c.repeat(1024));
        let widest = SyncInfo {
            branch: long("b"),
            upstream: long("u"),
            upstream_present: true,
            foreign_upstream: long("f"),
            ahead: u32::MAX,
            behind: u32::MAX,
            sync_remote: long("r"),
            remote_count: u32::MAX,
        };
        let sent = status_with_sync(Vec::new(), Some(&widest));
        assert_eq!(sync_of_status(&sent), Some(widest));
    }

    #[test]
    fn a_file_name_is_never_read_as_counts() {
        if super::isolated("in_a_status_read::a_file_name_is_never_read_as_counts") {
            return;
        }
        // The original path of a rename is printed raw; the first record is
        // the only one read, and git never starts one with `!!`.
        let json = serde_json::to_string(&info()).unwrap();
        let named = format!("R  new\0!! made-sync:{json}\0");
        assert_eq!(sync_of_status(named.as_bytes()), None);
        assert_eq!(sync_of_status(b"?? !! made-sync:{}\0"), None);
        assert_eq!(sync_of_status(b""), None);
    }
}
