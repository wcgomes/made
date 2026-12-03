//! Git sync coordination (explorer-git-sync, tasks 2.1 and 2.2): one write at a
//! time per repository across tabs, the per-repository automatic fetch choice
//! and its schedule.
//!
//! The model tests drive a [`SyncCoordinator`] over a scripted executor and an
//! injected clock, so schedules of minutes take no time. The git tests run the
//! real hardened runner against `file://` remotes in a private home.

#[allow(dead_code)] // shared by every app-level test binary; each uses a part
mod app_harness;
mod git_paths;
mod git_repo;
mod painted;
mod private_home;
mod support;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use made_app::git_sync::{
    AutoFetch, Clock, LocalSyncExecutor, RepoKey, RequestResult, RunningOp, StopReason,
    SyncCoordinator, SyncEvent, SyncExecutor, SyncFailureKind, SyncInfo, SyncJob, SyncOp,
    SyncOrigin, SyncOutcome, SyncRefusal, SyncRun, SyncStore, SyncTiming, SystemClock, TabFacts,
    TabSync,
};
use made_app::wake::AppWake;
use made_remote::git::GitRunner;
use made_remote::git_sync::SyncControl;
use painted::output_text;

const MINUTE: Duration = Duration::from_secs(60);

// ---- model fixtures ---------------------------------------------------------

/// A clock the test moves.
struct FakeClock(Mutex<Instant>);

impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(Instant::now())))
    }

    fn advance(&self, by: Duration) {
        *self.0.lock().unwrap() += by;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        *self.0.lock().unwrap()
    }
}

/// What the scripted executor does for one run.
struct Step {
    run: SyncRun,
    hold: Option<Receiver<()>>,
}

/// Lets a held run end.
struct Release(Sender<()>);

impl Release {
    fn release(self) {
        let _ = self.0.send(());
    }
}

/// An executor that records the jobs it gets and answers from a script; a
/// held step blocks its worker until released. Without a step a run is a
/// quiet success.
#[derive(Default)]
struct Scripted {
    steps: Mutex<VecDeque<Step>>,
    jobs: Mutex<Vec<SyncJob>>,
}

impl Scripted {
    fn push(&self, outcome: SyncOutcome, quiet: bool, hold: Option<Receiver<()>>) {
        self.steps.lock().unwrap().push_back(Step {
            run: SyncRun { outcome, quiet },
            hold,
        });
    }

    fn then(&self, outcome: SyncOutcome) {
        self.push(outcome, false, None);
    }

    fn hold(&self, outcome: SyncOutcome) -> Release {
        let (sender, receiver) = channel();
        self.push(outcome, false, Some(receiver));
        Release(sender)
    }

    fn hold_quiet(&self) -> Release {
        let (sender, receiver) = channel();
        self.push(SyncOutcome::Done, true, Some(receiver));
        Release(sender)
    }

    fn jobs(&self) -> Vec<SyncJob> {
        self.jobs.lock().unwrap().clone()
    }

    fn ops(&self) -> Vec<SyncOp> {
        self.jobs().into_iter().map(|job| job.op).collect()
    }
}

impl SyncExecutor for Scripted {
    fn run(&self, job: &SyncJob, _abort: &AtomicBool) -> SyncRun {
        self.jobs.lock().unwrap().push(job.clone());
        let step = self.steps.lock().unwrap().pop_front();
        match step {
            Some(Step { run, hold }) => {
                if let Some(hold) = hold {
                    let _ = hold.recv();
                }
                run
            }
            None => SyncRun {
                outcome: SyncOutcome::Done,
                quiet: true,
            },
        }
    }
}

fn failed(kind: SyncFailureKind, message: &str) -> SyncOutcome {
    SyncOutcome::Failed {
        kind,
        message: message.to_owned(),
    }
}

fn counts(ahead: u32, behind: u32) -> SyncInfo {
    SyncInfo {
        branch: Some("main".to_owned()),
        upstream: Some("origin/main".to_owned()),
        upstream_present: true,
        foreign_upstream: None,
        ahead,
        behind,
        sync_remote: Some("origin".to_owned()),
        remote_count: 1,
    }
}

fn facts(counts: Option<SyncInfo>) -> TabFacts {
    TabFacts {
        known_worktree: true,
        supports_sync: true,
        counts,
    }
}

/// Wait for `condition`, which a worker thread makes true.
#[track_caller]
fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A coordinator on a fake clock over a scripted executor.
struct Rig {
    clock: Arc<FakeClock>,
    coordinator: SyncCoordinator,
    exec: Arc<Scripted>,
    started: Instant,
}

impl Rig {
    fn new() -> Self {
        Self::with_store(SyncStore::in_memory())
    }

    fn with_store(store: SyncStore) -> Self {
        let clock = FakeClock::new();
        Self {
            started: clock.now(),
            coordinator: SyncCoordinator::new(
                clock.clone(),
                AppWake::new(),
                store,
                SyncTiming::default(),
            ),
            clock,
            exec: Arc::new(Scripted::default()),
        }
    }

    /// A shown tab on `repo` whose first status read succeeded.
    fn tab(&self, root: &str, repo: &str) -> TabSync {
        let tab = TabSync::join(&self.coordinator, self.exec.clone());
        let id = tab.id();
        self.coordinator
            .set_place(id, Some((RepoKey::local(repo), PathBuf::from(root))));
        self.coordinator.set_visible(id, true);
        self.coordinator.status_read(id, facts(Some(counts(0, 0))));
        tab
    }

    /// Wait until no operation runs.
    fn idle(&self) {
        wait_until("the operations to end", || !self.coordinator.is_running());
    }

    /// Wait for `count` jobs to have reached the executor.
    fn jobs(&self, count: usize) {
        wait_until("the jobs to start", || self.exec.jobs().len() >= count);
    }

    /// Time since the rig was built, for deadline checks.
    fn at(&self, from_start: Duration) -> Instant {
        self.started + from_start
    }
}

/// A rig whose repository `repo` has automatic fetch on, a shown tab that
/// read its status, and no fetch started yet.
fn rig_with_automatic_fetch() -> (Rig, TabSync) {
    let rig = Rig::new();
    let tab = rig.tab("/work", "repo");
    tab.choose(AutoFetch::On);
    (rig, tab)
}

fn events_of(tab: &TabSync) -> Vec<SyncEvent> {
    tab.take_events()
}

// ---- Git sync operations: concurrency, counts -------------------------------

#[test]
fn one_write_at_a_time_across_tabs() {
    let rig = Rig::new();
    let first = rig.tab("/work", "repo");
    let second = rig.tab("/work/sub", "repo");
    first.choose(AutoFetch::On);
    let fetch = rig.exec.hold(SyncOutcome::Done);
    assert!(rig.coordinator.tick(), "the automatic fetch starts");
    rig.jobs(1);
    // The fetch joins the running one; one write per tab.
    assert_eq!(
        first.request(SyncOp::Fetch, SyncOrigin::Manual),
        RequestResult::Joined
    );
    assert_eq!(rig.exec.jobs().len(), 1, "no second fetch");
    assert_eq!(
        first.request(SyncOp::Push, SyncOrigin::Manual),
        RequestResult::Busy
    );
    // Another tab's push waits for the automatic fetch and shows running.
    let push = rig.exec.hold(SyncOutcome::Done);
    assert_eq!(
        second.request(SyncOp::Push, SyncOrigin::Manual),
        RequestResult::Waiting
    );
    assert_eq!(
        second.state().running,
        Some(RunningOp {
            op: SyncOp::Push,
            waiting: true
        })
    );
    // No branch write or discard may start in either tab meanwhile.
    assert!(first.blocks_writes() && second.blocks_writes());
    fetch.release();
    rig.jobs(2);
    assert_eq!(rig.exec.ops(), vec![SyncOp::Fetch, SyncOp::Push]);
    assert_eq!(
        rig.exec.jobs()[1].kill_after,
        None,
        "a manual push has no deadline"
    );
    assert!(
        first.blocks_writes() && second.blocks_writes(),
        "the push runs"
    );
    assert_eq!(
        second.state().running.map(|running| running.waiting),
        Some(false)
    );
    push.release();
    rig.idle();
    assert!(!first.blocks_writes() && !second.blocks_writes());
    assert_eq!(
        second.state().last_result,
        Some((SyncOp::Push, SyncOutcome::Done))
    );
}

#[test]
fn a_running_git_write_holds_sync_back_in_every_tab() {
    let rig = Rig::new();
    let first = rig.tab("/work", "repo");
    let second = rig.tab("/work", "repo");
    rig.coordinator.set_writing(second.id(), true);
    assert_eq!(
        first.request(SyncOp::Fetch, SyncOrigin::Manual),
        RequestResult::Busy
    );
    assert_eq!(
        second.request(SyncOp::Fetch, SyncOrigin::Manual),
        RequestResult::Busy
    );
    rig.coordinator.set_writing(second.id(), false);
    assert_eq!(
        first.request(SyncOp::Fetch, SyncOrigin::Manual),
        RequestResult::Started
    );
    rig.idle();
    // Another repository is not held back.
    let other = rig.tab("/other", "other-repo");
    rig.coordinator.set_writing(first.id(), true);
    assert_eq!(
        other.request(SyncOp::Fetch, SyncOrigin::Manual),
        RequestResult::Started
    );
}

#[test]
fn a_manual_fetch_is_not_joined_by_a_pull_and_a_manual_fetch_blocks_the_rest() {
    let rig = Rig::new();
    let first = rig.tab("/work", "repo");
    let second = rig.tab("/work", "repo");
    let release = rig.exec.hold(SyncOutcome::Done);
    assert_eq!(
        first.request(SyncOp::Fetch, SyncOrigin::Manual),
        RequestResult::Started
    );
    rig.jobs(1);
    // The pull control is disabled during a manual fetch: nothing waits.
    assert_eq!(
        second.request(SyncOp::Pull, SyncOrigin::Manual),
        RequestResult::Busy
    );
    assert_eq!(
        second.request(SyncOp::Fetch, SyncOrigin::Manual),
        RequestResult::Joined
    );
    assert!(first.shows_busy() && second.shows_busy());
    release.release();
    rig.idle();
    for tab in [&first, &second] {
        assert_eq!(
            tab.state().last_result,
            Some((SyncOp::Fetch, SyncOutcome::Done))
        );
    }
}

