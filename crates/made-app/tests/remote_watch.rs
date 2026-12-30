//! Remote change notifications in the workspace model: per-directory
//! subscriptions, pushes after the acknowledgement, the lost-update race of a
//! change that arrives while a read is in flight, and the periodic safety net.
//! Pure controller/fake-transport evidence; not real SSH acceptance.
use made_app::remote_workspace::*;
use made_remote::protocol::{
    AuthorityId, Chunk, DirectoryEntry, EntryKind, ErrorCode, GitRead, Identity, MediaState,
    Operation, PreviewKind, RemotePath, TabCapability, WireEnvelope, MAX_DIR_WATCHES,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

fn path(value: &str) -> RemotePath {
    RemotePath::new(value.as_bytes().to_vec()).unwrap()
}

fn answer(request: &WireEnvelope, operation: Operation) -> WireEnvelope {
    WireEnvelope::new(request.identity.clone(), request.request_id, operation)
}

/// A workspace served to a settled snapshot, remembering the id of every
/// subscription it asked for.
struct Tab {
    workspace: RemoteWorkspace,
    watches: HashMap<RemotePath, u64>,
    /// Folders that exist, as the listings report them.
    folders: Vec<RemotePath>,
    /// Files whose reads find nothing.
    missing: Vec<RemotePath>,
    /// Folders whose listings stop before their end.
    truncated: Vec<RemotePath>,
    /// Whether the root is a Git repository.
    repository: bool,
}

impl Tab {
    fn new(watch_dirs: bool) -> Self {
        Self::with(watch_dirs, true)
    }

    fn with(watch_dirs: bool, repository: bool) -> Self {
        let mut workspace = RemoteWorkspace::new(
            Identity {
                authority: AuthorityId([7; 16]),
                tab: TabCapability::random().unwrap(),
                epoch: 1,
                generation: 1,
            },
            path("/project"),
        )
        .unwrap();
        workspace.set_watch_dirs(watch_dirs);
        workspace.begin_resnapshot().unwrap();
        let mut tab = Self {
            workspace,
            watches: HashMap::new(),
            folders: Vec::new(),
            missing: Vec::new(),
            truncated: Vec::new(),
            repository,
        };
        tab.serve();
        tab
    }

    /// Expand a folder that exists.
    fn expand(&mut self, folder: &str) {
        let folder = path(folder);
        if !self.folders.contains(&folder) {
            self.folders.push(folder.clone());
        }
        self.workspace.expand(folder).unwrap();
    }

    /// Answer everything queued, as a healthy companion would. Returns what
    /// was sent. Reads of Git and OpenCode report themselves unavailable.
    fn serve(&mut self) -> Vec<WireEnvelope> {
        let mut sent = Vec::new();
        for _ in 0..1000 {
            // The workbench reconciles on every pump.
            self.workspace.reconcile().unwrap();
            let Some(request) = self.workspace.next_command() else {
                return sent;
            };
            let operation = match &request.operation {
                Operation::RootValidate { path } => Operation::RootResult {
                    requested: path.clone(),
                    path: path.clone(),
                    generation: request.identity.generation,
                },
                Operation::RootSelect { path } => Operation::RootResult {
                    requested: path.clone(),
                    path: path.clone(),
                    generation: request.identity.generation + 1,
                },
                Operation::List { path } => Operation::Listed {
                    path: path.clone(),
                    entries: self
                        .folders
                        .iter()
                        .filter(|folder| folder.is_direct_child_of(path))
                        .map(|folder| DirectoryEntry {
                            path: folder.clone(),
                            kind: EntryKind::Directory,
                        })
                        .collect(),
                    truncated: self.truncated.contains(path),
                    done: true,
                },
                Operation::Preview { path, .. } | Operation::Refresh { path, .. } => {
                    let missing = self.missing.contains(path);
                    let (kind, data) = if missing {
                        (PreviewKind::Missing, Vec::new())
                    } else {
                        (PreviewKind::Text, b"text".to_vec())
                    };
                    Operation::PreviewResult {
                        path: path.clone(),
                        kind,
                        offset: 0,
                        data: Chunk::new(data).unwrap(),
                        done: true,
                    }
                }
                Operation::MediaRead { path, .. } => Operation::MediaResult {
                    path: path.clone(),
                    state: MediaState::Loaded,
                    size: 1,
                    offset: 0,
                    data: Chunk::new(b"x".to_vec()).unwrap(),
                    done: true,
                },
                Operation::Watch { path } => Operation::Changed { path: path.clone() },
                Operation::WatchDir { path } => {
                    self.watches.insert(path.clone(), request.request_id);
                    Operation::Changed { path: path.clone() }
                }
                // A repository, so Git is worth asking about.
                Operation::GitRead {
                    command: GitRead::ShowToplevel,
                } if self.repository => Operation::GitResult {
                    command: GitRead::ShowToplevel,
                    offset: 0,
                    data: Chunk::new(b"/project\n".to_vec()).unwrap(),
                    done: true,
                },
                Operation::GitRead { .. } | Operation::GrokState | Operation::SessionState => {
                    Operation::Error {
                        code: ErrorCode::Unavailable,
                    }
                }
                Operation::UnwatchDir { .. } => Operation::Ack,
                // Not answered: no reply, no state change.
                Operation::Cancel { .. } => {
                    sent.push(request);
                    continue;
                }
                other => panic!("unexpected verb {other:?}"),
            };
            self.workspace.accept(answer(&request, operation)).unwrap();
            sent.push(request);
        }
        panic!("unbounded command feedback");
    }

    fn push(&mut self, stream: &RemotePath, operation: Operation) -> Result<(), String> {
        let id = *self.watches.get(stream).expect("subscribed");
        let identity = self.workspace.identity().clone();
        self.workspace
            .accept(WireEnvelope::new(identity, id, operation))
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn changed(&mut self, stream: &str, entry: &str) {
        self.push(&path(stream), Operation::Changed { path: path(entry) })
            .unwrap();
    }

    fn drain(&mut self) -> Vec<WireEnvelope> {
        let mut sent = Vec::new();
        while let Some(request) = self.workspace.next_command() {
            sent.push(request);
        }
        sent
    }
}

fn listed_in(sent: &[WireEnvelope], wanted: &str) -> bool {
    sent.iter()
        .any(|request| matches!(&request.operation, Operation::List { path } if *path == self::path(wanted)))
}

fn git_requested(sent: &[WireEnvelope]) -> usize {
    sent.iter()
        .filter(|request| matches!(request.operation, Operation::GitRead { .. }))
        .count()
}

fn directory(tab: &Tab, wanted: &str) -> Freshness {
    tab.workspace.projection().directories[&path(wanted)].freshness
}

/// Past `GIT_REFRESH_GAP`, so a stale Git refreshes on the next reconcile.
fn past_git_gap() {
    std::thread::sleep(Duration::from_millis(550));
}

#[test]
fn the_root_is_subscribed_per_directory_and_pushes_after_the_ack_are_applied() {
    let mut tab = Tab::new(true);
    assert!(tab.watches.contains_key(&path("/project")));
    // The subscription's acknowledgement completed its request, but its
    // pushes are read: this is the notification stream (previously every
    // push after the acknowledgement was rejected).
    assert_eq!(tab.workspace.pending_count(), 0);
    tab.changed("/project", "/project/new.txt");
    assert_eq!(directory(&tab, "/project"), Freshness::Stale);
    tab.workspace.reconcile().unwrap();
    let sent = tab.drain();
    assert!(listed_in(&sent, "/project"));
}

#[test]
fn only_the_directory_a_push_names_reloads() {
    let mut tab = Tab::new(true);
    for dir in ["/project/a", "/project/b"] {
        tab.expand(dir);
        tab.serve();
    }
    assert!(tab.watches.contains_key(&path("/project/a")));
    assert!(tab.watches.contains_key(&path("/project/b")));

    tab.changed("/project/a", "/project/a/file.txt");
    assert_eq!(directory(&tab, "/project/a"), Freshness::Stale);
    assert_eq!(directory(&tab, "/project/b"), Freshness::Current);
    assert_eq!(directory(&tab, "/project"), Freshness::Current);

    // A push naming the directory itself reloads it and the listing it is in.
    tab.serve();
    tab.changed("/project/b", "/project/b");
    assert_eq!(directory(&tab, "/project/b"), Freshness::Stale);
    assert_eq!(directory(&tab, "/project"), Freshness::Stale);
    assert_eq!(directory(&tab, "/project/a"), Freshness::Current);
}

#[test]
fn a_push_cannot_name_what_its_subscription_does_not_cover() {
    let mut tab = Tab::new(true);
    tab.expand("/project/a");
    tab.serve();
    // Deeper than a non-recursive watch can see, a sibling, and outside.
    for entry in ["/project/a/deeper/x", "/project/b/x", "/outside/x"] {
        assert!(tab
            .push(
                &path("/project/a"),
                Operation::Changed { path: path(entry) }
            )
            .is_err());
    }
    // Git state belongs to the root's subscription alone.
    assert!(tab
        .push(&path("/project/a"), Operation::GitChanged)
        .is_err());
    assert!(tab.push(&path("/project"), Operation::GitChanged).is_ok());
    // Anything else is not a notification.
    assert!(tab.push(&path("/project/a"), Operation::Ack).is_err());
    assert_eq!(directory(&tab, "/project/a"), Freshness::Current);
}

#[test]
fn collapsing_releases_the_subscription_and_late_pushes_are_dropped() {
    let mut tab = Tab::new(true);
    tab.expand("/project/a");
    tab.serve();
    let stale_id = tab.watches[&path("/project/a")];
    tab.workspace.collapse(&path("/project/a"));
    tab.workspace.reconcile().unwrap();
    let sent = tab.drain();
    assert!(sent.iter().any(
        |request| matches!(&request.operation, Operation::UnwatchDir { path: p } if *p == path("/project/a"))
    ));
    assert_eq!(tab.workspace.take_released_streams(), vec![stale_id]);
    assert!(!tab.workspace.is_stream(stale_id));
    // The companion may still have one in flight: it names no stream.
    let identity = tab.workspace.identity().clone();
    assert!(tab
        .workspace
        .accept(WireEnvelope::new(
            identity,
            stale_id,
            Operation::Changed {
                path: path("/project/a/late"),
            },
        ))
        .is_err());
    // Expanding again subscribes again.
    tab.expand("/project/a");
    let again = tab.serve();
    assert!(again.iter().any(
        |request| matches!(&request.operation, Operation::WatchDir { path: p } if *p == path("/project/a"))
    ));
}

#[test]
fn a_refused_subscription_is_not_retried_and_the_table_is_bounded() {
    let mut tab = Tab::new(true);
    tab.expand("/project/refused");
    // The subscription goes ahead of the listing; the companion's watch table
    // is full.
    let watch = tab.workspace.next_command().unwrap();
    let request = tab.workspace.next_command().unwrap();
    assert!(matches!(request.operation, Operation::List { .. }));
    tab.workspace
        .accept(answer(
            &request,
            Operation::Listed {
                path: path("/project/refused"),
                entries: vec![],
                truncated: false,
                done: true,
            },
        ))
        .unwrap();
    assert!(matches!(watch.operation, Operation::WatchDir { .. }));
    tab.workspace
        .accept(answer(
            &watch,
            Operation::Error {
                code: ErrorCode::Limit,
            },
        ))
        .unwrap();
    for _ in 0..3 {
        tab.workspace.reconcile().unwrap();
    }
    assert!(
        tab.drain()
            .iter()
            .all(|request| !matches!(request.operation, Operation::WatchDir { .. })),
        "a refusal is not asked again straight away"
    );
    // ... but it is asked again later, when the table may have room.
    tab.workspace.set_watch_retry(Duration::ZERO);
    tab.workspace.reconcile().unwrap();
    assert!(
        tab.drain().iter().any(|request| matches!(
            &request.operation,
            Operation::WatchDir { path: p } if *p == path("/project/refused")
        )),
        "a refused subscription is retried"
    );
    tab.workspace.set_watch_retry(Duration::from_secs(30));

    // Far more folders than the table holds: never more than
    // `MAX_DIR_WATCHES` (the root included) are subscribed at once, and the
    // newest folders are the ones that keep their subscription.
    let mut live = std::collections::HashSet::new();
    let mut peak = 0;
    let total = MAX_DIR_WATCHES + 8;
    for index in 0..total {
        tab.expand(&format!("/project/d{index:02}"));
        for request in tab.serve() {
            match &request.operation {
                Operation::WatchDir { path } => {
                    live.insert(path.clone());
                }
                Operation::UnwatchDir { path } => {
                    live.remove(path);
                }
                _ => {}
            }
            peak = peak.max(live.len());
        }
    }
    assert!(peak <= MAX_DIR_WATCHES + 1, "{peak}");
    assert!(live.contains(&path(&format!("/project/d{:02}", total - 1))));
    assert!(
        !live.contains(&path("/project/d00")),
        "the oldest was released"
    );
}

/// D3: a change that arrives while a read is in flight must not be hidden by
/// that read's result.
#[test]
fn a_change_during_a_listing_is_not_lost_to_the_result() {
    let mut tab = Tab::new(true);
    tab.workspace.load_directory(path("/project")).unwrap();
    let list = tab.workspace.next_command().unwrap();
    assert_eq!(directory(&tab, "/project"), Freshness::Loading);

    tab.changed("/project", "/project/created.txt");
    // The result may predate the create: it is shown, but not trusted.
    tab.workspace
        .accept(answer(
            &list,
            Operation::Listed {
                path: path("/project"),
                entries: vec![],
                truncated: false,
                done: true,
            },
        ))
        .unwrap();
    assert_eq!(directory(&tab, "/project"), Freshness::Stale);
    tab.workspace.reconcile().unwrap();
    let repeat = tab.workspace.next_command().unwrap();
    assert!(matches!(&repeat.operation, Operation::List { path: p } if *p == path("/project")));
    // Without a change in between the result is trusted as before.
    tab.workspace
        .accept(answer(
            &repeat,
            Operation::Listed {
                path: path("/project"),
                entries: vec![],
                truncated: false,
                done: true,
            },
        ))
        .unwrap();
    assert_eq!(directory(&tab, "/project"), Freshness::Current);
}

#[test]
fn a_change_during_a_preview_is_not_lost_to_the_result() {
    let mut tab = Tab::new(true);
    tab.workspace.open_preview(path("/project/f.txt")).unwrap();
    let preview = tab.workspace.next_command().unwrap();
    tab.changed("/project", "/project/f.txt");
    tab.workspace
        .accept(answer(
            &preview,
            Operation::PreviewResult {
                path: path("/project/f.txt"),
                kind: PreviewKind::Text,
                offset: 0,
                data: Chunk::new(b"old".to_vec()).unwrap(),
                done: true,
            },
        ))
        .unwrap();
    let projection = tab.workspace.projection().preview.as_ref().unwrap();
    assert_eq!(projection.freshness, Freshness::Stale);
    assert_eq!(projection.data, b"old", "shown meanwhile, not trusted");
    tab.workspace.reconcile().unwrap();
    assert!(tab
        .drain()
        .iter()
        .any(|request| matches!(request.operation, Operation::Refresh { .. })));
}

#[test]
fn a_change_during_a_git_refresh_repeats_it() {
    let mut tab = Tab::new(true);
    past_git_gap();
    tab.workspace.refresh_git().unwrap();
    let reads = tab.drain();
    assert_eq!(git_requested(&reads), 8);
    // A notification while the eight reads are out.
    tab.push(&path("/project"), Operation::GitChanged).unwrap();
    for read in &reads {
        let Operation::GitRead { command } = read.operation else {
            continue;
        };
        tab.workspace
            .accept(answer(
                read,
                Operation::GitResult {
                    command,
                    offset: 0,
                    data: Chunk::new(Vec::new()).unwrap(),
                    done: true,
                },
            ))
            .unwrap();
    }
    assert!(tab
        .workspace
        .projection()
        .git
        .iter()
        .all(|git| git.freshness == Freshness::Stale));
    past_git_gap();
    tab.workspace.reconcile().unwrap();
    assert_eq!(git_requested(&tab.drain()), 8, "Git is read again");
}

#[test]
fn git_refreshes_are_rate_limited_under_a_burst() {
    let mut tab = Tab::new(true);
    past_git_gap();
    tab.workspace.refresh_git().unwrap();
    let reads = tab.drain();
    for read in &reads {
        let Operation::GitRead { command } = read.operation else {
            continue;
        };
        tab.workspace
            .accept(answer(
                read,
                Operation::Error {
                    code: ErrorCode::Unavailable,
                },
            ))
            .unwrap_or_else(|error| panic!("{command:?}: {error}"));
    }
    // Immediately after a refresh a notification only marks Git stale.
    tab.push(&path("/project"), Operation::GitChanged).unwrap();
    tab.workspace.reconcile().unwrap();
    assert_eq!(git_requested(&tab.drain()), 0);
    past_git_gap();
    tab.workspace.reconcile().unwrap();
    assert_eq!(git_requested(&tab.drain()), 8);
}

#[test]
fn the_safety_net_reloads_uncovered_directories_every_few_seconds() {
    // A companion without per-directory subscriptions: nothing is covered
    // except what the root-only watch reports.
    let mut tab = Tab::new(false);
    tab.expand("/project/a");
    tab.serve();
    let start = Instant::now();
    tab.workspace.refresh_safety_net(start);
    tab.workspace
        .refresh_safety_net(start + Duration::from_secs(2));
    tab.workspace.reconcile().unwrap();
    assert!(tab.drain().is_empty(), "not before the interval");

    tab.workspace
        .refresh_safety_net(start + Duration::from_secs(3));
    tab.workspace.reconcile().unwrap();
    let sent = tab.drain();
    assert!(listed_in(&sent, "/project") && listed_in(&sent, "/project/a"));

    // While those reads are out the next pass starts no duplicate.
    tab.workspace
        .refresh_safety_net(start + Duration::from_secs(6));
    tab.workspace.reconcile().unwrap();
    assert!(tab.drain().is_empty());
    for request in &sent {
        let Operation::List { path } = &request.operation else {
            continue;
        };
        // The root still lists the expanded folder.
        let entries = if *path == self::path("/project") {
            vec![made_remote::protocol::DirectoryEntry {
                path: self::path("/project/a"),
                kind: made_remote::protocol::EntryKind::Directory,
            }]
        } else {
            vec![]
        };
        tab.workspace
            .accept(answer(
                request,
                Operation::Listed {
                    path: path.clone(),
                    entries,
                    truncated: false,
                    done: true,
                },
            ))
            .unwrap();
    }
    assert_eq!(directory(&tab, "/project/a"), Freshness::Current);
}

#[test]
fn covered_directories_and_non_repositories_cost_the_safety_net_almost_nothing() {
    let mut tab = Tab::new(true);
    tab.expand("/project/a");
    tab.serve();
    let start = Instant::now();
    tab.workspace.refresh_safety_net(start);
    for seconds in [3, 6, 9, 12] {
        tab.workspace
            .refresh_safety_net(start + Duration::from_secs(seconds));
        tab.workspace.reconcile().unwrap();
        let sent = tab.drain();
        assert!(sent.is_empty(), "covered at {seconds}s: {sent:?}");
    }
    // No repository was seen, so no Git read either; the slow pass reloads the
    // covered directories as a last resort.
    tab.workspace
        .refresh_safety_net(start + Duration::from_secs(15));
    tab.workspace.reconcile().unwrap();
    let sent = tab.drain();
    assert_eq!(git_requested(&sent), 0);
    assert!(listed_in(&sent, "/project") && listed_in(&sent, "/project/a"));
}

#[test]
fn a_repository_is_refreshed_by_the_safety_net_for_changes_no_subscription_sees() {
    let mut tab = Tab::new(true);
    past_git_gap();
    tab.workspace.refresh_git().unwrap();
    for read in tab.drain() {
        let Operation::GitRead { command } = read.operation else {
            continue;
        };
        let data: &[u8] = if command == GitRead::ShowToplevel {
            b"/project\n"
        } else {
            b""
        };
        tab.workspace
            .accept(answer(
                &read,
                Operation::GitResult {
                    command,
                    offset: 0,
                    data: Chunk::new(data.to_vec()).unwrap(),
                    done: true,
                },
            ))
            .unwrap();
    }
    assert!(tab.workspace.projection().git_root_known);
    let start = Instant::now();
    tab.workspace.refresh_safety_net(start);
    tab.workspace
        .refresh_safety_net(start + Duration::from_secs(3));
    past_git_gap();
    tab.workspace.reconcile().unwrap();
    assert_eq!(git_requested(&tab.drain()), 8);
}

#[test]
fn a_root_change_forgets_every_subscription() {
    let mut tab = Tab::new(true);
    tab.expand("/project/a");
    tab.serve();
    let ids: Vec<u64> = tab.watches.values().copied().collect();
    tab.workspace.begin_resnapshot().unwrap();
    for id in ids {
        assert!(!tab.workspace.is_stream(id));
    }
    assert!(!tab.workspace.take_released_streams().is_empty());
}

/// M1: a read made before the subscription was requested may predate a
/// change, so the acknowledgement of a subscription reloads its folder once.
/// (The late `Capabilities` of a companion is how a folder gets read first.)
#[test]
fn a_subscription_acknowledgement_reloads_what_was_read_before_it() {
    let mut tab = Tab::new(false);
    tab.expand("/project/a");
    tab.serve();
    assert_eq!(directory(&tab, "/project/a"), Freshness::Current);
    // The companion turns out to subscribe per directory; the folder, read
    // already, is now subscribed.
    tab.workspace.set_watch_dirs(true);
    tab.workspace.reconcile().unwrap();
    let watch = tab
        .drain()
        .into_iter()
        .find(|request| {
            matches!(&request.operation, Operation::WatchDir { path: p } if *p == path("/project/a"))
        })
        .expect("the folder is subscribed");
    tab.watches.insert(path("/project/a"), watch.request_id);
    tab.workspace
        .accept(answer(
            &watch,
            Operation::Changed {
                path: path("/project/a"),
            },
        ))
        .unwrap();
    assert_eq!(directory(&tab, "/project/a"), Freshness::Stale);
    tab.workspace.reconcile().unwrap();
    assert!(listed_in(&tab.drain(), "/project/a"), "read again once");
}

/// R2-2: a folder is subscribed before it is listed, so the listing is read
/// with the watch already requested and the acknowledgement needs no second
/// read.
#[test]
fn a_folder_expanded_with_its_subscription_is_listed_once() {
    let mut tab = Tab::new(true);
    tab.expand("/project/a");
    let sent = tab.serve();
    let operations: Vec<_> = sent
        .iter()
        .map(|request| match &request.operation {
            Operation::WatchDir { path: p } if *p == path("/project/a") => "watch",
            Operation::List { path: p } if *p == path("/project/a") => "list",
            _ => "other",
        })
        .filter(|name| *name != "other")
        .collect();
    assert_eq!(
        operations,
        ["watch", "list"],
        "subscribed first, listed once"
    );
    assert_eq!(directory(&tab, "/project/a"), Freshness::Current);
}

/// R2-3: directory reloads leave room for the Git refresh instead of taking
/// every request slot.
#[test]
fn reloading_many_folders_does_not_starve_git() {
    let mut tab = Tab::new(true);
    let folders: Vec<String> = (0..10).map(|n| format!("/project/s{n}")).collect();
    for folder in &folders {
        tab.expand(folder);
        tab.serve();
    }
    past_git_gap();
    // Every folder and Git go stale together.
    for folder in &folders {
        tab.changed(folder, &format!("{folder}/x"));
    }
    tab.workspace.reconcile().unwrap();
    let first = tab.drain();
    assert_eq!(
        git_requested(&first),
        8,
        "Git's eight reads fit beside the folder reloads"
    );
    assert!(tab.workspace.pending_count() <= IN_FLIGHT_BUDGET);
}

/// The first Git read is still deciding whether the root is a repository when
/// a change arrives: the change is not forgotten, and Git is read again once
/// it is known to be one.
#[test]
fn a_change_during_the_first_git_read_is_not_lost() {
    let mut workspace = RemoteWorkspace::new(
        Identity {
            authority: AuthorityId([9; 16]),
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        },
        path("/project"),
    )
    .unwrap();
    workspace.set_watch_dirs(true);
    workspace.begin_resnapshot().unwrap();
    let validate = workspace.next_command().unwrap();
    workspace
        .accept(answer(
            &validate,
            Operation::RootResult {
                requested: path("/project"),
                path: path("/project"),
                generation: 1,
            },
        ))
        .unwrap();
    let mut reads = Vec::new();
    let mut watch = None;
    while let Some(request) = workspace.next_command() {
        match &request.operation {
            Operation::WatchDir { .. } => watch = Some(request),
            Operation::GitRead { .. } => reads.push(request),
            Operation::List { path } => {
                workspace
                    .accept(answer(
                        &request,
                        Operation::Listed {
                            path: path.clone(),
                            entries: vec![],
                            truncated: false,
                            done: true,
                        },
                    ))
                    .unwrap();
            }
            _ => {}
        }
    }
    let watch = watch.expect("the root is subscribed");
    workspace
        .accept(answer(
            &watch,
            Operation::Changed {
                path: path("/project"),
            },
        ))
        .unwrap();
    assert_eq!(git_requested(&reads), 8);
    assert!(!workspace.projection().git_root_known);

    // A change arrives while the first Git read is out.
    let identity = workspace.identity().clone();
    workspace
        .accept(WireEnvelope::new(
            identity,
            watch.request_id,
            Operation::Changed {
                path: path("/project/x"),
            },
        ))
        .unwrap();
    for read in &reads {
        let Operation::GitRead { command } = read.operation else {
            continue;
        };
        workspace
            .accept(answer(
                read,
                Operation::GitResult {
                    command,
                    offset: 0,
                    data: Chunk::new(if command == GitRead::ShowToplevel {
                        b"/project\n".to_vec()
                    } else {
                        Vec::new()
                    })
                    .unwrap(),
                    done: true,
                },
            ))
            .unwrap();
    }
    assert!(workspace.projection().git_root_known);
    assert!(
        workspace
            .projection()
            .git
            .iter()
            .all(|git| git.freshness == Freshness::Stale),
        "the change that arrived meanwhile makes the answer stale"
    );
    past_git_gap();
    workspace.reconcile().unwrap();
    let again: Vec<_> = std::iter::from_fn(|| workspace.next_command()).collect();
    assert_eq!(git_requested(&again), 8);
}

/// Nit: a repository Git will not read is asked about less and less often.
#[test]
fn the_safety_net_backs_off_from_a_repository_git_refuses() {
    let mut tab = Tab::new(true);
    let start = Instant::now();
    tab.workspace.refresh_safety_net(start);
    let mut asked = Vec::new();
    for seconds in [3, 6, 9, 12, 15, 18, 21] {
        tab.workspace
            .refresh_safety_net(start + Duration::from_secs(seconds));
        past_git_gap();
        tab.workspace.reconcile().unwrap();
        let reads = tab.drain();
        if git_requested(&reads) > 0 {
            asked.push(seconds);
            // Git refuses every read of the repository.
            for read in reads {
                if let Operation::GitRead { .. } = read.operation {
                    tab.workspace
                        .accept(answer(
                            &read,
                            Operation::Error {
                                code: ErrorCode::Unavailable,
                            },
                        ))
                        .unwrap();
                }
            }
        }
    }
    // 3 s, then every 6 s, then every 12 s: not every pass.
    assert!(asked.len() <= 4, "{asked:?}");
    assert!(asked.len() >= 2, "{asked:?}");
}

/// M3: the folder of the open preview is subscribed even when it is not an
/// expanded folder, and the preview follows its changes.
#[test]
fn the_previewed_files_folder_is_subscribed_and_its_changes_reload_the_preview() {
    let mut tab = Tab::new(true);
    tab.workspace
        .open_preview(path("/project/hidden/deep/f.txt"))
        .unwrap();
    tab.serve();
    assert!(tab.watches.contains_key(&path("/project/hidden/deep")));
    assert_eq!(
        tab.workspace
            .projection()
            .preview
            .as_ref()
            .unwrap()
            .freshness,
        Freshness::Current
    );
    tab.changed("/project/hidden/deep", "/project/hidden/deep/f.txt");
    assert_eq!(
        tab.workspace
            .projection()
            .preview
            .as_ref()
            .unwrap()
            .freshness,
        Freshness::Stale
    );
    tab.workspace.reconcile().unwrap();
    assert!(tab
        .drain()
        .iter()
        .any(|request| matches!(request.operation, Operation::Refresh { .. })));

    // Closing the preview releases the folder.
    tab.serve();
    tab.workspace.close_preview().unwrap();
    let sent = tab.serve();
    assert!(sent.iter().any(|request| matches!(
        &request.operation,
        Operation::UnwatchDir { path: p } if *p == path("/project/hidden/deep")
    )));
}

/// A file with unsaved edits under `folder`, deleted on the server, as the
/// workbench drives it: its root is kept, and a preview that closed is opened
/// again. Answers what was sent until the deletion was noticed and afterwards.
fn serve_deleted_edits(tab: &mut Tab, file: &str) -> (Vec<WireEnvelope>, Vec<WireEnvelope>) {
    let keep = |tab: &mut Tab| {
        let owner = tab.workspace.owning_root();
        tab.workspace.keep_document_root(Some(owner));
        if tab.workspace.projection().preview.is_none() {
            tab.workspace.open_file(path(file)).unwrap();
        }
        tab.serve()
    };
    keep(tab);
    tab.folders.retain(|listed| *listed != path(file));
    tab.missing.push(path(file));
    let folder = file.rsplit_once('/').unwrap().0;
    tab.changed(folder, file);
    let (mut noticed, mut after) = (Vec::new(), Vec::new());
    for round in 0..20 {
        let sent = keep(tab);
        if round < 3 {
            noticed.extend(sent);
        } else {
            after.extend(sent);
        }
    }
    (noticed, after)
}

fn shown_kind(tab: &Tab) -> Option<PreviewKind> {
    let preview = tab.workspace.projection().preview.as_ref()?;
    assert_eq!(preview.freshness, Freshness::Current);
    preview.kind
}

/// Unsaved edits keep their file's preview, and with it the subscription to
/// its folder: closing it released the subscription, opening it again made it
/// anew, its acknowledgement reloaded the listing and the listing closed it.
#[test]
fn a_deleted_file_with_unsaved_edits_settles_under_a_collapsed_folder() {
    let mut tab = Tab::new(true);
    tab.expand("/project/a");
    tab.folders.push(path("/project/a/one.txt"));
    tab.serve();
    tab.workspace.open_file(path("/project/a/one.txt")).unwrap();
    tab.serve();
    tab.workspace.collapse(&path("/project/a"));
    tab.serve();
    let (noticed, after) = serve_deleted_edits(&mut tab, "/project/a/one.txt");
    assert!(!noticed.iter().any(|request| matches!(
        request.operation,
        Operation::WatchDir { .. } | Operation::UnwatchDir { .. }
    )));
    assert!(noticed.len() <= 4, "{} requests", noticed.len());
    assert!(after.is_empty(), "{} requests", after.len());
    assert_eq!(shown_kind(&tab), Some(PreviewKind::Missing));
    assert!(tab.workspace.is_watched(&path("/project/a")));

    // Put back, it is noticed by its folder's subscription ...
    tab.missing.clear();
    tab.changed("/project/a", "/project/a/one.txt");
    tab.serve();
    assert_eq!(shown_kind(&tab), Some(PreviewKind::Text));
}

/// The same where no subscription tells, and for a listing that shows it.
#[test]
fn a_deleted_file_with_unsaved_edits_is_noticed_when_it_comes_back() {
    for watched in [true, false] {
        let mut tab = Tab::new(watched);
        tab.expand("/project/a");
        let file = path("/project/a/one.txt");
        tab.folders.push(file.clone());
        tab.serve();
        tab.workspace.open_file(file.clone()).unwrap();
        tab.serve();
        let owner = tab.workspace.owning_root();
        tab.workspace.keep_document_root(Some(owner));
        tab.folders.retain(|listed| *listed != file);
        tab.missing.push(file.clone());
        tab.workspace.load_directory(path("/project/a")).unwrap();
        tab.serve();
        assert_eq!(shown_kind(&tab), Some(PreviewKind::Missing));
        assert!(tab.serve().is_empty());
        // A listing that still misses it asks for nothing more.
        tab.workspace.load_directory(path("/project/a")).unwrap();
        assert_eq!(tab.serve().len(), 1);
        tab.missing.clear();
        if watched {
            tab.folders.push(file.clone());
            tab.workspace.load_directory(path("/project/a")).unwrap();
        } else {
            tab.workspace.collapse(&path("/project/a"));
            let start = Instant::now();
            tab.workspace.refresh_safety_net(start);
            tab.workspace
                .refresh_safety_net(start + Duration::from_secs(3));
        }
        tab.serve();
        assert_eq!(shown_kind(&tab), Some(PreviewKind::Text), "{watched}");
    }
}

/// An expanded folder the subscription table has no room for is only
/// subscribed while the preview is in it.
#[test]
fn a_deleted_file_with_unsaved_edits_settles_beyond_the_watch_table() {
    let mut tab = Tab::new(true);
    tab.expand("/project/old");
    tab.folders.push(path("/project/old/one.txt"));
    tab.serve();
    for n in 0..MAX_DIR_WATCHES {
        tab.expand(&format!("/project/m{n:02}"));
        tab.serve();
    }
    assert!(!tab.workspace.is_watched(&path("/project/old")));
    tab.workspace
        .open_file(path("/project/old/one.txt"))
        .unwrap();
    tab.serve();
    assert!(tab.workspace.is_watched(&path("/project/old")));
    let (noticed, after) = serve_deleted_edits(&mut tab, "/project/old/one.txt");
    assert!(noticed.len() <= 4, "{} requests", noticed.len());
    assert!(after.is_empty(), "{} requests", after.len());
    assert_eq!(shown_kind(&tab), Some(PreviewKind::Missing));
}

/// A listing that stops before its end does not say a file is gone.
#[test]
fn a_truncated_listing_neither_closes_nor_rereads_the_open_file() {
    for edited in [true, false] {
        let mut tab = Tab::new(true);
        tab.truncated.push(path("/project/a"));
        tab.expand("/project/a");
        tab.serve();
        tab.workspace.open_file(path("/project/a/one.txt")).unwrap();
        tab.workspace.collapse(&path("/project/a"));
        if edited {
            let owner = tab.workspace.owning_root();
            tab.workspace.keep_document_root(Some(owner));
        }
        tab.serve();
        tab.workspace.load_directory(path("/project/a")).unwrap();
        assert_eq!(tab.serve().len(), 1);
        assert_eq!(shown_kind(&tab), Some(PreviewKind::Text));
        // Deleted for real, its folder's subscription tells.
        tab.missing.push(path("/project/a/one.txt"));
        let (_, after) = if edited {
            serve_deleted_edits(&mut tab, "/project/a/one.txt")
        } else {
            tab.changed("/project/a", "/project/a/one.txt");
            (tab.serve(), tab.serve())
        };
        assert!(after.is_empty(), "{} requests", after.len());
        assert_eq!(shown_kind(&tab), Some(PreviewKind::Missing));
    }
}

/// A listing without the open file still closes one with no unsaved edits.
#[test]
fn a_deleted_file_without_unsaved_edits_closes() {
    let mut tab = Tab::new(true);
    tab.expand("/project/a");
    tab.folders.push(path("/project/a/one.txt"));
    tab.serve();
    tab.workspace.open_file(path("/project/a/one.txt")).unwrap();
    tab.serve();
    tab.folders
        .retain(|listed| *listed != path("/project/a/one.txt"));
    tab.changed("/project/a", "/project/a/one.txt");
    tab.serve();
    assert!(tab.workspace.projection().preview.is_none());
}

/// The file of a shown diff is watched as a previewed one is: its changes are
/// told once, and what no notification would tell is checked by the safety net.
#[test]
fn the_folder_of_a_shown_diff_is_subscribed_and_its_changes_are_told() {
    let mut tab = Tab::new(true);
    let file = path("/project/hidden/f.txt");
    tab.workspace.follow_diff(Some(&file));
    tab.serve();
    assert!(tab.workspace.is_watched(&path("/project/hidden")));
    // Read before the subscription was made: checked once.
    assert_eq!(tab.workspace.take_diff_due(), Some(DiffDue::Check));
    assert_eq!(tab.workspace.take_diff_due(), None);
    tab.changed("/project/hidden", "/project/hidden/other.txt");
    assert_eq!(tab.workspace.take_diff_due(), None);
    tab.changed("/project/hidden", "/project/hidden");
    assert_eq!(tab.workspace.take_diff_due(), Some(DiffDue::Check));
    tab.changed("/project/hidden", "/project/hidden/f.txt");
    tab.changed("/project/hidden", "/project/hidden");
    assert_eq!(tab.workspace.take_diff_due(), Some(DiffDue::Changed));
    tab.push(&path("/project"), Operation::GitChanged).unwrap();
    assert_eq!(tab.workspace.take_diff_due(), Some(DiffDue::Check));

    let start = Instant::now();
    let net = |tab: &mut Tab, seconds| {
        tab.workspace
            .refresh_safety_net(start + Duration::from_secs(seconds));
        tab.workspace.take_diff_due()
    };
    for (seconds, due) in [
        (0, None),
        (3, None),
        (6, None),
        (15, Some(DiffDue::Routine)),
        (18, None),
    ] {
        assert_eq!(net(&mut tab, seconds), due, "{seconds}s");
    }
    // Attaching again reads what the notifications could not tell.
    tab.workspace.begin_resnapshot().unwrap();
    assert_eq!(tab.workspace.take_diff_due(), Some(DiffDue::Check));
    tab.serve();

    // Closed, its folder is released and nothing is kept for it.
    tab.workspace.follow_diff(None);
    let sent = tab.serve();
    assert!(sent.iter().any(|request| matches!(
        &request.operation,
        Operation::UnwatchDir { path: p } if *p == path("/project/hidden")
    )));
    tab.push(&path("/project"), Operation::GitChanged).unwrap();
    assert_eq!(tab.workspace.take_diff_due(), None);

    // Without a subscription it is checked often.
    let mut tab = Tab::new(false);
    tab.workspace.follow_diff(Some(&file));
    tab.serve();
    for (seconds, due) in [
        (0, None),
        (3, Some(DiffDue::Routine)),
        (6, Some(DiffDue::Routine)),
    ] {
        assert_eq!(net(&mut tab, seconds), due, "{seconds}s");
    }
}

/// A diff goes with its root: nothing is subscribed or kept for it under
/// another one. The same root selected again is no change.
#[test]
fn a_root_change_forgets_the_followed_diff() {
    let mut tab = Tab::new(true);
    tab.workspace
        .follow_diff(Some(&path("/project/sub/a/f.txt")));
    tab.serve();
    let moves = tab.workspace.root_moves();
    tab.workspace.select_root(path("/project")).unwrap();
    tab.serve();
    assert_eq!(tab.workspace.root_moves(), moves);
    assert!(tab.workspace.is_watched(&path("/project/sub/a")));
    assert_eq!(tab.workspace.take_diff_due(), Some(DiffDue::Check));

    // Its file is inside the new root too.
    tab.changed("/project/sub/a", "/project/sub/a/f.txt");
    tab.workspace.select_root(path("/project/sub")).unwrap();
    let sent = tab.serve();
    assert_eq!(tab.workspace.root_moves(), moves + 1);
    assert!(!sent.iter().any(|request| matches!(
        &request.operation,
        Operation::WatchDir { path: p } if *p == path("/project/sub/a")
    )));
    assert_eq!(tab.workspace.take_diff_due(), None);
    tab.workspace.note_written().unwrap();
    assert_eq!(tab.workspace.take_diff_due(), None);
}

/// M3: an unsubscribed preview folder is reread by the safety net.
#[test]
fn the_safety_net_rereads_a_preview_no_subscription_covers() {
    let mut tab = Tab::new(false);
    tab.workspace.open_preview(path("/project/f.txt")).unwrap();
    tab.serve();
    let start = Instant::now();
    tab.workspace.refresh_safety_net(start);
    tab.workspace
        .refresh_safety_net(start + Duration::from_secs(3));
    tab.workspace.reconcile().unwrap();
    assert!(tab
        .drain()
        .iter()
        .any(|request| matches!(request.operation, Operation::Refresh { .. })));
}

/// An open image is read again for a change or Refresh, not by the timer: a
/// read transfers every byte of it and starts the picture over.
#[test]
fn the_safety_net_never_rereads_the_bytes_of_an_open_image() {
    let mut tab = Tab::new(true);
    tab.workspace.set_features(RemoteFeatures {
        media: true,
        ..RemoteFeatures::default()
    });
    // The root lists it, so a reload of the root keeps it open.
    tab.folders.push(path("/project/icon.png"));
    tab.workspace.open_file(path("/project/icon.png")).unwrap();
    assert_eq!(media_read(&tab.serve()), 1);
    let start = Instant::now();
    for seconds in [0, 3, 15, 30] {
        tab.workspace
            .refresh_safety_net(start + Duration::from_secs(seconds));
        assert_eq!(media_read(&tab.serve()), 0, "{seconds}s");
        // Its folder's subscription vouches for it.
        assert_eq!(preview_freshness(&tab), Freshness::Current);
    }
    assert!(tab.workspace.open_file_path().is_some());
    tab.changed("/project", "/project/icon.png");
    assert_eq!(media_read(&tab.serve()), 1);
    tab.workspace.refresh_preview().unwrap();
    assert_eq!(media_read(&tab.serve()), 1);
}

fn media_read(sent: &[WireEnvelope]) -> usize {
    sent.iter()
        .filter(|request| matches!(request.operation, Operation::MediaRead { .. }))
        .count()
}

fn preview_freshness(tab: &Tab) -> Freshness {
    let projection = tab.workspace.projection();
    projection.preview.as_ref().unwrap().freshness
}

/// Where no subscription covers its folder, an open image or font is marked
/// stale: not read again by the timer, and not shown as current either.
#[test]
fn an_open_image_no_subscription_covers_is_marked_stale_without_a_read() {
    for file in [
        "/project/icon.png",
        "/project/icon.svg",
        "/project/font.ttf",
        "/project/font.woff2",
    ] {
        let mut tab = Tab::new(false);
        tab.workspace.set_features(RemoteFeatures {
            media: true,
            ..RemoteFeatures::default()
        });
        tab.folders.push(path(file));
        tab.workspace.open_file(path(file)).unwrap();
        assert_eq!(media_read(&tab.serve()), 1);
        let start = Instant::now();
        tab.workspace.refresh_safety_net(start);
        for seconds in [3, 6, 18] {
            tab.workspace
                .refresh_safety_net(start + Duration::from_secs(seconds));
            let sent = tab.serve();
            assert_eq!(media_read(&sent), 0, "{seconds}s");
            assert!(!sent
                .iter()
                .any(|request| matches!(request.operation, Operation::Refresh { .. })));
            assert_eq!(preview_freshness(&tab), Freshness::Stale);
            assert!(tab.workspace.preview_unverified());
        }
        // Refresh, or a change that is known, reads it again.
        tab.workspace.refresh_preview().unwrap();
        assert_eq!(media_read(&tab.serve()), 1);
        assert_eq!(preview_freshness(&tab), Freshness::Current);
        assert!(!tab.workspace.preview_unverified());
        tab.workspace
            .refresh_safety_net(start + Duration::from_secs(21));
        tab.serve();
        assert!(tab.workspace.preview_unverified());
        let identity = tab.workspace.identity().clone();
        tab.workspace
            .filesystem_changed(&identity, &path(file))
            .unwrap();
        assert_eq!(media_read(&tab.serve()), 1);
        assert!(!tab.workspace.preview_unverified());
    }
}

/// The mark goes when a subscription turns out to cover what was read.
#[test]
fn a_subscription_that_covers_the_read_lifts_the_stale_mark() {
    let mut tab = Tab::new(true);
    tab.workspace.set_features(RemoteFeatures {
        media: true,
        ..RemoteFeatures::default()
    });
    tab.folders.push(path("/project/a"));
    tab.folders.push(path("/project/a/icon.png"));
    // Requested with the folder, so the read after it is covered by it, but
    // answered only after the net has run.
    tab.workspace.expand(path("/project/a")).unwrap();
    let watch = tab.workspace.next_command().unwrap();
    assert!(matches!(watch.operation, Operation::WatchDir { .. }));
    tab.serve();
    tab.workspace
        .open_file(path("/project/a/icon.png"))
        .unwrap();
    assert_eq!(media_read(&tab.serve()), 1);
    let start = Instant::now();
    tab.workspace.refresh_safety_net(start);
    tab.workspace
        .refresh_safety_net(start + Duration::from_secs(3));
    assert_eq!(media_read(&tab.serve()), 0);
    assert!(tab.workspace.preview_unverified());
    tab.workspace
        .accept(answer(
            &watch,
            Operation::Changed {
                path: path("/project/a"),
            },
        ))
        .unwrap();
    assert_eq!(media_read(&tab.serve()), 0);
    assert_eq!(preview_freshness(&tab), Freshness::Current);
    assert!(!tab.workspace.preview_unverified());
}

/// An SVG a helper without media shows as text is reread as any text is.
#[test]
fn the_safety_net_rereads_an_svg_shown_as_text() {
    for features in [
        None,
        Some(RemoteFeatures::default()),
        Some(RemoteFeatures {
            git_diff: true,
            ..RemoteFeatures::default()
        }),
    ] {
        let mut tab = Tab::new(false);
        if let Some(features) = features {
            tab.workspace.set_features(features);
        }
        tab.folders.push(path("/project/icon.svg"));
        tab.workspace.open_file(path("/project/icon.svg")).unwrap();
        assert_eq!(media_read(&tab.serve()), 0);
        let start = Instant::now();
        tab.workspace.refresh_safety_net(start);
        tab.workspace
            .refresh_safety_net(start + Duration::from_secs(3));
        assert!(tab
            .serve()
            .iter()
            .any(|request| matches!(request.operation, Operation::Refresh { .. })));
        assert_eq!(preview_freshness(&tab), Freshness::Current);
    }
}

/// M4: a mass collapse stays inside the request budget, leaves room for the
/// heartbeat, and every release still goes out.
#[test]
fn a_mass_collapse_releases_every_folder_within_the_request_budget() {
    let mut tab = Tab::new(true);
    let folders: Vec<String> = (0..20).map(|n| format!("/project/m{n:02}")).collect();
    for folder in &folders {
        tab.expand(folder);
        tab.serve();
    }
    assert_eq!(tab.watches.len(), 21);
    for folder in &folders {
        tab.workspace.collapse(&path(folder));
    }
    tab.workspace.reconcile().unwrap();
    // One reconcile: the releases queued are bounded by the budget.
    let budget = IN_FLIGHT_BUDGET;
    assert!(
        tab.workspace.pending_count() <= budget,
        "{} pending",
        tab.workspace.pending_count()
    );
    let mut released = std::collections::HashSet::new();
    for _ in 0..10 {
        let batch = tab.drain();
        assert!(batch.len() <= budget, "{} in one go", batch.len());
        assert!(
            tab.workspace.pending_count() <= budget,
            "{} pending",
            tab.workspace.pending_count()
        );
        if batch.is_empty() {
            break;
        }
        for request in batch {
            if let Operation::UnwatchDir { path } = &request.operation {
                released.insert(path.clone());
            }
            tab.workspace
                .accept(answer(&request, Operation::Ack))
                .unwrap();
        }
        tab.workspace.reconcile().unwrap();
    }
    assert_eq!(released.len(), 20, "every collapsed folder is released");
}

/// m5: a folder under a collapsed one is no longer shown and gives its
/// subscription up with it.
#[test]
fn folders_under_a_collapsed_folder_free_their_subscriptions() {
    let mut tab = Tab::new(true);
    tab.expand("/project/a");
    tab.serve();
    tab.expand("/project/a/b");
    tab.serve();
    assert!(tab.watches.contains_key(&path("/project/a/b")));
    tab.workspace.collapse(&path("/project/a"));
    let sent = tab.serve();
    let released: Vec<_> = sent
        .iter()
        .filter_map(|request| match &request.operation {
            Operation::UnwatchDir { path } => Some(path.clone()),
            _ => None,
        })
        .collect();
    assert!(released.contains(&path("/project/a")));
    assert!(released.contains(&path("/project/a/b")));
}

/// M5: a root that is not a repository costs no Git reads, until one appears.
#[test]
fn a_root_without_a_repository_is_not_asked_about_git() {
    let mut tab = Tab::with(true, false);
    assert!(!tab.workspace.projection().git_root_known);
    past_git_gap();
    tab.changed("/project", "/project/new.txt");
    tab.workspace.reconcile().unwrap();
    assert_eq!(git_requested(&tab.drain()), 0, "no Git read for a change");
    let start = Instant::now();
    tab.workspace.refresh_safety_net(start);
    tab.workspace
        .refresh_safety_net(start + Duration::from_secs(3));
    tab.workspace.reconcile().unwrap();
    assert_eq!(git_requested(&tab.drain()), 0, "nor for the safety net");

    // A `.git` appearing in the root is what starts it.
    tab.changed("/project", "/project/.git");
    tab.workspace.reconcile().unwrap();
    assert_eq!(git_requested(&tab.drain()), 8);
}

/// M5: after a slow Git refresh the next one waits longer than the minimum.
#[test]
fn a_slow_git_refresh_spaces_the_next_one_out() {
    let mut tab = Tab::new(true);
    past_git_gap();
    tab.workspace.refresh_git().unwrap();
    let reads = tab.drain();
    std::thread::sleep(Duration::from_millis(1000));
    for read in &reads {
        let Operation::GitRead { command } = read.operation else {
            continue;
        };
        tab.workspace
            .accept(answer(
                read,
                Operation::GitResult {
                    command,
                    offset: 0,
                    data: Chunk::new(if command == GitRead::ShowToplevel {
                        b"/project\n".to_vec()
                    } else {
                        Vec::new()
                    })
                    .unwrap(),
                    done: true,
                },
            ))
            .unwrap();
    }
    tab.push(&path("/project"), Operation::GitChanged).unwrap();
    // The refresh took about a second: the next one is not due for two, though
    // the minimum gap has long passed.
    std::thread::sleep(Duration::from_millis(700));
    tab.workspace.reconcile().unwrap();
    assert_eq!(git_requested(&tab.drain()), 0);
    std::thread::sleep(Duration::from_millis(600));
    tab.workspace.reconcile().unwrap();
    assert_eq!(git_requested(&tab.drain()), 8);
}

/// m6: a folder whose last read failed is retried by the safety net.
#[test]
fn the_safety_net_retries_a_folder_whose_read_failed() {
    let mut tab = Tab::new(false);
    tab.expand("/project/a");
    let list = tab.workspace.next_command().unwrap();
    tab.workspace
        .accept(answer(
            &list,
            Operation::Error {
                code: ErrorCode::Unavailable,
            },
        ))
        .unwrap();
    assert!(matches!(
        directory(&tab, "/project/a"),
        Freshness::Unavailable(_)
    ));
    let start = Instant::now();
    tab.workspace.refresh_safety_net(start);
    tab.workspace
        .refresh_safety_net(start + Duration::from_secs(3));
    tab.workspace.reconcile().unwrap();
    assert!(listed_in(&tab.drain(), "/project/a"));
}