#[test]
fn an_automatic_fetch_alone_changes_nothing_shown() {
    let (rig, tab) = rig_with_automatic_fetch();
    let release = rig.exec.hold(SyncOutcome::Done);
    assert!(rig.coordinator.tick());
    rig.jobs(1);
    assert!(!tab.shows_busy(), "controls keep their look");
    assert!(tab.blocks_writes(), "yet a branch write may not start");
    assert!(tab.state().automatic_running);
    assert_eq!(tab.state().running, None);
    release.release();
    rig.idle();
}

#[test]
fn the_counts_a_tab_reports_follow_every_read_and_a_failed_read_hides_them() {
    let rig = Rig::new();
    let tab = rig.tab("/work", "repo");
    assert_eq!(tab.state().counts, Some(counts(0, 0)));
    rig.coordinator
        .status_read(tab.id(), facts(Some(counts(2, 0))));
    assert_eq!(tab.state().counts, Some(counts(2, 0)));
    // The count read fails: no counts, so no carets, no texts, and nothing
    // that depends on the branch.
    rig.coordinator.status_read(tab.id(), facts(None));
    assert_eq!(tab.state().counts, None);
    assert!(!tab.state().can_automatic);
    // The next successful read restores them.
    rig.coordinator
        .status_read(tab.id(), facts(Some(counts(2, 1))));
    assert_eq!(tab.state().counts, Some(counts(2, 1)));
    assert!(tab.state().can_automatic);
}

#[test]
fn every_end_tells_every_tab_to_read_again_and_names_who_asked() {
    let rig = Rig::new();
    let asking = rig.tab("/work", "repo");
    let watching = rig.tab("/work", "repo");
    asking.take_events();
    watching.take_events();
    rig.exec.then(failed(SyncFailureKind::Network, "no route"));
    assert_eq!(
        asking.request(SyncOp::Fetch, SyncOrigin::Manual),
        RequestResult::Started
    );
    rig.idle();
    let ended = |events: Vec<SyncEvent>| {
        events.into_iter().find_map(|event| match event {
            SyncEvent::SyncEnded {
                own,
                quiet,
                outcome,
                ..
            } => Some((own, quiet, outcome)),
            _ => None,
        })
    };
    let failure = failed(SyncFailureKind::Network, "no route");
    assert_eq!(
        ended(asking.take_events()),
        Some((true, false, failure.clone()))
    );
    assert_eq!(
        ended(watching.take_events()),
        Some((false, false, failure.clone()))
    );
    assert_eq!(asking.state().last_result, Some((SyncOp::Fetch, failure)));
    assert_eq!(
        watching.state().last_result,
        None,
        "its notice is the asking tab's"
    );
}

#[test]
fn a_tab_closed_during_its_operation_leaves_it_running() {
    let rig = Rig::new();
    let closing = rig.tab("/work", "repo");
    let staying = rig.tab("/work", "repo");
    let release = rig.exec.hold(SyncOutcome::Done);
    closing.request(SyncOp::Push, SyncOrigin::Manual);
    rig.jobs(1);
    drop(closing);
    assert!(
        rig.coordinator.is_running(),
        "closing the tab does not stop it"
    );
    assert_eq!(
        staying.request(SyncOp::Fetch, SyncOrigin::Manual),
        RequestResult::Busy
    );
    release.release();
    rig.idle();
    assert_eq!(
        staying.request(SyncOp::Fetch, SyncOrigin::Manual),
        RequestResult::Started
    );
    rig.idle();
}

// ---- Automatic fetch bound (local part) --------------------------------------

#[test]
fn an_automatic_fetch_carries_the_bound_and_a_manual_one_none() {
    let (rig, tab) = rig_with_automatic_fetch();
    assert_eq!(SyncTiming::default().bound, Duration::from_secs(120));
    rig.exec
        .then(failed(SyncFailureKind::Network, "stopped after 120 s"));
    assert!(rig.coordinator.tick());
    rig.idle();
    rig.exec.then(SyncOutcome::Done);
    assert_eq!(
        tab.request(SyncOp::Fetch, SyncOrigin::Manual),
        RequestResult::Started
    );
    rig.idle();
    let jobs = rig.exec.jobs();
    assert_eq!(jobs[0].kill_after, Some(Duration::from_secs(120)));
    assert_eq!(jobs[1].kill_after, None);
    // Killed at the bound it is an automatic failure: it backs off, silently.
    assert!(events_of(&tab)
        .iter()
        .all(|event| !matches!(event, SyncEvent::QuestionRaised)));
}

// ---- Off until the user turns it on -----------------------------------------

#[test]
fn off_until_the_user_turns_it_on() {
    let directory = tempfile::tempdir().unwrap();
    let rig = Rig::with_store(SyncStore::in_directory(directory.path().join("data")));
    let tab = rig.tab("/work", "repo");
    assert_eq!(tab.state().choice, AutoFetch::Unchosen);
    // Thirty minutes pass: no git process contacts the remote.
    for _ in 0..6 {
        rig.clock.advance(5 * MINUTE);
        assert!(!rig.coordinator.tick());
    }
    assert_eq!(
        rig.coordinator.next_deadline(),
        None,
        "no deadline, so no wake"
    );
    assert!(rig.exec.jobs().is_empty());
    // A failing manual fetch asks nothing.
    rig.exec.then(failed(SyncFailureKind::Network, "no route"));
    tab.request(SyncOp::Fetch, SyncOrigin::Manual);
    rig.idle();
    assert!(!tab.state().question);
    // A diverged pull does not count as a success.
    rig.exec.then(failed(SyncFailureKind::Diverged, "diverged"));
    tab.request(SyncOp::Pull, SyncOrigin::Manual);
    rig.idle();
    assert!(!tab.state().question);
    // A refusal does not either.
    rig.exec.then(SyncOutcome::Refused(SyncRefusal::NoUpstream));
    tab.request(SyncOp::Pull, SyncOrigin::Manual);
    rig.idle();
    assert!(!tab.state().question);
    // A successful pull does; closing the question chooses nothing.
    tab.take_events();
    rig.exec.then(SyncOutcome::Done);
    tab.request(SyncOp::Pull, SyncOrigin::Manual);
    rig.idle();
    assert!(tab.state().question);
    assert!(tab.take_events().contains(&SyncEvent::QuestionRaised));
    tab.dismiss_question();
    assert!(!tab.state().question);
    assert!(tab.take_events().contains(&SyncEvent::QuestionRemoved));
    assert_eq!(tab.state().choice, AutoFetch::Unchosen);
    // It is asked again after the next successful manual sync.
    rig.exec.then(SyncOutcome::Done);
    tab.request(SyncOp::Fetch, SyncOrigin::Manual);
    rig.idle();
    assert!(tab.state().question);
    tab.choose(AutoFetch::On);
    assert!(!tab.state().question);
    assert_eq!(tab.state().choice, AutoFetch::On);
    // Every 5 minutes after the end of the last fetch.
    let before = rig.exec.jobs().len();
    rig.clock.advance(5 * MINUTE);
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(rig.exec.jobs().len(), before + 1);
    assert_eq!(
        rig.exec.jobs()[before].kill_after,
        Some(Duration::from_secs(120))
    );
    drop(tab);
    // After a restart the choice is remembered and the fetch runs at once,
    // without being asked again.
    let restarted = Rig::with_store(SyncStore::in_directory(directory.path().join("data")));
    let tab = restarted.tab("/work", "repo");
    assert_eq!(tab.state().choice, AutoFetch::On);
    assert!(restarted.coordinator.tick());
    restarted.idle();
    assert_eq!(restarted.exec.jobs().len(), 1);
    assert!(!tab.state().question);
}

#[test]
fn a_question_is_removed_by_the_next_sync_and_by_a_root_change() {
    let rig = Rig::new();
    let tab = rig.tab("/work", "repo");
    rig.exec.then(SyncOutcome::Done);
    tab.request(SyncOp::Push, SyncOrigin::Manual);
    rig.idle();
    assert!(tab.state().question);
    // The next sync that starts removes it, whatever its result.
    let release = rig.exec.hold(failed(SyncFailureKind::Rejected, "rejected"));
    tab.take_events();
    tab.request(SyncOp::Push, SyncOrigin::Manual);
    rig.jobs(2);
    assert!(!tab.state().question);
    assert!(tab.take_events().contains(&SyncEvent::QuestionRemoved));
    release.release();
    rig.idle();
    assert!(!tab.state().question, "a failure shows its notice instead");
    // A success asks again; a root change removes the question.
    rig.exec.then(SyncOutcome::Done);
    tab.request(SyncOp::Fetch, SyncOrigin::Manual);
    rig.idle();
    assert!(tab.state().question);
    rig.coordinator.root_changed(tab.id());
    assert!(!tab.state().question);
    assert_eq!(tab.state().last_result, None);
}

#[test]
fn the_question_is_raised_in_the_tab_that_ran_the_operation_only() {
    let rig = Rig::new();
    let running = rig.tab("/work", "repo");
    let other = rig.tab("/work", "repo");
    rig.exec.then(SyncOutcome::Done);
    running.request(SyncOp::Push, SyncOrigin::Manual);
    rig.idle();
    assert!(running.state().question);
    assert!(!other.state().question);
    // A choice in any tab removes every question and every tab follows it.
    rig.exec.then(SyncOutcome::Done);
    other.request(SyncOp::Fetch, SyncOrigin::Manual);
    rig.idle();
    assert!(running.state().question && other.state().question);
    other.take_events();
    running.take_events();
    running.choose(AutoFetch::Off);
    assert!(!running.state().question && !other.state().question);
    for tab in [&running, &other] {
        let events = tab.take_events();
        assert!(events.contains(&SyncEvent::QuestionRemoved) || !tab.state().question);
        assert!(events.contains(&SyncEvent::ChoiceChanged(AutoFetch::Off)));
        assert_eq!(tab.state().choice, AutoFetch::Off);
    }
}

// ---- Not now and the fetch menu ---------------------------------------------

#[test]
fn not_now_and_the_fetch_menu() {
    let directory = tempfile::tempdir().unwrap();
    let rig = Rig::with_store(SyncStore::in_directory(directory.path().join("data")));
    let tab = rig.tab("/work", "repo");
    rig.exec.then(SyncOutcome::Done);
    tab.request(SyncOp::Push, SyncOrigin::Manual);
    rig.idle();
    assert!(tab.state().question);
    tab.choose(AutoFetch::Off);
    // The question does not return, the item is unchecked, nothing runs.
    rig.exec.then(SyncOutcome::Done);
    tab.request(SyncOp::Fetch, SyncOrigin::Manual);
    rig.idle();
    assert!(!tab.state().question);
    assert_eq!(tab.state().choice, AutoFetch::Off);
    rig.clock.advance(20 * MINUTE);
    assert!(!rig.coordinator.tick());
    // Checking the item turns it on and counts as the choice.
    tab.toggle_automatic();
    assert_eq!(tab.state().choice, AutoFetch::On);
    let before = rig.exec.jobs().len();
    rig.clock.advance(5 * MINUTE);
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(rig.exec.jobs().len(), before + 1);
    // Unchecking stops it.
    tab.toggle_automatic();
    assert_eq!(tab.state().choice, AutoFetch::Off);
    rig.clock.advance(20 * MINUTE);
    assert!(!rig.coordinator.tick());
    assert_eq!(rig.exec.jobs().len(), before + 1);
    // The choice survives a restart.
    drop(tab);
    let restarted = Rig::with_store(SyncStore::in_directory(directory.path().join("data")));
    let tab = restarted.tab("/work", "repo");
    assert_eq!(tab.state().choice, AutoFetch::Off);
    // And is per repository.
    let other = restarted.tab("/other", "other-repo");
    assert_eq!(other.state().choice, AutoFetch::Unchosen);
}

#[test]
fn the_choice_is_kept_per_authority_and_common_directory() {
    let directory = tempfile::tempdir().unwrap();
    {
        let mut store = SyncStore::in_directory(directory.path().join("data"));
        let local = RepoKey::local("/repo/.git");
        let server = RepoKey {
            authority: made_app::git_sync::SyncAuthority::Server("server-1".to_owned()),
            common_dir: PathBuf::from("/repo/.git"),
        };
        assert_eq!(store.get(&local), AutoFetch::Unchosen);
        store.set(&local, AutoFetch::On).unwrap();
        store.set(&server, AutoFetch::Off).unwrap();
        assert_eq!(store.get(&local), AutoFetch::On);
        assert_eq!(store.get(&server), AutoFetch::Off);
    }
    let store = SyncStore::in_directory(directory.path().join("data"));
    assert_eq!(store.get(&RepoKey::local("/repo/.git")), AutoFetch::On);
    assert_eq!(
        store.get(&RepoKey::local("/other/.git")),
        AutoFetch::Unchosen
    );
    let server = RepoKey {
        authority: made_app::git_sync::SyncAuthority::Server("server-1".to_owned()),
        common_dir: PathBuf::from("/repo/.git"),
    };
    assert_eq!(store.get(&server), AutoFetch::Off);
    // An unreadable store reads as no choices.
    std::fs::write(
        directory.path().join("data").join("git-sync.json"),
        b"{not json",
    )
    .unwrap();
    let broken = SyncStore::in_directory(directory.path().join("data"));
    assert_eq!(
        broken.get(&RepoKey::local("/repo/.git")),
        AutoFetch::Unchosen
    );
    assert!(broken.diagnostic.is_some());
}

#[test]
fn the_item_is_disabled_where_automatic_fetch_cannot_run() {
    let rig = Rig::new();
    let tab = rig.tab("/work", "repo");
    assert!(tab.state().can_automatic);
    for mutate in [
        |info: &mut SyncInfo| info.sync_remote = None,
        |info: &mut SyncInfo| info.foreign_upstream = Some("https://example.invalid/x".to_owned()),
        |info: &mut SyncInfo| info.branch = None,
    ] {
        let mut info = counts(0, 0);
        mutate(&mut info);
        rig.coordinator.status_read(tab.id(), facts(Some(info)));
        assert!(!tab.state().can_automatic);
    }
    let mut unsupported = facts(Some(counts(0, 0)));
    unsupported.supports_sync = false;
    rig.coordinator.status_read(tab.id(), unsupported);
    assert!(!tab.state().can_automatic);
    // The check state stays whatever it is.
    tab.choose(AutoFetch::On);
    assert_eq!(tab.state().choice, AutoFetch::On);
}

#[test]
fn turning_it_off_lets_a_running_automatic_fetch_end() {
    let (rig, tab) = rig_with_automatic_fetch();
    let release = rig.exec.hold(SyncOutcome::Done);
    assert!(rig.coordinator.tick());
    rig.jobs(1);
    tab.choose(AutoFetch::Off);
    assert!(tab.state().automatic_running, "it is not stopped");
    release.release();
    rig.idle();
    assert_eq!(tab.state().last_fetched_ago, Some(Duration::ZERO));
    rig.clock.advance(30 * MINUTE);
    assert!(!rig.coordinator.tick(), "no other starts");
    assert_eq!(rig.exec.jobs().len(), 1);
}

#[test]
fn turning_it_on_ends_a_stop_and_schedules_five_minutes_after_the_last_fetch() {
    let (rig, tab) = rig_with_automatic_fetch();
    rig.exec
        .then(failed(SyncFailureKind::Credential, "Authentication failed"));
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(tab.state().stopped, Some(StopReason::Credentials));
    rig.clock.advance(MINUTE);
    // Turning it on from the menu ends the stop; the last fetch ended a
    // minute ago, so the next one is due in four.
    tab.choose(AutoFetch::On);
    assert_eq!(tab.state().stopped, None);
    assert_eq!(
        rig.coordinator.next_deadline(),
        Some(rig.at(5 * MINUTE)),
        "5 minutes after the end of the last fetch"
    );
    // With no fetch in the session it is due at once.
    let fresh = Rig::new();
    let other = fresh.tab("/work", "repo");
    other.choose(AutoFetch::On);
    assert!(fresh.coordinator.tick());
    fresh.idle();
}

// ---- Fetch on open, then every 5 minutes -------------------------------------

#[test]
fn fetch_on_open_then_every_five_minutes() {
    let (rig, tab) = rig_with_automatic_fetch();
    // Right after the first status read.
    let first = rig.exec.hold_quiet();
    assert!(rig.coordinator.tick());
    rig.jobs(1);
    // The fetch takes 20 s; the interval runs from its end.
    rig.clock.advance(Duration::from_secs(20));
    first.release();
    rig.idle();
    let ended = rig.at(Duration::from_secs(20));
    assert_eq!(rig.coordinator.next_deadline(), Some(ended + 5 * MINUTE));
    rig.clock.advance(5 * MINUTE - Duration::from_secs(1));
    assert!(!rig.coordinator.tick(), "not before it is due");
    assert_eq!(rig.exec.jobs().len(), 1);
    rig.clock.advance(Duration::from_secs(1));
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(rig.exec.jobs().len(), 2);
    let second_end = rig.at(Duration::from_secs(20) + 5 * MINUTE);
    assert_eq!(
        rig.coordinator.next_deadline(),
        Some(second_end + 5 * MINUTE)
    );
    rig.clock.advance(5 * MINUTE);
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(rig.exec.jobs().len(), 3);
    assert!(rig.exec.jobs().iter().all(|job| job.op == SyncOp::Fetch));
    // A quiet automatic fetch tells nothing to re-read and notices nothing.
    let events = events_of(&tab);
    assert!(events.iter().all(|event| !matches!(
        event,
        SyncEvent::SyncEnded { quiet: false, .. } | SyncEvent::QuestionRaised
    )));
    assert_eq!(tab.state().last_result, None);
}

#[test]
fn a_manual_fetch_moves_the_next_automatic_one() {
    let (rig, tab) = rig_with_automatic_fetch();
    assert!(rig.coordinator.tick());
    rig.idle();
    rig.clock.advance(4 * MINUTE);
    tab.request(SyncOp::Fetch, SyncOrigin::Manual);
    rig.idle();
    // Measured from the end of the manual one.
    rig.clock.advance(4 * MINUTE);
    assert!(!rig.coordinator.tick());
    rig.clock.advance(MINUTE);
    assert!(rig.coordinator.tick());
    rig.idle();
}

#[test]
fn the_first_read_after_a_root_change_fetches_again() {
    let (rig, tab) = rig_with_automatic_fetch();
    assert!(rig.coordinator.tick());
    rig.idle();
    rig.clock.advance(MINUTE);
    assert!(!rig.coordinator.tick());
    rig.coordinator.root_changed(tab.id());
    rig.coordinator.set_place(
        tab.id(),
        Some((RepoKey::local("repo"), PathBuf::from("/work/sub"))),
    );
    assert!(!rig.coordinator.tick(), "not before the first status read");
    rig.coordinator
        .status_read(tab.id(), facts(Some(counts(0, 0))));
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(rig.exec.jobs().len(), 2);
}

// ---- No fetch while unfocused or hidden --------------------------------------

#[test]
fn no_fetch_while_unfocused_or_hidden() {
    let (rig, tab) = rig_with_automatic_fetch();
    assert!(rig.coordinator.tick());
    rig.idle();
    // The window loses focus for 20 minutes: nothing runs, no deadline asks
    // for a frame.
    rig.coordinator.set_window_focus(false);
    rig.clock.advance(20 * MINUTE);
    assert!(!rig.coordinator.tick());
    assert_eq!(rig.coordinator.next_deadline(), None);
    assert_eq!(rig.exec.jobs().len(), 1);
    // When focus returns it runs at once.
    rig.coordinator.set_window_focus(true);
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(rig.exec.jobs().len(), 2);
    // The tab is hidden behind a second tab on another repository for 7
    // minutes: it comes due and waits.
    let other = rig.tab("/other", "other-repo");
    rig.coordinator.set_visible(tab.id(), false);
    rig.clock.advance(7 * MINUTE);
    assert!(!rig.coordinator.tick());
    assert_eq!(rig.coordinator.next_deadline(), None);
    assert_eq!(rig.exec.jobs().len(), 2);
    // Showing the first tab runs it at once.
    rig.coordinator.set_visible(tab.id(), true);
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(rig.exec.jobs().len(), 3);
    drop(other);
}

#[test]
fn a_deadline_is_registered_only_while_the_fetch_could_run() {
    let (rig, tab) = rig_with_automatic_fetch();
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(rig.coordinator.next_deadline(), Some(rig.at(5 * MINUTE)));
    rig.coordinator.set_window_focus(false);
    assert_eq!(
        rig.coordinator.next_deadline(),
        None,
        "a wake would run no fetch"
    );
    rig.coordinator.set_window_focus(true);
    rig.coordinator.set_visible(tab.id(), false);
    assert_eq!(rig.coordinator.next_deadline(), None);
}

#[test]
fn it_waits_for_a_git_write_and_runs_when_it_ends_if_due() {
    let (rig, tab) = rig_with_automatic_fetch();
    rig.coordinator.set_writing(tab.id(), true);
    assert!(!rig.coordinator.tick(), "not while a write runs");
    rig.clock.advance(MINUTE);
    rig.coordinator.set_writing(tab.id(), false);
    assert!(rig.coordinator.tick(), "due when the write ended");
    rig.idle();
}

#[test]
fn it_does_not_run_where_a_fetch_is_impossible() {
    let (rig, tab) = rig_with_automatic_fetch();
    for mutate in [
        |info: &mut SyncInfo| info.sync_remote = None,
        |info: &mut SyncInfo| info.branch = None,
        |info: &mut SyncInfo| info.foreign_upstream = Some("x".to_owned()),
    ] {
        let mut info = counts(0, 0);
        mutate(&mut info);
        rig.coordinator.status_read(tab.id(), facts(Some(info)));
        assert!(!rig.coordinator.tick());
    }
    rig.coordinator.status_read(
        tab.id(),
        TabFacts {
            known_worktree: false,
            supports_sync: true,
            counts: Some(counts(0, 0)),
        },
    );
    assert!(!rig.coordinator.tick(), "not a known worktree");
    assert!(rig.exec.jobs().is_empty());
}

// ---- Backoff and stop on credentials ----------------------------------------

#[test]
fn backoff_and_stop_on_credentials() {
    let (rig, tab) = rig_with_automatic_fetch();
    // An unreachable remote: 10, 20, 30 and 30 minutes apart, no notice.
    for (index, wait) in [10, 20, 30, 30].into_iter().enumerate() {
        rig.exec
            .then(failed(SyncFailureKind::Network, "Could not resolve host"));
        assert!(rig.coordinator.tick(), "fetch {index}");
        rig.idle();
        let end = rig.clock.now();
        assert_eq!(
            rig.coordinator.next_deadline(),
            Some(end + wait * MINUTE),
            "wait {wait}"
        );
        rig.clock.advance(wait * MINUTE - Duration::from_secs(1));
        assert!(!rig.coordinator.tick());
        rig.clock.advance(Duration::from_secs(1));
    }
    assert_eq!(
        tab.state().last_result,
        None,
        "an automatic failure shows no notice"
    );
    assert!(tab.state().automatic_failure.is_some());
    // A success restores the 5-minute schedule.
    rig.exec.then(SyncOutcome::Done);
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(tab.state().automatic_failure, None);
    assert_eq!(
        rig.coordinator.next_deadline(),
        Some(rig.clock.now() + 5 * MINUTE)
    );
    // A credential failure stops it until the user does something.
    rig.clock.advance(5 * MINUTE);
    rig.exec
        .then(failed(SyncFailureKind::Credential, "Authentication failed"));
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(tab.state().stopped, Some(StopReason::Credentials));
    assert_eq!(rig.coordinator.next_deadline(), None);
    let runs = rig.exec.jobs().len();
    rig.clock.advance(120 * MINUTE);
    assert!(!rig.coordinator.tick());
    assert_eq!(rig.exec.jobs().len(), runs);
    assert!(
        tab.state().automatic_failure.is_some(),
        "the tooltip says why"
    );
    // A successful manual fetch restores the 5-minute schedule.
    tab.request(SyncOp::Fetch, SyncOrigin::Manual);
    rig.idle();
    assert_eq!(tab.state().stopped, None);
    assert_eq!(
        rig.coordinator.next_deadline(),
        Some(rig.clock.now() + 5 * MINUTE)
    );
}

#[test]
fn a_refusal_stops_it_and_a_root_change_ends_the_stop() {
    let (rig, tab) = rig_with_automatic_fetch();
    rig.exec.then(SyncOutcome::Refused(SyncRefusal::Hooks));
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(tab.state().stopped, Some(StopReason::Refused));
    rig.coordinator.root_changed(tab.id());
    assert_eq!(tab.state().stopped, None);
    // A restart (a new coordinator) starts without the stop.
    let restarted = Rig::new();
    let again = restarted.tab("/work", "repo");
    again.choose(AutoFetch::On);
    assert_eq!(again.state().stopped, None);
}

#[test]
fn a_failed_manual_operation_changes_neither_backoff_nor_stop() {
    let (rig, tab) = rig_with_automatic_fetch();
    rig.exec.then(failed(
        SyncFailureKind::Credential,
        "Permission denied (publickey)",
    ));
    tab.request(SyncOp::Fetch, SyncOrigin::Manual);
    rig.idle();
    assert_eq!(tab.state().stopped, None);
    assert!(tab.state().automatic_failure.is_none());
    assert_eq!(
        tab.state().last_result.map(|(op, _)| op),
        Some(SyncOp::Fetch)
    );
}

// ---- Shared schedule across tabs --------------------------------------------

#[test]
fn shared_schedule_across_tabs() {
    let rig = Rig::new();
    let first = rig.tab("/work", "repo");
    let second = rig.tab("/work/sub", "repo");
    first.choose(AutoFetch::On);
    assert_eq!(
        second.state().choice,
        AutoFetch::On,
        "one choice per repository"
    );
    first.take_events();
    second.take_events();
    rig.exec.push(SyncOutcome::Done, false, None);
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(rig.exec.jobs().len(), 1, "one fetch for both tabs");
    for tab in [&first, &second] {
        let ended = tab.take_events().into_iter().any(|event| {
            matches!(
                event,
                SyncEvent::SyncEnded {
                    own: false,
                    quiet: false,
                    ..
                }
            )
        });
        assert!(ended, "both strips and icons update from it");
    }
    // The tab that opens later does not fetch again at once.
    let third = rig.tab("/work/other", "repo");
    assert!(!rig.coordinator.tick());
    assert_eq!(third.state().choice, AutoFetch::On);
    // Another repository has its own schedule.
    let other = rig.tab("/elsewhere", "other-repo");
    other.choose(AutoFetch::On);
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(rig.exec.jobs().len(), 2);
}

// ---- SSH tabs: the same coordinator through the remote executor -------------

/// What the server end of a remote tab does for one request.
enum Served {
    /// The operation ended with `run`.
    Ends(SyncRun),
    /// The operation runs until released, then ends with `run`.
    Held(Receiver<()>, SyncRun),
    /// The connection is lost under it, as the tab sees it.
    Lost,
    /// The tab is gone before the operation ended.
    Vanishes,
}

/// What a remote tab sent to its server.
type Sent = Arc<Mutex<Vec<(SyncOp, Option<Duration>)>>>;

/// The part of an SSH tab that owns the connection, played by a thread: it
/// takes what the coordinator's worker posts, "sends" it, and delivers the
/// scripted end, as the tab's workbench does.
struct Server {
    sent: Sent,
    script: Arc<Mutex<VecDeque<Served>>>,
    stop: Arc<AtomicBool>,
    pump: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start(tab: made_app::git_sync::RemoteSyncTab) -> Self {
        let sent: Sent = Arc::default();
        let script: Arc<Mutex<VecDeque<Served>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let pump = std::thread::spawn({
            let (sent, script, stop) = (sent.clone(), script.clone(), stop.clone());
            move || {
                while !stop.load(Ordering::SeqCst) {
                    if let Some(request) = tab.take_request() {
                        sent.lock()
                            .unwrap()
                            .push((request.op.clone(), request.bound));
                        let step = script.lock().unwrap().pop_front();
                        let automatic = request.bound.is_some();
                        match step {
                            Some(Served::Ends(run)) => tab.deliver(run),
                            Some(Served::Held(hold, run)) => {
                                let _ = hold.recv();
                                tab.deliver(run);
                            }
                            Some(Served::Lost) => {
                                tab.deliver(SyncRun::connection_lost(&request.op, automatic));
                            }
                            Some(Served::Vanishes) => break,
                            None => tab.deliver(SyncRun {
                                outcome: SyncOutcome::Done,
                                quiet: true,
                            }),
                        }
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                // The tab goes with its thread: what waits is told.
                drop(tab);
            }
        });
        Self {
            sent,
            script,
            stop,
            pump: Some(pump),
        }
    }

    fn then(&self, step: Served) {
        self.script.lock().unwrap().push_back(step);
    }

    fn sent(&self) -> Vec<(SyncOp, Option<Duration>)> {
        self.sent.lock().unwrap().clone()
    }

    /// The connection owner is gone (the tab closed).
    fn close(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(pump) = self.pump.take() {
            pump.join().unwrap();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.close();
    }
}

/// An SSH tab of the saved server `server` on the repository at `common_dir`.
struct RemoteTabRig {
    sync: TabSync,
    server: Server,
}

impl Rig {
    fn remote_tab(&self, server: &str, common_dir: &str) -> RemoteTabRig {
        self.remote_tab_with(server, common_dir, true)
    }

    fn remote_tab_with(&self, server: &str, common_dir: &str, supported: bool) -> RemoteTabRig {
        let link = made_app::git_sync::RemoteSyncTab::new(AppWake::new());
        let sync = TabSync::join(&self.coordinator, link.executor());
        let id = sync.id();
        self.coordinator.set_place(
            id,
            Some((
                RepoKey {
                    authority: made_app::git_sync::SyncAuthority::Server(server.to_owned()),
                    common_dir: PathBuf::from(common_dir),
                },
                PathBuf::from("/home/dev/work"),
            )),
        );
        self.coordinator.set_visible(id, true);
        self.coordinator.status_read(
            id,
            TabFacts {
                known_worktree: true,
                supports_sync: supported,
                counts: supported.then(|| counts(0, 0)),
            },
        );
        RemoteTabRig {
            sync,
            server: Server::start(link),
        }
    }

    /// Wait for `count` requests to have reached the server.
    fn sent(&self, tab: &RemoteTabRig, count: usize) {
        wait_until("the requests to be sent", || {
            tab.server.sent().len() >= count
        });
    }
}

#[test]
fn a_remote_tab_runs_through_the_coordinator_and_only_an_automatic_fetch_carries_the_bound() {
    let rig = Rig::new();
    let tab = rig.remote_tab("server-1", "/home/dev/work/.git");
    tab.sync.choose(AutoFetch::On);
    // The scheduler asks for the fetch; the client sends it with the bound.
    assert!(rig.coordinator.tick());
    rig.sent(&tab, 1);
    rig.idle();
    assert_eq!(
        tab.server.sent(),
        vec![(
            SyncOp::Fetch,
            Some(made_app::git_sync::AUTOMATIC_FETCH_BOUND)
        )]
    );
    // The strip's operations are manual: no bound, and each runs on the server.
    for (op, expected) in [
        (SyncOp::Fetch, SyncOp::Fetch),
        (SyncOp::Pull, SyncOp::Pull),
        (SyncOp::Push, SyncOp::Push),
        (
            SyncOp::Publish {
                remote: "origin".to_owned(),
            },
            SyncOp::Publish {
                remote: "origin".to_owned(),
            },
        ),
    ] {
        tab.server.then(Served::Ends(SyncRun {
            outcome: SyncOutcome::Done,
            quiet: false,
        }));
        let before = tab.server.sent().len();
        assert_eq!(
            tab.sync.request(op, SyncOrigin::Manual),
            RequestResult::Started
        );
        rig.sent(&tab, before + 1);
        rig.idle();
        assert_eq!(
            tab.server.sent().last(),
            Some(&(expected, None)),
            "a manual operation has no deadline"
        );
        assert_eq!(
            tab.sync.state().last_result.map(|(_, outcome)| outcome),
            Some(SyncOutcome::Done)
        );
    }
}

#[test]
fn an_automatic_fetch_of_a_remote_tab_is_off_until_turned_on_then_at_once_then_every_five_minutes()
{
    let rig = Rig::new();
    let tab = rig.remote_tab("server-1", "/home/dev/work/.git");
    // Off until the user turns it on: nothing runs, whatever the time.
    rig.clock.advance(60 * MINUTE);
    assert!(!rig.coordinator.tick());
    assert_eq!(rig.coordinator.next_deadline(), None);
    assert!(tab.server.sent().is_empty());
    // A diverged pull does not raise the question.
    tab.server.then(Served::Ends(SyncRun {
        outcome: SyncOutcome::Refused(SyncRefusal::NoUpstream),
        quiet: false,
    }));
    tab.sync.request(SyncOp::Pull, SyncOrigin::Manual);
    rig.idle();
    assert!(!tab.sync.state().question);
    // On: the fetch comes at once, then 5 minutes after it ends.
    tab.sync.choose(AutoFetch::On);
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(tab.server.sent().len(), 2);
    let ended = rig.clock.now();
    assert_eq!(rig.coordinator.next_deadline(), Some(ended + 5 * MINUTE));
    rig.clock.advance(5 * MINUTE - Duration::from_secs(1));
    assert!(!rig.coordinator.tick());
    rig.clock.advance(Duration::from_secs(1));
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(tab.server.sent().len(), 3);
}

#[test]
fn a_remote_automatic_fetch_waits_while_unfocused_or_hidden_and_runs_when_shown() {
    let rig = Rig::new();
    let tab = rig.remote_tab("server-1", "/home/dev/work/.git");
    tab.sync.choose(AutoFetch::On);
    assert!(rig.coordinator.tick());
    rig.idle();
    rig.coordinator.set_window_focus(false);
    rig.clock.advance(20 * MINUTE);
    assert!(!rig.coordinator.tick());
    assert_eq!(rig.coordinator.next_deadline(), None);
    assert_eq!(tab.server.sent().len(), 1);
    rig.coordinator.set_window_focus(true);
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(tab.server.sent().len(), 2);
    rig.coordinator.set_visible(tab.sync.id(), false);
    rig.clock.advance(7 * MINUTE);
    assert!(!rig.coordinator.tick());
    assert_eq!(rig.coordinator.next_deadline(), None);
    rig.coordinator.set_visible(tab.sync.id(), true);
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(tab.server.sent().len(), 3);
}

#[test]
fn a_remote_automatic_fetch_backs_off_and_stops_on_credentials() {
    let rig = Rig::new();
    let tab = rig.remote_tab("server-1", "/home/dev/work/.git");
    tab.sync.choose(AutoFetch::On);
    for (index, wait) in [10, 20, 30, 30].into_iter().enumerate() {
        tab.server.then(Served::Ends(SyncRun {
            outcome: failed(SyncFailureKind::Network, "Could not resolve host"),
            quiet: false,
        }));
        assert!(rig.coordinator.tick(), "fetch {index}");
        rig.idle();
        assert_eq!(
            rig.coordinator.next_deadline(),
            Some(rig.clock.now() + wait * MINUTE),
            "wait {wait}"
        );
        rig.clock.advance(wait * MINUTE - Duration::from_secs(1));
        assert!(!rig.coordinator.tick());
        rig.clock.advance(Duration::from_secs(1));
    }
    tab.server.then(Served::Ends(SyncRun {
        outcome: failed(
            SyncFailureKind::Credential,
            "Permission denied (publickey).",
        ),
        quiet: false,
    }));
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(tab.sync.state().stopped, Some(StopReason::Credentials));
    assert_eq!(rig.coordinator.next_deadline(), None);
    let runs = tab.server.sent().len();
    rig.clock.advance(120 * MINUTE);
    assert!(!rig.coordinator.tick());
    assert_eq!(tab.server.sent().len(), runs);
    // A successful manual fetch ends the stop.
    tab.sync.request(SyncOp::Fetch, SyncOrigin::Manual);
    rig.idle();
    assert_eq!(tab.sync.state().stopped, None);
}

#[test]
fn tabs_of_one_server_share_a_schedule_and_another_server_or_this_machine_does_not() {
    let rig = Rig::new();
    let first = rig.remote_tab("server-1", "/srv/repo/.git");
    let second = rig.remote_tab("server-1", "/srv/repo/.git");
    first.sync.choose(AutoFetch::On);
    assert_eq!(
        second.sync.state().choice,
        AutoFetch::On,
        "one choice per repository of the server"
    );
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(
        first.server.sent().len() + second.server.sent().len(),
        1,
        "one fetch for both tabs"
    );
    // The same path on another server, and on this machine, is another
    // repository with its own choice.
    let other_server = rig.remote_tab("server-2", "/srv/repo/.git");
    let local = rig.tab("/srv/repo", "/srv/repo/.git");
    assert_eq!(other_server.sync.state().choice, AutoFetch::Unchosen);
    assert_eq!(local.state().choice, AutoFetch::Unchosen);
    other_server.sync.choose(AutoFetch::On);
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(other_server.server.sent().len(), 1);
    assert_eq!(local.state().choice, AutoFetch::Unchosen);
}

#[test]
fn the_choice_of_a_server_is_kept_across_restarts_and_belongs_to_that_server() {
    let directory = tempfile::tempdir().unwrap();
    let key = |server: &str| RepoKey {
        authority: made_app::git_sync::SyncAuthority::Server(server.to_owned()),
        common_dir: PathBuf::from("/srv/repo/.git"),
    };
    {
        let mut store = SyncStore::in_directory(directory.path().join("data"));
        store.set(&key("server-1"), AutoFetch::On).unwrap();
        store.set(&key("server-2"), AutoFetch::Off).unwrap();
    }
    let store = SyncStore::in_directory(directory.path().join("data"));
    assert_eq!(store.get(&key("server-1")), AutoFetch::On);
    assert_eq!(store.get(&key("server-2")), AutoFetch::Off);
    assert_eq!(store.get(&key("server-3")), AutoFetch::Unchosen);
    assert_eq!(
        store.get(&RepoKey::local("/srv/repo/.git")),
        AutoFetch::Unchosen
    );
    // A restarted app: the tab of server-1 starts with automatic fetch on and
    // fetches at once after its first status read.
    let rig = Rig::with_store(store);
    let tab = rig.remote_tab("server-1", "/srv/repo/.git");
    assert_eq!(tab.sync.state().choice, AutoFetch::On);
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(tab.server.sent().len(), 1);
}

#[test]
fn an_automatic_fetch_lost_with_its_connection_is_a_failure_and_not_retried_before_it_is_due() {
    let rig = Rig::new();
    let tab = rig.remote_tab("server-1", "/home/dev/work/.git");
    tab.sync.choose(AutoFetch::On);
    tab.server.then(Served::Lost);
    assert!(rig.coordinator.tick());
    rig.idle();
    let state = tab.sync.state();
    assert!(
        state.automatic_failure.is_some(),
        "it counts as an automatic failure"
    );
    assert_eq!(state.stopped, None, "a lost connection is not a stop");
    assert_eq!(state.last_result, None, "no notice for an automatic one");
    // Not retried before its next due time: the first backoff step.
    assert_eq!(
        rig.coordinator.next_deadline(),
        Some(rig.clock.now() + 10 * MINUTE)
    );
    rig.clock.advance(10 * MINUTE - Duration::from_secs(1));
    assert!(!rig.coordinator.tick());
    assert_eq!(tab.server.sent().len(), 1);
    rig.clock.advance(Duration::from_secs(1));
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(tab.server.sent().len(), 2);
}

#[test]
fn a_manual_operation_lost_with_its_connection_is_unknown_and_nothing_is_retried() {
    let rig = Rig::new();
    let tab = rig.remote_tab("server-1", "/home/dev/work/.git");
    tab.server.then(Served::Lost);
    assert_eq!(
        tab.sync.request(SyncOp::Push, SyncOrigin::Manual),
        RequestResult::Started
    );
    rig.idle();
    let Some((SyncOp::Push, SyncOutcome::Failed { message, .. })) = tab.sync.state().last_result
    else {
        panic!("the push ended with a failure notice");
    };
    assert!(
        message.contains("unknown whether the push finished"),
        "{message}"
    );
    assert!(!message.contains("git "), "no program is named: {message}");
    // Time passes, the connection comes back: nothing is sent again.
    rig.clock.advance(60 * MINUTE);
    assert!(!rig.coordinator.tick());
    assert_eq!(tab.server.sent().len(), 1, "nothing is retried");
    // The counts read after the reconnect are what the strip shows.
    rig.coordinator
        .status_read(tab.sync.id(), facts(Some(counts(0, 0))));
    assert_eq!(tab.sync.state().counts, Some(counts(0, 0)));
}

#[test]
fn an_older_companion_runs_nothing_and_offers_no_automatic_fetch() {
    let rig = Rig::new();
    let tab = rig.remote_tab_with("server-1", "/home/dev/work/.git", false);
    let state = tab.sync.state();
    assert!(!state.supported);
    assert!(!state.can_automatic, "the menu item is disabled");
    assert_eq!(state.counts, None, "no counts, so no caret");
    // The choice cannot start anything, and nothing can be requested.
    tab.sync.choose(AutoFetch::On);
    rig.clock.advance(60 * MINUTE);
    assert!(!rig.coordinator.tick());
    assert_eq!(rig.coordinator.next_deadline(), None);
    for op in [SyncOp::Fetch, SyncOp::Pull, SyncOp::Push] {
        assert_eq!(
            tab.sync.request(op, SyncOrigin::Manual),
            RequestResult::Unavailable
        );
    }
    assert!(tab.server.sent().is_empty());
}

#[test]
fn an_operation_that_outlasts_the_rpc_bound_shows_still_running_and_its_result_comes_later() {
    let rig = Rig::new();
    let tab = rig.remote_tab("server-1", "/home/dev/work/.git");
    let (release, held) = channel();
    tab.server.then(Served::Held(
        held,
        SyncRun {
            outcome: SyncOutcome::Done,
            quiet: false,
        },
    ));
    tab.sync.request(SyncOp::Pull, SyncOrigin::Manual);
    rig.sent(&tab, 1);
    assert!(!tab.sync.state().still_running);
    // The tab says it passed the bound: neither failed nor unknown.
    rig.coordinator.set_still_running(tab.sync.id(), true);
    let state = tab.sync.state();
    assert!(state.still_running);
    assert!(state.running.is_some());
    assert_eq!(state.last_result, None);
    // Its result is delivered when it ends, and the flag goes with it.
    release.send(()).unwrap();
    rig.idle();
    let state = tab.sync.state();
    assert!(!state.still_running && state.running.is_none());
    assert_eq!(state.last_result, Some((SyncOp::Pull, SyncOutcome::Done)));
}

#[test]
fn a_closed_tab_ends_the_wait_of_its_worker_as_a_lost_connection() {
    let rig = Rig::new();
    let tab = rig.remote_tab("server-1", "/home/dev/work/.git");
    tab.server.then(Served::Vanishes);
    tab.sync.request(SyncOp::Push, SyncOrigin::Manual);
    // The tab's owner of the connection went away while the worker waited.
    rig.idle();
    let Some((SyncOp::Push, SyncOutcome::Failed { message, .. })) = tab.sync.state().last_result
    else {
        panic!("the push ended with a failure notice");
    };
    assert!(
        message.contains("unknown whether the push finished"),
        "{message}"
    );
}

// ---- Real git ---------------------------------------------------------------

/// A bare origin on disk, a working clone and a second clone to push from.
struct Fixture {
    _temp: tempfile::TempDir,
    work: PathBuf,
    other: PathBuf,
}

/// Keep Apple git's bundled credential helper out of the private home, so no
/// keychain dialog can appear on the developer's screen.
fn isolate_git_configuration() {
    let home = std::env::var_os("HOME").expect("the private home");
    std::fs::write(
        Path::new(&home).join(".gitconfig"),
        "[credential]\n\thelper =\n[user]\n\tname = Made Test\n\temail = made@example.invalid\n",
    )
    .unwrap();
}

impl Fixture {
    fn new(files: &[(&str, &[u8])]) -> Self {
        isolate_git_configuration();
        let temp = tempfile::tempdir().unwrap();
        let seed = git_repo::repo(temp.path(), files);
        let origin = temp.path().join("origin.git");
        let url = git_paths::file_url(&origin);
        git_repo::git(
            temp.path(),
            &[
                "clone",
                "-q",
                "--bare",
                &git_paths::git_path(&seed),
                &git_paths::git_path(&origin),
            ],
        );
        let clone = |name: &str| {
            git_repo::git(temp.path(), &["clone", "-q", &url, name]);
            let path = temp.path().join(name).canonicalize().unwrap();
            // The runner reads the system configuration, which turns CRLF
            // conversion on in Git for Windows.
            git_repo::git(&path, &["config", "core.autocrlf", "false"]);
            path
        };
        let work = clone("work");
        let other = clone("other");
        Self {
            _temp: temp,
            work,
            other,
        }
    }

    /// Commit `content` to `name` in the second clone and push it.
    fn push_from_other(&self, name: &str, content: &str) {
        std::fs::write(self.other.join(name), content).unwrap();
        git_repo::git(&self.other, &["add", "."]);
        git_repo::git(
            &self.other,
            &["commit", "-q", "-m", &format!("change {name}")],
        );
        git_repo::git(&self.other, &["push", "-q", "origin", "main"]);
    }
}

fn open_with_counts(app: &mut app_harness::AppHarness, work: &Path) -> made_app::WorkspaceId {
    let id = app.open_workspace(work);
    app.wait_ready(id);
    app.pump_until(|app| app.workbench(id).sync().state().counts.is_some());
    id
}

fn pump_counts(
    app: &mut app_harness::AppHarness,
    id: made_app::WorkspaceId,
    ahead: u32,
    behind: u32,
) {
    app.pump_until(|app| {
        let state = app.workbench(id).sync().state();
        state.running.is_none()
            && state
                .counts
                .is_some_and(|info| info.ahead == ahead && info.behind == behind)
    });
}

#[test]
fn fetch_updates_counts_only() {
    if app_harness::isolated("fetch_updates_counts_only") {
        return;
    }
    let fixture = Fixture::new(&[("a.txt", b"one\n")]);
    fixture.push_from_other("b.txt", "from someone else\n");
    let mut app = app_harness::AppHarness::empty(1200.0, 800.0);
    let id = open_with_counts(&mut app, &fixture.work);
    let head = git_repo::git(&fixture.work, &["rev-parse", "HEAD"]);
    let status = git_repo::git(&fixture.work, &["status", "--porcelain=v1"]);
    let index = git_repo::git(&fixture.work, &["ls-files", "-s"]);
    assert_eq!(
        app.workbench(id)
            .sync()
            .state()
            .counts
            .map(|info| info.behind),
        Some(0)
    );
    let result = app
        .workbench(id)
        .sync()
        .request(SyncOp::Fetch, SyncOrigin::Manual);
    assert_eq!(result, RequestResult::Started);
    pump_counts(&mut app, id, 0, 1);
    // The remote-tracking reference moved; nothing else did.
    let other_head = git_repo::git(&fixture.other, &["rev-parse", "HEAD"]);
    assert_eq!(
        git_repo::git(&fixture.work, &["rev-parse", "origin/main"]),
        other_head
    );
    assert_eq!(git_repo::git(&fixture.work, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git_repo::git(&fixture.work, &["status", "--porcelain=v1"]),
        status
    );
    assert_eq!(git_repo::git(&fixture.work, &["ls-files", "-s"]), index);
    assert!(!fixture.work.join("b.txt").exists());
    let state = app.workbench(id).sync().state();
    assert_eq!(state.last_result, Some((SyncOp::Fetch, SyncOutcome::Done)));
    assert!(state.question, "a first successful manual sync asks");
    assert!(state.last_fetched_ago.is_some());
}

#[test]
fn fast_forward_pull() {
    if app_harness::isolated("fast_forward_pull") {
        return;
    }
    let fixture = Fixture::new(&[("a.txt", b"one\n")]);
    for index in 2..=4 {
        fixture.push_from_other("a.txt", &format!("version {index}\n"));
    }
    git_repo::git(&fixture.work, &["fetch", "-q", "origin"]);
    let mut app = app_harness::AppHarness::empty(1200.0, 800.0);
    let id = open_with_counts(&mut app, &fixture.work);
    pump_counts(&mut app, id, 0, 3);
    // A clean file view of a file the pull changes.
    let file = fixture.work.join("a.txt");
    app.model
        .workspace_mut(id)
        .and_then(made_app::Workbench::explorer_mut)
        .unwrap()
        .open_preview(file.clone());
    app.pump_until(|app| {
        app.explorer(id)
            .preview_document()
            .is_some_and(|document| made_app::document_text(document).contains("one"))
    });
    assert_eq!(
        app.workbench(id)
            .sync()
            .request(SyncOp::Pull, SyncOrigin::Manual),
        RequestResult::Started
    );
    pump_counts(&mut app, id, 0, 0);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "version 4\n");
    assert_eq!(
        git_repo::git(&fixture.work, &["rev-parse", "HEAD"]),
        git_repo::git(&fixture.other, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        app.workbench(id).sync().state().last_result,
        Some((SyncOp::Pull, SyncOutcome::Done))
    );
    // The open clean file view follows the disk change.
    app.pump_until(|app| {
        app.explorer(id)
            .preview_document()
            .is_some_and(|document| made_app::document_text(document).contains("version 4"))
    });
}

#[test]
fn a_diverged_pull_is_refused_and_asks_nothing() {
    if app_harness::isolated("a_diverged_pull_is_refused_and_asks_nothing") {
        return;
    }
    let fixture = Fixture::new(&[("a.txt", b"one\n")]);
    fixture.push_from_other("b.txt", "theirs\n");
    std::fs::write(fixture.work.join("c.txt"), "mine\n").unwrap();
    git_repo::git(&fixture.work, &["add", "."]);
    git_repo::git(&fixture.work, &["commit", "-q", "-m", "mine"]);
    git_repo::git(&fixture.work, &["fetch", "-q", "origin"]);
    let mut app = app_harness::AppHarness::empty(1200.0, 800.0);
    let id = open_with_counts(&mut app, &fixture.work);
    pump_counts(&mut app, id, 1, 1);
    let head = git_repo::git(&fixture.work, &["rev-parse", "HEAD"]);
    app.workbench(id)
        .sync()
        .request(SyncOp::Pull, SyncOrigin::Manual);
    app.pump_until(|app| app.workbench(id).sync().state().last_result.is_some());
    let state = app.workbench(id).sync().state();
    assert!(matches!(
        state.last_result,
        Some((
            SyncOp::Pull,
            SyncOutcome::Failed {
                kind: SyncFailureKind::Diverged,
                ..
            }
        ))
    ));
    assert!(!state.question, "a diverged pull is not a success");
    assert_eq!(git_repo::git(&fixture.work, &["rev-parse", "HEAD"]), head);
    pump_counts(&mut app, id, 1, 1);
}

#[test]
fn a_write_and_a_sync_exclude_each_other_through_the_workbench() {
    if app_harness::isolated("a_write_and_a_sync_exclude_each_other_through_the_workbench") {
        return;
    }
    let fixture = Fixture::new(&[("a.txt", b"one\n")]);
    let mut app = app_harness::AppHarness::empty(1200.0, 800.0);
    let first = open_with_counts(&mut app, &fixture.work);
    let second = open_with_counts(&mut app, &fixture.work);
    // Two tabs of one repository share one coordinator.
    assert_eq!(
        app.workbench(first).sync().state().choice,
        AutoFetch::Unchosen
    );
    let sync = app.workbench(first).sync();
    assert_eq!(
        sync.request(SyncOp::Fetch, SyncOrigin::Manual),
        RequestResult::Started
    );
    let other = app.workbench(second).sync();
    assert!(
        other.blocks_writes(),
        "the second tab's branch writes wait too"
    );
    assert!(other.shows_busy());
    app.pump_until(|app| app.workbench(first).sync().state().running.is_none());
    app.pump_until(|app| !app.workbench(second).sync().blocks_writes());
    // A choice in one tab reaches the other.
    app.workbench(first).sync().choose(AutoFetch::Off);
    assert_eq!(app.workbench(second).sync().state().choice, AutoFetch::Off);
}

#[test]
fn the_automatic_bound_stops_an_automatic_fetch_and_never_a_manual_one() {
    if app_harness::isolated("the_automatic_bound_stops_an_automatic_fetch_and_never_a_manual_one")
    {
        return;
    }
    let fixture = Fixture::new(&[("a.txt", b"one\n")]);
    // A remote that accepts the connection and never answers.
    let hang = fixture.work.join(".git").join("hang.sh");
    std::fs::write(&hang, "#!/bin/sh\nexec sleep 60\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hang, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    git_repo::git(
        &fixture.work,
        &["remote", "set-url", "origin", "ssh://example.invalid/repo"],
    );
    git_repo::git(
        &fixture.work,
        // Git runs the command through its shell, which takes `/` on Windows.
        &[
            "config",
            "core.sshCommand",
            &git_paths::git_path(&hang).replace('\\', "/"),
        ],
    );
    let timing = SyncTiming {
        bound: Duration::from_secs(2),
        ..SyncTiming::default()
    };
    let mut app = app_harness::AppHarness::empty(1200.0, 800.0);
    let coordinator =
        app.model
            .set_sync_backend(Arc::new(SystemClock), SyncStore::in_memory(), timing);
    let id = open_with_counts(&mut app, &fixture.work);
    let started = Instant::now();
    app.workbench(id).sync().choose(AutoFetch::On);
    app.pump_until(|app| app.workbench(id).sync().state().automatic_failure.is_some());
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_secs(2),
        "stopped at the bound, not before: {waited:?}"
    );
    assert!(
        waited < Duration::from_secs(30),
        "stopped at the bound: {waited:?}"
    );
    // It is an automatic failure: silent, with its own backoff.
    assert_eq!(app.workbench(id).sync().state().last_result, None);
    // A manual fetch to the same remote keeps running past the bound.
    assert_eq!(
        app.workbench(id)
            .sync()
            .request(SyncOp::Fetch, SyncOrigin::Manual),
        RequestResult::Started
    );
    let manual = Instant::now();
    while manual.elapsed() < Duration::from_secs(5) {
        app.render();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        app.workbench(id).sync().state().running.is_some(),
        "never killed"
    );
    // Quitting stops it.
    coordinator.abandon_on_quit();
    wait_until("the manual fetch to be stopped by quitting", || {
        !coordinator.is_running()
    });
}

#[test]
fn the_local_executor_reads_a_quiet_automatic_fetch() {
    if app_harness::isolated("the_local_executor_reads_a_quiet_automatic_fetch") {
        return;
    }
    let fixture = Fixture::new(&[("a.txt", b"one\n")]);
    let executor = LocalSyncExecutor::from_env();
    let abort = AtomicBool::new(false);
    let job = SyncJob {
        root: fixture.work.clone(),
        op: SyncOp::Fetch,
        kill_after: Some(Duration::from_secs(120)),
    };
    // Nothing new on the remote: nothing the strip shows changes.
    let run = executor.run(&job, &abort);
    assert_eq!(run.outcome, SyncOutcome::Done);
    assert!(run.quiet);
    // A new commit moves a count: not quiet.
    fixture.push_from_other("b.txt", "new\n");
    let run = executor.run(&job, &abort);
    assert_eq!(run.outcome, SyncOutcome::Done);
    assert!(!run.quiet);
    // A manual fetch is never quiet-checked.
    let manual = SyncJob {
        kill_after: None,
        ..job
    };
    assert!(!executor.run(&manual, &abort).quiet);
    assert!(!abort.load(Ordering::SeqCst));
}

/// The client of an SSH tab makes no connection to the git remote and runs no
/// git or other program: the executor of a remote tab only hands the request
/// to the connection to the server, where the helper does the work.
#[test]
fn the_remote_executor_names_no_network_no_program_and_no_git_runner() {
    let source = include_str!("../src/git_sync.rs");
    let start = source
        .find("pub struct RemoteSyncRequest")
        .expect("the remote request");
    let end = source
        .find("/// The time source of a coordinator.")
        .expect("the end of the remote part");
    let remote = &source[start..end];
    assert!(remote.contains("impl SyncExecutor for RemoteSyncExecutor"));
    for forbidden in [
        "std::net",
        "TcpStream",
        "UdpSocket",
        "ToSocketAddrs",
        "Command",
        "process::",
        "GitRunner",
        "made_remote::git",
        "runner.sync",
        "spawn(",
    ] {
        assert!(
            !remote.contains(forbidden),
            "the remote executor must not use {forbidden}"
        );
    }
}

// ---- Contract regressions (explorer-git-sync task 5.1) -----------------------

/// The `(transport value, arguments)` of every call the wrapper logged.
fn logged_calls(log: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("PROTOCOL=[")?;
            let (value, args) = rest.split_once("] ARGS=")?;
            Some((value.to_owned(), args.to_owned()))
        })
        .collect()
}

/// Whether `args` names `verb` as one of its words.
fn names_verb(args: &str, verb: &str) -> bool {
    args.split(' ').any(|word| word == verb)
}

/// Scenario `Hardened read-only git reads` (the count read keeps the
/// no-transport value) and `Hardened git network operations` (a sync write gets
/// none). Git is run through a wrapper that logs `GIT_ALLOW_PROTOCOL` per call.
#[cfg(unix)]
#[test]
fn reads_keep_the_no_transport_value_and_a_sync_write_gets_none() {
    if app_harness::isolated("reads_keep_the_no_transport_value_and_a_sync_write_gets_none") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    isolate_git_configuration();
    let fixture = Fixture::new(&[("a.txt", b"one\n")]);
    fixture.push_from_other("b.txt", "new\n");
    let log = fixture._temp.path().join("calls.log");
    let wrapper = fixture._temp.path().join("git-wrapper.sh");
    let program = GitRunner::from_env()
        .program()
        .to_string_lossy()
        .into_owned();
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nprintf 'PROTOCOL=[%s] ARGS=%s\\n' \"$GIT_ALLOW_PROTOCOL\" \"$*\" >> '{}'\nexec '{program}' \"$@\"\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let runner = GitRunner::with_program(&wrapper);

    // The count read: every call is a read, and every call carries the value.
    assert!(runner.read_sync(&fixture.work).is_some());
    let reads = logged_calls(&log);
    assert!(!reads.is_empty());
    for (value, args) in &reads {
        assert!(
            !names_verb(args, "fetch") && !names_verb(args, "push"),
            "{args}"
        );
        assert!(
            !value.is_empty(),
            "a count read has no transport value: {args}"
        );
    }

    // A fetch, a sync write: its call carries no transport value at all.
    std::fs::remove_file(&log).unwrap();
    let control = SyncControl {
        kill_after: None,
        abort: None,
    };
    assert_eq!(
        runner.sync(&fixture.work, &SyncOp::Fetch, &control),
        SyncOutcome::Done
    );
    let calls = logged_calls(&log);
    let fetches: Vec<_> = calls
        .iter()
        .filter(|(_, args)| names_verb(args, "fetch"))
        .collect();
    assert_eq!(fetches.len(), 1, "{calls:?}");
    assert_eq!(fetches[0].0, "", "a sync write gets no transport value");
    // The sync planning reads (`config`, `symbolic-ref`) are reads, not writes,
    // and keep the value a read carries: a ruling recorded in task 5.1.
    for (value, args) in calls.iter().filter(|(_, args)| !names_verb(args, "fetch")) {
        assert!(!value.is_empty(), "a sync read keeps the value: {args}");
    }
}

/// Scenario `Writes happen only on explicit user action`, with the one
/// exception of `Automatic fetch`: nothing is written while the user does
/// nothing, and once automatic fetch is turned on the fetch writes only the
/// remote-tracking reference.
#[test]
fn nothing_is_written_until_the_user_acts_and_a_fetch_moves_only_the_remote_branch() {
    if app_harness::isolated(
        "nothing_is_written_until_the_user_acts_and_a_fetch_moves_only_the_remote_branch",
    ) {
        return;
    }
    let fixture = Fixture::new(&[("a.txt", b"one\n")]);
    fixture.push_from_other("b.txt", "from someone else\n");
    let mut app = app_harness::AppHarness::empty(1200.0, 800.0);
    let id = open_with_counts(&mut app, &fixture.work);
    let head = git_repo::git(&fixture.work, &["rev-parse", "HEAD"]);
    let status = git_repo::git(&fixture.work, &["status", "--porcelain=v1"]);
    let index = git_repo::git(&fixture.work, &["ls-files", "-s"]);
    let origin_before = git_repo::git(&fixture.work, &["rev-parse", "origin/main"]);
    let file = std::fs::read(fixture.work.join("a.txt")).unwrap();

    // Time passes and frames are drawn; the user does nothing.
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(100));
        app.settle();
    }
    assert_eq!(
        git_repo::git(&fixture.work, &["rev-parse", "origin/main"]),
        origin_before,
        "no fetch runs while automatic fetch is unchosen"
    );

    // The user turns automatic fetch on for this repository.
    app.workbench(id).sync().choose(AutoFetch::On);
    pump_counts(&mut app, id, 0, 1);

    let other_head = git_repo::git(&fixture.other, &["rev-parse", "HEAD"]);
    assert_eq!(
        git_repo::git(&fixture.work, &["rev-parse", "origin/main"]),
        other_head
    );
    assert_eq!(git_repo::git(&fixture.work, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git_repo::git(&fixture.work, &["status", "--porcelain=v1"]),
        status
    );
    assert_eq!(git_repo::git(&fixture.work, &["ls-files", "-s"]), index);
    assert_eq!(std::fs::read(fixture.work.join("a.txt")).unwrap(), file);
    assert!(!fixture.work.join("b.txt").exists());
}

/// Words of `text`, where a hyphen joins a word.
fn painted_words(text: &str) -> Vec<&str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '-'))
        .filter(|word| !word.is_empty())
        .collect()
}

/// Scenarios `No other git write is offered`, `Discard actions stay closed`
/// (its header part) and `Banned explorer actions stay absent`, and
/// `Minimal Workspace Layout` with the strip present: the git view paints no
/// stage, commit, stash, reset, tag, force, prune or revert action, no commit
/// box, no Wider, Narrower, Reload or Hide, and the strip is one action row.
#[test]
fn the_git_view_offers_only_the_branch_discard_and_sync_actions() {
    if app_harness::isolated("the_git_view_offers_only_the_branch_discard_and_sync_actions") {
        return;
    }
    let fixture = Fixture::new(&[("a.txt", b"one\n")]);
    std::fs::write(fixture.work.join("a.txt"), "changed\n").unwrap();
    std::fs::write(fixture.work.join("new.txt"), "new\n").unwrap();
    let mut app = app_harness::AppHarness::empty(1200.0, 800.0);
    let id = app.open_workspace(&fixture.work);
    app.wait_ready(id);
    app.pump_until(|app| app.workbench(id).sync().state().counts.is_some());
    let before = output_text(&app.render());
    assert!(
        !before.contains("origin/main"),
        "the strip shows only in the git view"
    );

    let toggle = app.explorer(id).ui_scope().with("source-control");
    app.click(toggle);
    app.settle();
    assert!(app.explorer(id).source_control_open());
    let text = output_text(&app.render());
    let words = painted_words(&text);
    assert!(text.contains("a.txt") && text.contains("new.txt"), "{text}");
    assert!(text.contains("origin/main"), "the strip is shown: {text}");
    for banned in [
        "Stage",
        "Commit",
        "Stash",
        "Reset",
        "Rebase",
        "Cherry-pick",
        "Tag",
        "Prune",
        "Force",
        "Clean",
        "Revert",
        "Amend",
        "Checkout",
        "Wider",
        "Narrower",
        "Reload",
        "Hide",
        "Refresh",
        "Servidores",
        "Diagnostics",
        "Message",
    ] {
        assert!(!words.contains(&banned), "{banned} is painted: {text}");
    }
}

// ---- review fix round -------------------------------------------------------

#[test]
fn a_git_write_in_another_tab_of_the_repository_holds_the_sync_controls() {
    if app_harness::isolated("a_git_write_in_another_tab_of_the_repository_holds_the_sync_controls")
    {
        return;
    }
    let rig = Rig::new();
    let first = rig.tab("/work", "repo");
    let second = rig.tab("/work", "repo");
    let other = rig.tab("/other", "other-repo");
    assert!(!first.strip_busy() && !second.strip_busy());
    rig.coordinator.set_writing(second.id(), true);
    assert!(first.strip_busy(), "the other tab writes");
    assert!(
        !second.strip_busy(),
        "a tab's own write is not another tab's"
    );
    assert!(!other.strip_busy(), "another repository is not held");
    rig.coordinator.set_writing(second.id(), false);
    assert!(!first.strip_busy());
}

#[test]
fn turning_it_off_clears_the_stop_and_its_reason() {
    if app_harness::isolated("turning_it_off_clears_the_stop_and_its_reason") {
        return;
    }
    let (rig, tab) = rig_with_automatic_fetch();
    rig.exec
        .then(failed(SyncFailureKind::Credential, "Authentication failed"));
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(tab.state().stopped, Some(StopReason::Credentials));
    assert!(tab.state().automatic_failure.is_some());
    tab.choose(AutoFetch::Off);
    let state = tab.state();
    assert_eq!(state.choice, AutoFetch::Off);
    assert_eq!(state.stopped, None, "off is shown, not stopped");
    assert_eq!(state.automatic_failure, None);
}

#[test]
fn a_failed_fetch_does_not_reset_the_last_fetched_time() {
    if app_harness::isolated("a_failed_fetch_does_not_reset_the_last_fetched_time") {
        return;
    }
    let (rig, tab) = rig_with_automatic_fetch();
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(tab.state().last_fetched_ago, Some(Duration::ZERO));
    rig.clock.advance(5 * MINUTE);
    rig.exec.then(failed(SyncFailureKind::Network, "offline"));
    assert!(rig.coordinator.tick());
    rig.idle();
    rig.clock.advance(MINUTE);
    assert_eq!(
        tab.state().last_fetched_ago,
        Some(6 * MINUTE),
        "counted from the last success"
    );
    // The schedule still counts from the failure's end.
    assert_eq!(
        rig.coordinator
            .next_deadline()
            .map(|due| due > rig.clock.now()),
        Some(true)
    );
}

#[test]
fn a_pull_refused_after_its_fetch_still_moves_last_fetched() {
    if app_harness::isolated("a_pull_refused_after_its_fetch_still_moves_last_fetched") {
        return;
    }
    for kind in [SyncFailureKind::Diverged, SyncFailureKind::LocalChanges] {
        let rig = Rig::new();
        let tab = rig.tab("/work", "repo");
        assert_eq!(tab.state().last_fetched_ago, None);
        rig.exec.then(failed(kind, "not merged"));
        tab.request(SyncOp::Pull, SyncOrigin::Manual);
        rig.idle();
        assert_eq!(
            tab.state().last_fetched_ago,
            Some(Duration::ZERO),
            "{kind:?}: the fetch part is done"
        );
    }
    // A pull that failed in its fetch, a refusal and a push do not move it.
    let rig = Rig::new();
    let tab = rig.tab("/work", "repo");
    rig.exec.then(failed(SyncFailureKind::Network, "offline"));
    tab.request(SyncOp::Pull, SyncOrigin::Manual);
    rig.idle();
    rig.exec.then(SyncOutcome::Refused(SyncRefusal::NoUpstream));
    tab.request(SyncOp::Pull, SyncOrigin::Manual);
    rig.idle();
    rig.exec.then(failed(SyncFailureKind::Diverged, "x"));
    tab.request(SyncOp::Push, SyncOrigin::Manual);
    rig.idle();
    assert_eq!(tab.state().last_fetched_ago, None);
}

#[test]
fn a_cancelled_automatic_fetch_records_no_failure_and_no_backoff() {
    if app_harness::isolated("a_cancelled_automatic_fetch_records_no_failure_and_no_backoff") {
        return;
    }
    let (rig, tab) = rig_with_automatic_fetch();
    let cancelled = SyncRun::cancelled();
    assert!(cancelled.is_cancelled());
    rig.exec.push(cancelled.outcome, cancelled.quiet, None);
    assert!(rig.coordinator.tick());
    rig.idle();
    let state = tab.state();
    assert_eq!(state.automatic_failure, None);
    assert_eq!(state.stopped, None);
    assert_eq!(state.last_result, None);
    assert_eq!(state.last_fetched_ago, None, "nothing was fetched");
    assert!(
        !events_of(&tab)
            .iter()
            .any(|event| matches!(event, SyncEvent::SyncEnded { .. })),
        "it says nothing"
    );
    // No backoff: the next fetch is due at once.
    assert!(rig.coordinator.tick());
    rig.idle();
    assert_eq!(rig.exec.jobs().len(), 2);
}
