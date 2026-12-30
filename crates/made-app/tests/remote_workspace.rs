//! Pure controller/fake-transport evidence; not real SSH/TUI acceptance.
mod in_child;
mod isolated_home;

use isolated_home::bounded_child;
use made_app::remote_workspace::*;
use made_remote::protocol::{
    AuthorityId, Chunk, ClaudeActivity, ClaudeBackgroundEntry, ClaudeListingResult,
    ClaudeSessionInfo, ClaudeSessionSnapshot, DirectoryEntry, EntryKind, ErrorCode, GitRead,
    GrokActivity, GrokEventKind, GrokSessionEvent, GrokSessionInfo, GrokSessionSnapshot, Identity,
    LinkAnswer, LinkBytes, Operation, PreviewKind, RemotePath, TabCapability, WireEnvelope,
    MAX_IN_FLIGHT,
};

thread_local! {
    static ALLOCATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts the allocations of each thread, so that a test can bound the work of
/// what it runs.
struct Counting;

impl Counting {
    fn count() {
        // No thread-local left means that the thread ends: not a test's work.
        let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
    }
}

// SAFETY: every call forwards to `System` unchanged; the counter is a plain
// cell that neither allocates nor has a destructor.
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        Self::count();
        std::alloc::System.alloc(layout)
    }

    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        Self::count();
        std::alloc::System.alloc_zeroed(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        std::alloc::System.dealloc(ptr, layout);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        Self::count();
        std::alloc::System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// What `run` returns and how many allocations it made on this thread.
fn allocations<T>(run: impl FnOnce() -> T) -> (T, usize) {
    let before = ALLOCATIONS.with(std::cell::Cell::get);
    let result = run();
    (result, ALLOCATIONS.with(std::cell::Cell::get) - before)
}

fn path(value: &str) -> RemotePath {
    RemotePath::new(value.as_bytes().to_vec()).unwrap()
}
fn model(authority: u8) -> RemoteWorkspace {
    RemoteWorkspace::new(
        Identity {
            authority: AuthorityId([authority; 16]),
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        },
        path("/project"),
    )
    .unwrap()
}

#[test]
fn an_allowed_outside_root_reads_with_an_explicit_grant() {
    let mut workspace = model(7);
    assert!(workspace.open_file(path("/outside/a.txt")).is_err());
    workspace.set_features(RemoteFeatures {
        editing: true,
        media: true,
        outside_read: true,
        ..RemoteFeatures::default()
    });
    workspace.add_read_root(path("/outside"));
    assert!(workspace.can_read(&path("/outside/a.txt")));
    assert!(!workspace.can_read(&path("/outside-other/a.txt")));
    workspace.open_file(path("/outside/a.txt")).unwrap();
    let preview = workspace.next_command().unwrap();
    assert_eq!(
        preview.operation,
        Operation::Preview {
            path: path("/outside/a.txt"),
            grant: Some(path("/outside")),
        }
    );
    let document = workspace.next_command().unwrap();
    assert_eq!(
        document.operation,
        Operation::DocumentOpen {
            path: path("/outside/a.txt"),
            grant: Some(path("/outside")),
        }
    );
}

#[test]
fn a_link_to_an_allowed_outside_folder_carries_its_grant_and_is_accepted() {
    let mut workspace = model(9);
    workspace.set_features(RemoteFeatures {
        editing: true,
        document_image: true,
        link_resolve: true,
        outside_read: true,
        ..RemoteFeatures::default()
    });
    workspace.add_read_root(path("/outside"));
    workspace
        .follow_link(LinkRequest {
            document: path("/project/docs/guide.md"),
            target: LinkBytes::new(b"../../outside/pic.png").unwrap(),
            owner: None,
            fragment: None,
        })
        .unwrap();
    let request = workspace.next_command().unwrap();
    assert_eq!(
        request.operation,
        Operation::LinkResolve {
            document: path("/project/docs/guide.md"),
            target: LinkBytes::new(b"../../outside/pic.png").unwrap(),
            owner: None,
            grant: Some(path("/outside")),
        }
    );
    let reply = WireEnvelope::new(
        request.identity.clone(),
        request.request_id,
        Operation::LinkResolved {
            document: path("/project/docs/guide.md"),
            target: LinkBytes::new(b"../../outside/pic.png").unwrap(),
            answer: LinkAnswer::File {
                path: path("/outside/pic.png"),
            },
        },
    );
    assert!(matches!(
        workspace.accept(reply).unwrap(),
        Some(RemoteResult::Link {
            answer: LinkAnswer::File { .. },
            ..
        })
    ));
}

#[test]
fn replies_are_scoped_and_partial_preview_is_not_published() {
    let mut a = model(1);
    let mut b = model(2);
    let req = a
        .request(
            Operation::Preview {
                path: path("/project/file"),
                grant: None,
            },
            None,
        )
        .unwrap();
    let response = |identity, offset, bytes: &[u8], done| {
        WireEnvelope::new(
            identity,
            req.request_id,
            Operation::PreviewResult {
                path: path("/project/file"),
                kind: PreviewKind::Text,
                offset,
                data: Chunk::new(bytes.to_vec()).unwrap(),
                done,
            },
        )
    };
    assert!(b
        .accept(response(req.identity.clone(), 0, b"x", true))
        .is_err());
    assert_eq!(
        a.accept(response(req.identity.clone(), 0, b"a", false))
            .unwrap(),
        None
    );
    assert!(
        matches!(a.accept(response(req.identity.clone(), 1, b"b", true)).unwrap(), Some(RemoteResult::Preview { data, .. }) if data == b"ab")
    );
    assert!(a
        .accept(response(req.identity.clone(), 0, b"x", true))
        .is_err());
}

fn reply(request: &WireEnvelope, operation: Operation) -> WireEnvelope {
    WireEnvelope::new(request.identity.clone(), request.request_id, operation)
}
fn empty_snapshot(revision: u64) -> made_bridge::state::SessionSnapshot {
    made_bridge::state::SessionSnapshot {
        revision,
        active_session_id: None,
        tabs_enabled: true,
        view_directory: None,
        sessions: vec![],
    }
}
fn active_snapshot(revision: u64, directory: &str) -> made_bridge::state::SessionSnapshot {
    serde_json::from_value(serde_json::json!({
        "revision": revision, "activeSessionID": "one", "tabsEnabled": true,
        "sessions": [{ "sessionID": "one", "title": "Remote", "active": true, "directory": directory }]
    })).unwrap()
}
/// Protocol responder spy: recognizes only remote protocol verbs. There is no
/// host path resolver/executable fallback in this controller's dependency seam.
fn settle(
    workspace: &mut RemoteWorkspace,
    snapshot: &made_bridge::state::SessionSnapshot,
) -> Vec<WireEnvelope> {
    settle_with_grok(workspace, Some(snapshot), None)
}

/// Protocol responder spy with an optional Grok inventory. `None` OpenCode
/// consumes SessionState requests without replying (integration stays down);
/// `None` Grok answers GrokState with an honest error.
fn settle_with_grok(
    workspace: &mut RemoteWorkspace,
    snapshot: Option<&made_bridge::state::SessionSnapshot>,
    grok: Option<&GrokSessionSnapshot>,
) -> Vec<WireEnvelope> {
    let mut observed = Vec::new();
    for _ in 0..100 {
        let Some(request) = workspace.next_command() else {
            return observed;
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
                entries: vec![],
                truncated: false,
                done: true,
            },
            Operation::GitRead { .. } => Operation::Error {
                code: ErrorCode::Unavailable,
            },
            Operation::SessionState => match snapshot {
                Some(snapshot) => Operation::SessionSnapshot {
                    snapshot: snapshot.clone(),
                },
                None => {
                    observed.push(request);
                    continue;
                }
            },
            Operation::GrokState => match grok {
                Some(snapshot) => Operation::GrokSnapshot {
                    snapshot: snapshot.clone(),
                },
                None => Operation::Error {
                    code: ErrorCode::Unavailable,
                },
            },
            Operation::Watch { path } => Operation::Changed { path: path.clone() },
            Operation::Cancel { .. } => {
                observed.push(request);
                continue;
            }
            _ => panic!("unexpected remote verb"),
        };
        workspace.accept(reply(&request, operation)).unwrap();
        observed.push(request);
    }
    panic!("unbounded command feedback")
}

fn grok_session(
    id: &str,
    cwd: Option<&str>,
    opened_at: u64,
    activity: GrokActivity,
) -> GrokSessionInfo {
    GrokSessionInfo {
        session_id: id.to_owned(),
        cwd: cwd.map(path),
        opened_at,
        activity,
    }
}
fn grok_snapshot(
    revision: u64,
    running: bool,
    sessions: Vec<GrokSessionInfo>,
) -> GrokSessionSnapshot {
    GrokSessionSnapshot {
        revision,
        running,
        hooks_ready: false,
        sessions,
    }
}
fn grok_event_envelope(
    identity: &Identity,
    request_id: u64,
    kind: GrokEventKind,
    session_id: &str,
    cwd: Option<&str>,
    activity: GrokActivity,
) -> WireEnvelope {
    WireEnvelope::new(
        identity.clone(),
        request_id,
        Operation::GrokEvent {
            event: GrokSessionEvent {
                kind,
                session_id: session_id.to_owned(),
                cwd: cwd.map(path),
                activity,
            },
        },
    )
}

#[test]
fn poisoned_stream_duplicate_cross_batch_and_forged_root_are_rejected() {
    let mut workspace = model(1);
    let req = workspace
        .request(
            Operation::List {
                path: path("/project"),
            },
            None,
        )
        .unwrap();
    let batch = |done| {
        reply(
            &req,
            Operation::Listed {
                path: path("/project"),
                entries: vec![DirectoryEntry {
                    path: path("/project/a"),
                    kind: EntryKind::File,
                }],
                truncated: false,
                done,
            },
        )
    };
    assert_eq!(workspace.accept(batch(false)).unwrap(), None);
    assert!(workspace.accept(batch(true)).is_err());
    assert!(workspace.projection().directories.is_empty());
    assert_eq!(workspace.pending_count(), 0);
    let req = workspace
        .request(
            Operation::RootSelect {
                path: path("/chosen"),
            },
            Some(&path("/chosen")),
        )
        .unwrap();
    assert!(workspace
        .accept(reply(
            &req,
            Operation::RootResult {
                requested: path("/chosen"),
                path: path("/arbitrary"),
                generation: 2
            }
        ))
        .is_err());
    assert_eq!(workspace.root(), &path("/project"));
}

#[test]
fn split_utf8_preview_is_complete_only_after_final_reply_and_poison_is_terminal() {
    let mut workspace = model(1);
    workspace.open_preview(path("/project/file")).unwrap();
    let req = workspace.next_command().unwrap();
    let preview = |offset, bytes: &[u8], done| {
        reply(
            &req,
            Operation::PreviewResult {
                path: path("/project/file"),
                kind: PreviewKind::Text,
                offset,
                data: Chunk::new(bytes.to_vec()).unwrap(),
                done,
            },
        )
    };
    workspace.accept(preview(0, &[0xe2], false)).unwrap();
    assert!(workspace
        .projection()
        .preview
        .as_ref()
        .unwrap()
        .data
        .is_empty());
    workspace.accept(preview(1, &[0x82, 0xac], true)).unwrap();
    assert_eq!(
        workspace.projection().preview.as_ref().unwrap().data,
        "€".as_bytes()
    );
    workspace.refresh_preview().unwrap();
    let refresh = workspace.next_command().unwrap();
    assert!(workspace
        .accept(reply(
            &refresh,
            Operation::PreviewResult {
                path: path("/project/file"),
                kind: PreviewKind::Text,
                offset: 1,
                data: Chunk::new(b"x".to_vec()).unwrap(),
                done: true
            }
        ))
        .is_err());
    assert!(workspace
        .accept(reply(
            &refresh,
            Operation::PreviewResult {
                path: path("/project/file"),
                kind: PreviewKind::Text,
                offset: 0,
                data: Chunk::new(b"x".to_vec()).unwrap(),
                done: true
            }
        ))
        .is_err());
}

#[test]
fn root_precedence_shell_keeps_up_while_session_wins_and_focus_is_correlated() {
    let mut workspace = model(1);
    let identity = workspace.identity().clone();
    workspace
        .report_shell_cwd(&identity, path("/shell-a"))
        .unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    assert_eq!(workspace.root(), &path("/shell-a"));
    workspace.refresh_sessions().unwrap();
    settle(&mut workspace, &active_snapshot(2, "/session"));
    assert_eq!(workspace.root(), &path("/session"));
    assert_eq!(workspace.projection().source, RootSource::Session);
    let identity = workspace.identity().clone();
    workspace
        .report_shell_cwd(&identity, path("/shell-c"))
        .unwrap();
    settle(&mut workspace, &active_snapshot(2, "/session"));
    assert_eq!(workspace.root(), &path("/session"));
    assert!(workspace.focus_session("foreign-session").is_err());
    workspace.focus_session("one").unwrap();
    let focus = workspace.next_command().unwrap();
    assert!(workspace
        .accept(reply(
            &focus,
            Operation::FocusResult {
                session_id: "wrong".into(),
                accepted: true
            }
        ))
        .is_err());
    workspace.focus_session("one").unwrap();
    let focus = workspace.next_command().unwrap();
    workspace
        .accept(reply(
            &focus,
            Operation::FocusResult {
                session_id: "one".into(),
                accepted: true,
            },
        ))
        .unwrap();
    assert_eq!(workspace.projection().focus, Some(("one".into(), true)));
    workspace.refresh_sessions().unwrap();
    let mut view = empty_snapshot(3);
    view.view_directory = Some("/view".into());
    settle(&mut workspace, &view);
    assert_eq!(workspace.root(), &path("/view"));
    let identity = workspace.identity().clone();
    workspace
        .integration_changed(&identity, IntegrationState::Unavailable)
        .unwrap();
    // No session state is available, so the independent shell root wins.
    assert_eq!(workspace.connection(), ConnectionState::Connected);
    let select = workspace.next_command().unwrap();
    assert!(
        matches!(select.operation, Operation::RootSelect { ref path } if path == &self::path("/shell-c"))
    );
}

#[test]
fn unavailable_active_root_does_not_expose_unrelated_root_or_disable_transport() {
    let mut workspace = model(1);
    workspace.refresh_sessions().unwrap();
    let state = workspace.next_command().unwrap();
    workspace
        .accept(reply(
            &state,
            Operation::SessionSnapshot {
                snapshot: active_snapshot(1, "/missing"),
            },
        ))
        .unwrap();
    let root = workspace.next_command().unwrap();
    workspace
        .accept(reply(
            &root,
            Operation::Error {
                code: ErrorCode::Unavailable,
            },
        ))
        .unwrap();
    assert_eq!(
        workspace.projection().root_state,
        Freshness::Unavailable(ErrorCode::Unavailable)
    );
    assert!(workspace.projection().directories.is_empty());
    assert_eq!(workspace.connection(), ConnectionState::Connected);
    assert!(workspace.next_command().is_none());
}

#[test]
fn unsolicited_snapshot_events_require_current_identity_and_revision() {
    let mut workspace = model(1);
    let identity = workspace.identity().clone();
    let event = |identity: Identity, revision: u64| {
        WireEnvelope::new(
            identity,
            1,
            Operation::SessionSnapshot {
                snapshot: empty_snapshot(revision),
            },
        )
    };
    let mut foreign = identity.clone();
    foreign.epoch = 2;
    assert!(workspace.accept_session_event(event(foreign, 1)).is_err());
    assert_eq!(workspace.integration(), IntegrationState::Unknown);
    assert_eq!(workspace.pending_count(), 0);

    workspace
        .accept_session_event(event(identity.clone(), 2))
        .unwrap();
    assert_eq!(workspace.integration(), IntegrationState::Connected);
    assert_eq!(
        workspace.projection().sessions.as_ref().unwrap().revision,
        2
    );

    assert!(workspace
        .accept_session_event(event(identity.clone(), 1))
        .is_err());
    assert_eq!(
        workspace.projection().sessions.as_ref().unwrap().revision,
        2,
        "a stale event must not overwrite the accepted snapshot"
    );

    workspace.disconnect();
    assert!(workspace.accept_session_event(event(identity, 3)).is_err());
}

#[test]
fn new_root_clears_preview_and_rejects_pending_generation() {
    let mut workspace = model(1);
    workspace.open_preview(path("/project/a")).unwrap();
    let old_preview = workspace.next_command().unwrap();
    workspace.select_root(path("/next")).unwrap();
    assert!(workspace.projection().preview.is_none());
    assert!(workspace
        .accept(reply(
            &old_preview,
            Operation::PreviewResult {
                path: path("/project/a"),
                kind: PreviewKind::Text,
                offset: 0,
                data: Chunk::new(b"old".to_vec()).unwrap(),
                done: true
            }
        ))
        .is_err());
    settle(&mut workspace, &active_snapshot(1, "/next"));
    assert_eq!(workspace.root(), &path("/next"));
    assert!(workspace.identity().generation > old_preview.identity.generation);
}

#[test]
fn reattach_resnapshots_before_current_and_never_replays_focus_or_preview() {
    let mut workspace = model(1);
    workspace.begin_resnapshot().unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    assert!(!workspace.resnapshot_pending());
    workspace.open_preview(path("/project/a")).unwrap();
    let old_preview = workspace.next_command().unwrap();
    workspace.disconnect();
    assert!(workspace.next_command().is_none());
    assert_eq!(
        workspace.projection().preview.as_ref().unwrap().freshness,
        Freshness::Stale
    );
    workspace.reattach(2).unwrap();
    assert!(workspace.resnapshot_pending());
    assert!(workspace.projection().preview.is_none());
    let commands = settle(&mut workspace, &empty_snapshot(1));
    assert!(commands
        .iter()
        .any(|c| matches!(c.operation, Operation::RootValidate { .. })));
    assert!(commands
        .iter()
        .any(|c| matches!(c.operation, Operation::List { .. })));
    assert!(commands
        .iter()
        .any(|c| matches!(c.operation, Operation::SessionState)));
    assert!(commands.iter().all(|c| !matches!(
        c.operation,
        Operation::Focus { .. }
            | Operation::Preview { .. }
            | Operation::TerminalInput { .. }
            | Operation::UploadBegin { .. }
    )));
    assert!(!workspace.resnapshot_pending());
    assert!(workspace
        .accept(reply(
            &old_preview,
            Operation::Error {
                code: ErrorCode::Io
            }
        ))
        .is_err());
}

#[test]
fn same_path_two_authorities_and_two_same_server_tabs_do_not_alias() {
    let mut a = model(1);
    let mut b = model(2);
    let mut sibling = model(1);
    for (workspace, name) in [
        (&mut a, "/project/a"),
        (&mut b, "/project/b"),
        (&mut sibling, "/project/c"),
    ] {
        workspace.load_directory(path("/project")).unwrap();
        let request = workspace.next_command().unwrap();
        workspace
            .accept(reply(
                &request,
                Operation::Listed {
                    path: path("/project"),
                    entries: vec![DirectoryEntry {
                        path: path(name),
                        kind: EntryKind::File,
                    }],
                    truncated: false,
                    done: true,
                },
            ))
            .unwrap();
    }
    assert_eq!(
        a.projection().directories[&path("/project")].entries[0].path,
        path("/project/a")
    );
    assert_eq!(
        b.projection().directories[&path("/project")].entries[0].path,
        path("/project/b")
    );
    a.disconnect();
    assert_eq!(
        sibling.projection().directories[&path("/project")].freshness,
        Freshness::Current
    );
}

#[test]
fn acknowledged_watch_is_required_and_changes_coalesce_until_reconcile() {
    let mut workspace = model(1);
    let identity = workspace.identity().clone();
    assert!(workspace
        .filesystem_changed(&identity, &path("/project"))
        .is_err());
    workspace.begin_resnapshot().unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    let identity = workspace.identity().clone();
    for _ in 0..1000 {
        workspace
            .filesystem_changed(&identity, &path("/project"))
            .unwrap();
    }
    assert_eq!(workspace.pending_count(), 0);
    assert!(workspace.next_command().is_none());
    workspace.reconcile().unwrap();
    assert!(workspace.pending_count() <= MAX_IN_FLIGHT);
    let mut count = 0;
    while workspace.next_command().is_some() {
        count += 1;
    }
    assert!(count <= MAX_IN_FLIGHT);
    assert!(workspace
        .filesystem_changed(&identity, &path("/outside"))
        .is_err());
}

#[test]
fn git_grouping_uses_remote_bytes_and_filters_subroot_ignored_and_traversal() {
    let mut workspace = model(1);
    workspace.refresh_git().unwrap();
    while let Some(request) = workspace.next_command() {
        let Operation::GitRead { command } = request.operation else {
            panic!()
        };
        let data: &[u8] = match command {
            GitRead::ShowToplevel => b"/project\n",
            GitRead::Branch => b"HEAD\n",
            GitRead::GitDir => b"/project/.git/worktrees/linked\n",
            GitRead::CommonDir => b"/project/.git\n",
            GitRead::CommitId => b"12345678\n",
            GitRead::CommitSubject => b"A commit\n",
            GitRead::WorktreeList => b"",
            GitRead::Status => b"MM a\0UU conflict\0?? raw-\xff\0!! ignored\0 M ../escape\0",
        };
        workspace
            .accept(reply(
                &request,
                Operation::GitResult {
                    command,
                    offset: 0,
                    data: Chunk::new(data.to_vec()).unwrap(),
                    done: true,
                },
            ))
            .unwrap();
    }
    let git = workspace.projection().git_view.as_ref().unwrap();
    assert!(git.detached);
    assert!(git.linked_worktree);
    assert_eq!(git.commit.as_deref(), Some("12345678"));
    assert_eq!(
        git.groups.iter().map(|g| g.title).collect::<Vec<_>>(),
        ["Merge Changes", "Staged Changes", "Changes", "Untracked"]
    );
    assert_eq!(git.groups[3].rows[0].path.as_bytes(), b"/project/raw-\xff");
    assert!(git
        .groups
        .iter()
        .flat_map(|g| &g.rows)
        .all(|row| row.path.is_within(&path("/project"))));
}

#[test]
fn close_deadline_and_offline_close_are_honest_and_do_not_reattach() {
    let mut workspace = model(1);
    workspace.begin_close().unwrap();
    assert_eq!(workspace.close_state(), CloseState::Waiting);
    workspace
        .expire(std::time::Instant::now() + std::time::Duration::from_secs(3))
        .unwrap();
    assert_eq!(workspace.close_state(), CloseState::Unconfirmed);
    assert!(workspace.projection().cleanup_unconfirmed);
    assert!(workspace.reattach(2).is_err());
    let mut offline = model(2);
    offline.disconnect();
    offline.begin_close().unwrap();
    assert_eq!(offline.close_state(), CloseState::Unconfirmed);
    assert!(offline.next_command().is_none());
}

#[test]
fn remote_controller_has_no_host_io_or_native_path_resolution_dependency() {
    let source = include_str!("../src/remote_workspace.rs");
    for forbidden in [
        "std::fs",
        "std::process",
        ".canonicalize(",
        "PathBuf::from(",
        "GitRunner",
    ] {
        assert!(
            !source.contains(forbidden),
            "host capability introduced: {forbidden}"
        );
    }
    let host_path_new = source
        .match_indices("Path::new(")
        .any(|(index, _)| !source[..index].ends_with("Remote"));
    assert!(
        !host_path_new,
        "host Path::new must not interpret a remote path"
    );
}

#[test]
fn disconnect_discards_pending_and_old_epoch_cannot_apply_after_reattach() {
    let mut workspace = model(1);
    let request = workspace
        .request(
            Operation::List {
                path: path("/project"),
            },
            None,
        )
        .unwrap();
    workspace.disconnect();
    assert_eq!(workspace.connection(), ConnectionState::Disconnected);
    assert_eq!(workspace.pending_count(), 0);
    assert!(workspace.reattach(1).is_err());
    workspace.reattach(2).unwrap();
    let reply = WireEnvelope::new(
        request.identity,
        request.request_id,
        Operation::Listed {
            path: path("/project"),
            entries: vec![],
            truncated: false,
            done: true,
        },
    );
    assert!(workspace.accept(reply).is_err());
}

#[test]
fn bounded_requests_and_outside_root_require_explicit_grant() {
    let mut workspace = model(1);
    assert!(workspace
        .request(
            Operation::List {
                path: path("/elsewhere")
            },
            None
        )
        .is_err());
    assert!(workspace
        .request(
            Operation::RootSelect {
                path: path("/elsewhere")
            },
            None
        )
        .is_err());
    // The workspace keeps two of the client's slots free (heartbeat, resize).
    for _ in 0..MAX_IN_FLIGHT - 2 {
        workspace.request(Operation::SessionState, None).unwrap();
    }
    assert!(workspace.request(Operation::SessionState, None).is_err());
}

#[test]
fn root_port_resolution_updates_the_workspace_generation() {
    let mut workspace = model(3);
    let id = workspace.select_root(path("/project/src")).unwrap();
    assert_eq!(
        workspace.projection().requested_root.as_ref(),
        Some(&path("/project/src"))
    );
    let command = workspace.next_command().unwrap();
    assert_eq!(command.request_id, id);
    let mut identity = command.identity.clone();
    identity.generation = 2;
    let resolution = made_remote::protocol::RootResolution {
        identity,
        request_id: id,
        result: Ok(path("/project/src")),
        generation: 2,
    };
    let result = workspace.accept_root(resolution).unwrap();
    assert!(matches!(result, Some(RemoteResult::Root(root)) if root == path("/project/src")));
    assert_eq!(workspace.identity().generation, 2);
    assert_eq!(workspace.root(), &path("/project/src"));
    assert!(workspace.projection().requested_root.is_none());
    let mut listed = false;
    let mut git = false;
    while let Some(request) = workspace.next_command() {
        match request.operation {
            Operation::List { path: listed_path } => {
                listed |= listed_path == path("/project/src");
            }
            Operation::GitRead { .. } => git = true,
            _ => {}
        }
    }
    assert!(listed, "accepted root must list the new root");
    assert!(git, "accepted root must refresh Git");
}

fn accept_git(workspace: &mut RemoteWorkspace, status: Result<&[u8], ErrorCode>) {
    for _ in 0..8 {
        let Some(request) = workspace.next_command() else {
            break;
        };
        let Operation::GitRead { command } = request.operation else {
            panic!("expected GitRead");
        };
        let data: &[u8] = match command {
            GitRead::ShowToplevel => b"/project\n",
            GitRead::Branch => b"main\n",
            GitRead::GitDir => b"/project/.git\n",
            GitRead::CommonDir => b"/project/.git\n",
            GitRead::WorktreeList => b"",
            GitRead::CommitId => b"12345678\n",
            GitRead::CommitSubject => b"Subject\n",
            GitRead::Status => match status {
                Ok(data) => data,
                Err(code) => {
                    workspace
                        .accept(reply(&request, Operation::Error { code }))
                        .unwrap();
                    continue;
                }
            },
        };
        workspace
            .accept(reply(
                &request,
                Operation::GitResult {
                    command,
                    offset: 0,
                    data: Chunk::new(data.to_vec()).unwrap(),
                    done: true,
                },
            ))
            .unwrap();
    }
}

#[test]
fn disconnect_clears_a_pending_requested_root() {
    let mut workspace = model(1);
    workspace.select_root(path("/project/next")).unwrap();
    assert!(workspace.projection().requested_root.is_some());
    workspace.disconnect();
    assert!(workspace.projection().requested_root.is_none());
}

#[test]
fn git_failure_keeps_the_last_complete_view_and_marks_missing_status() {
    let mut workspace = model(1);
    workspace.refresh_git().unwrap();
    accept_git(&mut workspace, Ok(b" M file\0"));
    let view = workspace.projection().git_view.as_ref().unwrap();
    assert!(view.has_status);
    assert_eq!(view.groups.len(), 1);
    assert_eq!(view.groups[0].rows.len(), 1);

    workspace.refresh_git().unwrap();
    accept_git(&mut workspace, Err(ErrorCode::Unavailable));
    let view = workspace.projection().git_view.as_ref().unwrap();
    assert!(view.has_status);
    assert_eq!(view.branch.as_deref(), Some("main"));
    assert_eq!(view.groups.len(), 1);
    assert_eq!(view.groups[0].rows.len(), 1);

    let mut fresh = model(2);
    fresh.refresh_git().unwrap();
    accept_git(&mut fresh, Err(ErrorCode::Unavailable));
    let view = fresh.projection().git_view.as_ref().unwrap();
    assert!(!view.has_status);
    assert!(view.groups.is_empty());
    assert_eq!(
        view.freshness,
        Freshness::Unavailable(ErrorCode::Unavailable)
    );
}

#[test]
fn entering_git_refreshes_even_when_current_and_dedupes_in_flight() {
    let mut workspace = model(1);
    workspace.refresh_git().unwrap();
    assert_eq!(workspace.projection().git.len(), 8);
    // A second entry while the first refresh is in flight queues nothing.
    workspace.refresh_git_if_idle().unwrap();
    assert_eq!(workspace.projection().git.len(), 8);

    accept_git(&mut workspace, Ok(b""));
    assert_eq!(
        workspace.projection().git_view.as_ref().unwrap().freshness,
        Freshness::Current
    );
    workspace.refresh_git_if_idle().unwrap();
    let request = workspace.next_command().expect("fresh GitRead");
    assert!(matches!(request.operation, Operation::GitRead { .. }));
    assert!(workspace
        .projection()
        .git
        .iter()
        .any(|git| git.freshness == Freshness::Loading));
}

#[test]
fn git_selection_is_independent_and_preview_does_not_move_tree_selection() {
    let mut workspace = model(1);
    let tree = path("/project/tree");
    let git = path("/project/git");
    let preview = path("/project/preview");
    workspace.select(tree.clone()).unwrap();
    workspace.select_git(git.clone()).unwrap();
    assert_eq!(workspace.projection().selected.as_ref(), Some(&tree));
    assert_eq!(workspace.projection().git_selected.as_ref(), Some(&git));
    workspace.open_preview(preview).unwrap();
    assert_eq!(workspace.projection().selected.as_ref(), Some(&tree));
    assert_eq!(workspace.projection().git_selected.as_ref(), Some(&git));
}

#[test]
fn root_listing_error_closes_the_open_preview() {
    let mut workspace = model(1);
    workspace.open_preview(path("/project/file")).unwrap();
    workspace.load_directory(path("/project")).unwrap();
    let request = loop {
        let request = workspace.next_command().expect("list request");
        if matches!(request.operation, Operation::List { .. }) {
            break request;
        }
    };
    workspace
        .accept(reply(
            &request,
            Operation::Error {
                code: ErrorCode::Unavailable,
            },
        ))
        .unwrap();
    assert!(workspace.projection().preview.is_none());
    assert_eq!(
        workspace
            .projection()
            .directories
            .get(&path("/project"))
            .unwrap()
            .freshness,
        Freshness::Unavailable(ErrorCode::Unavailable)
    );
}

#[test]
fn full_pending_queue_transition_drops_old_work_without_cancel_frames() {
    let mut workspace = model(1);
    workspace.refresh_git().unwrap();
    let id = workspace.select_root(path("/project/next")).unwrap();
    let mut commands = Vec::new();
    while let Some(command) = workspace.next_command() {
        commands.push(command);
    }
    assert_eq!(commands.len(), 1, "old work must be dropped silently");
    assert_eq!(commands[0].request_id, id);
    assert!(matches!(
        commands[0].operation,
        Operation::RootSelect { path: ref selected } if selected == &path("/project/next")
    ));
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command.operation, Operation::Cancel { .. })),
        "transition must not enqueue one Cancel per old pending request"
    );
}

#[test]
fn grok_push_never_consumes_pending_work_even_by_numeric_id() {
    let mut workspace = model(1);
    workspace.begin_resnapshot().unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    // One pending List whose request id the push will numerically reuse.
    let list_id = workspace.load_directory(path("/project")).unwrap();
    let pending_before = workspace.pending_count();

    let identity = workspace.identity().clone();
    workspace
        .accept_grok_push(WireEnvelope::new(
            identity,
            list_id,
            Operation::GrokSnapshot {
                snapshot: grok_snapshot(1, true, vec![]),
            },
        ))
        .expect("a current-attach Grok push applies without a workspace mapping");
    assert!(workspace.projection().grok.is_some());
    assert_eq!(
        workspace.pending_count(),
        pending_before,
        "a Grok push must not consume or poison a numeric-equal pending request"
    );
    // The pending List itself is still the queued correlated request.
    let request = workspace.next_command().expect("the List stays queued");
    assert_eq!(request.request_id, list_id);
    assert!(matches!(request.operation, Operation::List { .. }));

    // The correlated reply for that pending request still applies afterwards.
    let reply = WireEnvelope::new(
        request.identity.clone(),
        list_id,
        Operation::Listed {
            path: path("/project"),
            entries: vec![],
            truncated: false,
            done: true,
        },
    );
    workspace
        .accept(reply)
        .expect("the correlated List reply applies");
    assert!(
        workspace.pending_count() < pending_before,
        "the answered request must complete normally"
    );
}

#[test]
fn grok_hook_tier_comes_only_from_a_current_snapshot_or_hook_event() {
    let mut workspace = model(1);
    assert_eq!(workspace.grok_hooks_ready(), None);

    // An authenticated idle event proves the hook tier even before the first
    // snapshot; no non-idle activity inference is needed.
    workspace
        .accept_grok_event(grok_event_envelope(
            &workspace.identity().clone(),
            1,
            GrokEventKind::SessionStart,
            "idle",
            None,
            GrokActivity::Idle,
        ))
        .unwrap();
    assert_eq!(workspace.grok_hooks_ready(), Some(true));

    workspace.begin_resnapshot().unwrap();
    assert_eq!(workspace.grok_hooks_ready(), None);
    let identity = workspace.identity().clone();
    workspace
        .accept_grok_push(WireEnvelope::new(
            identity.clone(),
            2,
            Operation::GrokSnapshot {
                snapshot: grok_snapshot(1, true, vec![]),
            },
        ))
        .unwrap();
    assert_eq!(workspace.grok_hooks_ready(), Some(false));

    // An equal revision cannot replace the already accepted tier.
    let mut duplicate = grok_snapshot(1, true, vec![]);
    duplicate.hooks_ready = true;
    workspace
        .accept_grok_push(WireEnvelope::new(
            identity.clone(),
            3,
            Operation::GrokSnapshot {
                snapshot: duplicate,
            },
        ))
        .unwrap();
    assert_eq!(workspace.grok_hooks_ready(), Some(false));

    let mut ready = grok_snapshot(2, true, vec![]);
    ready.hooks_ready = true;
    workspace
        .accept_grok_push(WireEnvelope::new(
            identity,
            4,
            Operation::GrokSnapshot { snapshot: ready },
        ))
        .unwrap();
    assert_eq!(workspace.grok_hooks_ready(), Some(true));
    workspace.disconnect();
    assert_eq!(workspace.grok_hooks_ready(), None);
}

#[test]
fn grok_root_sits_below_opencode_and_above_shell_with_honest_lifecycle() {
    let mut workspace = model(1);
    let identity = workspace.identity().clone();
    workspace
        .report_shell_cwd(&identity, path("/shell-a"))
        .unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    assert_eq!(workspace.root(), &path("/shell-a"));

    // A living sessionless Grok process never moves the root.
    let sessionless = grok_snapshot(1, true, vec![]);
    workspace.refresh_grok().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&sessionless));
    assert_eq!(workspace.root(), &path("/shell-a"));
    let state = workspace.projection().grok.as_ref().unwrap();
    assert!(state.running && state.sessions.is_empty());

    // The owned session's cwd wins over the validated shell cwd.
    let inventory = grok_snapshot(
        2,
        true,
        vec![grok_session("a", Some("/grok-a"), 7, GrokActivity::Idle)],
    );
    workspace.refresh_grok().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&inventory));
    assert_eq!(workspace.root(), &path("/grok-a"));
    assert_eq!(workspace.projection().source, RootSource::Grok);

    // A connected OpenCode session stays authoritative above Grok.
    workspace.refresh_sessions().unwrap();
    settle_with_grok(
        &mut workspace,
        Some(&active_snapshot(2, "/session")),
        Some(&inventory),
    );
    assert_eq!(workspace.root(), &path("/session"));
    assert_eq!(workspace.projection().source, RootSource::Session);

    // OpenCode yields; the Grok slot retakes the root above the shell.
    let identity = workspace.identity().clone();
    workspace
        .integration_changed(&identity, IntegrationState::Unavailable)
        .unwrap();
    settle_with_grok(&mut workspace, None, None);
    assert_eq!(workspace.root(), &path("/grok-a"));
    assert_eq!(workspace.projection().source, RootSource::Grok);

    // The last owned session ends; the shell cwd is restored honestly.
    workspace.refresh_grok().unwrap();
    let ended = grok_snapshot(3, false, vec![]);
    settle_with_grok(&mut workspace, None, Some(&ended));
    assert_eq!(workspace.root(), &path("/shell-a"));
    assert_eq!(workspace.projection().source, RootSource::Shell);
    assert!(workspace
        .projection()
        .grok
        .as_ref()
        .is_some_and(|state| state.sessions.is_empty()));
}

#[test]
fn grok_newest_attachment_wins_prompts_move_and_inventory_does_not_steal_back() {
    let mut workspace = model(1);
    let inventory = grok_snapshot(
        2,
        true,
        vec![
            grok_session("older", Some("/older"), 1, GrokActivity::Idle),
            grok_session("newer", Some("/newer"), 2, GrokActivity::Idle),
            grok_session("attached", Some("/attached"), 3, GrokActivity::Idle),
        ],
    );
    // The newest attachment moves the explorer (A).
    workspace.refresh_grok().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&inventory));
    assert_eq!(workspace.root(), &path("/attached"));

    // A prompt in the older owned session moves immediately (B)...
    workspace
        .accept_grok_event(grok_event_envelope(
            &workspace.identity().clone(),
            9,
            GrokEventKind::Prompt,
            "older",
            Some("/older"),
            GrokActivity::Working,
        ))
        .unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    assert_eq!(workspace.root(), &path("/older"));
    assert_eq!(workspace.projection().source, RootSource::Grok);
    assert_eq!(
        workspace.projection().grok.as_ref().unwrap().sessions[0].activity,
        GrokActivity::Working
    );

    // ...and the unchanged newest attachment must not steal the root back.
    workspace.refresh_grok().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&inventory));
    assert_eq!(workspace.root(), &path("/older"));

    // A new attachment moves once more (C): repeated A→B→C keeps working.
    let attached = grok_snapshot(
        3,
        true,
        vec![
            grok_session("older", Some("/older"), 1, GrokActivity::Idle),
            grok_session("attached", Some("/attached"), 3, GrokActivity::Idle),
            grok_session("fresh", Some("/fresh"), 4, GrokActivity::Idle),
        ],
    );
    workspace.refresh_grok().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&attached));
    assert_eq!(workspace.root(), &path("/fresh"));

    // Ending the followed session keeps the root while others remain.
    workspace
        .accept_grok_event(grok_event_envelope(
            &workspace.identity().clone(),
            10,
            GrokEventKind::SessionEnd,
            "fresh",
            None,
            GrokActivity::Idle,
        ))
        .unwrap();
    assert_eq!(workspace.root(), &path("/fresh"));
    workspace
        .accept_grok_event(grok_event_envelope(
            &workspace.identity().clone(),
            11,
            GrokEventKind::SessionEnd,
            "attached",
            None,
            GrokActivity::Idle,
        ))
        .unwrap();
    assert_eq!(workspace.root(), &path("/fresh"));
    // The last owned session ending returns to the launch fallback.
    workspace
        .accept_grok_event(grok_event_envelope(
            &workspace.identity().clone(),
            12,
            GrokEventKind::SessionEnd,
            "older",
            None,
            GrokActivity::Idle,
        ))
        .unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    assert_eq!(workspace.root(), &path("/project"));
    assert_eq!(workspace.projection().source, RootSource::Launch);
}

#[test]
fn grok_events_require_current_attachment_and_never_consume_pending_work() {
    let mut workspace = model(1);
    let identity = workspace.identity().clone();
    workspace.begin_resnapshot().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    let inventory = grok_snapshot(
        1,
        true,
        vec![grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle)],
    );
    workspace.refresh_grok().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&inventory));
    assert_eq!(workspace.root(), &path("/grok-a"));

    // A disconnected transport cannot mutate Grok state.
    workspace.disconnect();
    assert!(workspace
        .accept_grok_event(grok_event_envelope(
            &identity,
            1,
            GrokEventKind::Prompt,
            "a",
            Some("/grok-b"),
            GrokActivity::Working
        ))
        .is_err());
    assert!(workspace.projection().grok.is_none());
    workspace.reattach(2).unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    // Neither can a foreign epoch or a non-Grok envelope.
    let mut foreign = workspace.identity().clone();
    foreign.epoch = 3;
    assert!(workspace
        .accept_grok_event(grok_event_envelope(
            &foreign,
            1,
            GrokEventKind::Prompt,
            "a",
            Some("/grok-b"),
            GrokActivity::Working
        ))
        .is_err());
    assert!(workspace
        .accept_grok_event(WireEnvelope::new(
            workspace.identity().clone(),
            1,
            Operation::SessionState
        ))
        .is_err());

    // Re-establish the projection; an event never consumes pending work.
    workspace.refresh_grok().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&inventory));
    assert_eq!(workspace.root(), &path("/grok-a"));
    let list = workspace
        .request(
            Operation::List {
                path: path("/grok-a"),
            },
            None,
        )
        .unwrap();
    workspace
        .accept_grok_event(grok_event_envelope(
            &workspace.identity().clone(),
            list.request_id,
            GrokEventKind::Error,
            "a",
            None,
            GrokActivity::Attention,
        ))
        .unwrap();
    assert_eq!(
        workspace.pending_count(),
        1,
        "an event must not consume a numerically equal pending request"
    );
    assert_eq!(
        workspace.projection().grok.as_ref().unwrap().sessions[0].activity,
        GrokActivity::Attention
    );
    workspace
        .accept(reply(
            &list,
            Operation::Listed {
                path: path("/grok-a"),
                entries: vec![],
                truncated: false,
                done: true,
            },
        ))
        .unwrap();
    assert_eq!(workspace.pending_count(), 0);
}

#[test]
fn grok_state_replies_are_correlated_revision_gated_and_honest_on_error() {
    let mut workspace = model(1);
    workspace.begin_resnapshot().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    let inventory = grok_snapshot(
        1,
        true,
        vec![grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle)],
    );

    // A GrokSnapshot bound to another request id is rejected without state.
    workspace.refresh_grok().unwrap();
    let state = workspace.next_command().unwrap();
    assert!(matches!(state.operation, Operation::GrokState));
    let mut forged = reply(
        &state,
        Operation::GrokSnapshot {
            snapshot: inventory.clone(),
        },
    );
    forged.request_id = state.request_id + 1;
    assert!(workspace.accept(forged).is_err());
    assert_eq!(
        workspace.pending_count(),
        1,
        "a foreign reply id must not consume the pending GrokState"
    );
    // The correctly correlated reply owns its pending request and moves the root.
    workspace
        .accept(reply(
            &state,
            Operation::GrokSnapshot {
                snapshot: inventory.clone(),
            },
        ))
        .unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    assert_eq!(workspace.pending_count(), 0);
    assert_eq!(workspace.root(), &path("/grok-a"));

    // A lower revision cannot overwrite the projection or move the root.
    let newer = grok_snapshot(
        2,
        true,
        vec![grok_session("b", Some("/grok-b"), 5, GrokActivity::Idle)],
    );
    workspace.refresh_grok().unwrap();
    let state = workspace.next_command().unwrap();
    workspace
        .accept(reply(&state, Operation::GrokSnapshot { snapshot: newer }))
        .unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    assert_eq!(workspace.root(), &path("/grok-b"));
    workspace.refresh_grok().unwrap();
    let state = workspace.next_command().unwrap();
    assert!(workspace
        .accept(reply(
            &state,
            Operation::GrokSnapshot {
                snapshot: inventory
            }
        ))
        .is_err());
    assert_eq!(workspace.projection().grok.as_ref().unwrap().revision, 2);

    // An equal revision is a refresh completion, not a new move.
    workspace.refresh_grok().unwrap();
    let state = workspace.next_command().unwrap();
    workspace
        .accept(reply(
            &state,
            Operation::GrokSnapshot {
                snapshot: grok_snapshot(
                    2,
                    true,
                    vec![grok_session("b", Some("/grok-b"), 5, GrokActivity::Idle)],
                ),
            },
        ))
        .unwrap();
    assert!(workspace.next_command().is_none());
    assert_eq!(workspace.root(), &path("/grok-b"));

    // A GrokState error clears the projection honestly without touching the
    // OpenCode integration state, and the root falls back.
    let integration_before = workspace.integration();
    workspace.refresh_grok().unwrap();
    let state = workspace.next_command().unwrap();
    workspace
        .accept(reply(
            &state,
            Operation::Error {
                code: ErrorCode::Unavailable,
            },
        ))
        .unwrap();
    assert!(workspace.projection().grok.is_none());
    assert_eq!(workspace.integration(), integration_before);
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    assert_eq!(workspace.root(), &path("/project"));
    assert_eq!(workspace.projection().source, RootSource::Launch);
}

#[test]
fn reconnect_discards_previous_epoch_grok_state_and_resnapshots() {
    let mut workspace = model(1);
    let old_identity = workspace.identity().clone();
    workspace.begin_resnapshot().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    let inventory = grok_snapshot(
        4,
        true,
        vec![grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle)],
    );
    workspace.refresh_grok().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&inventory));
    assert_eq!(workspace.root(), &path("/grok-a"));

    // Disconnect clears the projection and the follow state.
    workspace.disconnect();
    assert!(workspace.projection().grok.is_none());
    workspace.reattach(2).unwrap();
    // A previous-attachment event cannot mutate the fresh epoch.
    assert!(workspace
        .accept_grok_event(grok_event_envelope(
            &old_identity,
            3,
            GrokEventKind::Prompt,
            "a",
            Some("/grok-a"),
            GrokActivity::Working
        ))
        .is_err());
    // The fresh-epoch snapshot re-establishes the root from a clean gate.
    let fresh = grok_snapshot(
        1,
        true,
        vec![grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle)],
    );
    workspace.refresh_grok().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&fresh));
    assert_eq!(workspace.root(), &path("/grok-a"));
    assert_eq!(workspace.projection().source, RootSource::Grok);
    assert_eq!(workspace.projection().grok.as_ref().unwrap().revision, 1);
}

#[test]
fn grok_session_start_moves_before_the_first_inventory_snapshot() {
    let mut workspace = model(1);
    workspace.begin_resnapshot().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    let identity = workspace.identity().clone();
    workspace
        .accept_grok_event(grok_event_envelope(
            &identity,
            5,
            GrokEventKind::SessionStart,
            "live",
            Some("/started"),
            GrokActivity::Idle,
        ))
        .unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    assert_eq!(workspace.root(), &path("/started"));
    assert_eq!(workspace.projection().source, RootSource::Grok);

    // The inventory confirms the session afterwards without stealing the root.
    let inventory = grok_snapshot(
        1,
        true,
        vec![grok_session(
            "live",
            Some("/started"),
            9,
            GrokActivity::Idle,
        )],
    );
    workspace.refresh_grok().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&inventory));
    assert_eq!(workspace.root(), &path("/started"));
    assert_eq!(
        workspace.projection().grok.as_ref().unwrap().sessions[0].opened_at,
        9
    );
}

#[test]
fn pre_attach_failure_projects_a_bounded_unavailable_tree() {
    let mut workspace = model(1);
    workspace.load_directory(path("/project")).unwrap();
    assert!(!workspace.projection().directories.is_empty());
    let revision = workspace.projection().revision;

    workspace.project_unavailable(ErrorCode::Unavailable);
    let projection = workspace.projection();
    assert!(matches!(
        projection.root_state,
        Freshness::Unavailable(ErrorCode::Unavailable)
    ));
    assert!(
        projection.directories.is_empty(),
        "a failure must not keep a partial tree"
    );
    assert!(projection.expanded.is_empty());
    assert!(projection.preview.is_none());
    assert_ne!(projection.revision, revision);
}

#[test]
fn grok_cwd_is_used_byte_exact_and_granted_like_any_remote_report() {
    // A cwd outside the launch root is selected exactly as reported; the
    // server validates the path, never the host filesystem.
    let mut workspace = model(1);
    workspace.begin_resnapshot().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    let inventory = grok_snapshot(
        1,
        true,
        vec![grok_session(
            "a",
            Some("/srv/odd-name."),
            1,
            GrokActivity::Idle,
        )],
    );
    workspace.refresh_grok().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&inventory));
    assert_eq!(workspace.root(), &path("/srv/odd-name."));
    assert_eq!(workspace.projection().source, RootSource::Grok);
}

#[test]
fn codex_session_switches_the_remote_root_and_stale_state_cannot_steal_it() {
    use made_remote::protocol::{
        CodexSessionInfo, CodexSessionSnapshot, CodexSetup, ProtocolError,
    };

    let mut workspace = model(1);
    let other = model(1);
    workspace.begin_resnapshot().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    let event = |identity: &Identity, revision, directory: Option<&str>| {
        WireEnvelope::new(
            identity.clone(),
            100,
            Operation::CodexEvent {
                snapshot: CodexSessionSnapshot {
                    revision,
                    setup: CodexSetup::Available,
                    session: directory.map(|directory| CodexSessionInfo {
                        hooks_observed: true,
                        cwd: path(directory),
                        title: Some("Selected session".to_owned()),
                        working: true,
                    }),
                    session_id: None,
                },
            },
        )
    };
    let identity = workspace.identity().clone();
    assert_eq!(
        workspace.accept_codex(event(other.identity(), 1, Some("/foreign"))),
        Err(ProtocolError::Identity)
    );
    workspace
        .accept_codex(event(&identity, 1, Some("/first")))
        .unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    assert_eq!(workspace.root(), &path("/first"));
    assert_eq!(workspace.projection().source, RootSource::Codex);

    workspace
        .accept_codex(event(&identity, 2, Some("/resumed")))
        .unwrap();
    let requests = settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    assert_eq!(workspace.root(), &path("/resumed"));
    assert!(requests
        .iter()
        .any(|request| matches!(request.operation, Operation::GitRead { .. })));
    assert_eq!(
        workspace.accept_codex(event(&identity, 1, Some("/first"))),
        Err(ProtocolError::Identity)
    );

    workspace.accept_codex(event(&identity, 3, None)).unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), None);
    assert_eq!(workspace.root(), &path("/project"));
    workspace.disconnect();
    assert!(workspace.projection().codex.is_none());
}

fn claude_session(id: &str, pid: u32, cwd: Option<&str>, recency: u64) -> ClaudeSessionInfo {
    ClaudeSessionInfo {
        session_id: id.to_owned(),
        pid,
        cwd: cwd.map(path),
        activity: ClaudeActivity::Idle,
        title: String::new(),
        recency,
        nested: false,
    }
}
fn claude_frame(identity: &Identity, request_id: u64, operation: Operation) -> WireEnvelope {
    WireEnvelope::new(identity.clone(), request_id, operation)
}
fn claude_event(revision: u64, sessions: Vec<ClaudeSessionInfo>) -> Operation {
    Operation::ClaudeEvent {
        snapshot: ClaudeSessionSnapshot {
            revision,
            hooks_available: true,
            sessions,
        },
    }
}
fn claude_listing(revision: u64, background: &[(&str, &str)]) -> Operation {
    Operation::ClaudeListing {
        listing: ClaudeListingResult {
            revision,
            background: background
                .iter()
                .map(|(name, cwd)| ClaudeBackgroundEntry {
                    name: (*name).to_owned(),
                    cwd: path(cwd),
                    session_id: String::new(),
                })
                .collect(),
        },
    }
}

#[test]
fn claude_relay_is_accepted_only_for_the_owning_tab_current_epoch_and_newer_revision() {
    let mut workspace = model(1);
    let identity = workspace.identity().clone();
    assert!(workspace.projection().claude.is_none());
    assert_eq!(workspace.claude_hooks_available(), None);

    // Another tab and a previous epoch are rejected without effect.
    let other = model(1).identity().clone();
    assert!(workspace
        .accept_claude(claude_frame(&other, 1, claude_event(1, vec![])))
        .is_err());
    let mut stale_epoch = identity.clone();
    stale_epoch.epoch = 0;
    assert!(workspace
        .accept_claude(claude_frame(&stale_epoch, 1, claude_event(1, vec![])))
        .is_err());
    assert!(workspace.projection().claude.is_none());

    // The deferred state reply and pushes apply by revision; Claude Code
    // state is not filesystem-generation scoped.
    let mut moved = identity.clone();
    moved.generation += 3;
    workspace
        .accept_claude(claude_frame(
            &moved,
            7,
            Operation::ClaudeSnapshot {
                snapshot: ClaudeSessionSnapshot {
                    revision: 2,
                    hooks_available: true,
                    sessions: vec![claude_session("a", 40, Some("/claude-a"), 1)],
                },
            },
        ))
        .unwrap();
    assert_eq!(workspace.claude_hooks_available(), Some(true));
    assert_eq!(workspace.projection().claude.as_ref().unwrap().revision, 2);

    // A late or duplicated item does not apply again.
    assert!(workspace
        .accept_claude(claude_frame(&identity, 1, claude_event(1, vec![])))
        .is_err());
    workspace
        .accept_claude(claude_frame(&identity, 1, claude_event(2, vec![])))
        .unwrap();
    assert_eq!(
        workspace
            .projection()
            .claude
            .as_ref()
            .unwrap()
            .sessions
            .len(),
        1,
        "an equal revision is a duplicate and changes nothing"
    );
    workspace
        .accept_claude(claude_frame(&identity, 1, claude_event(3, vec![])))
        .unwrap();
    assert!(workspace
        .projection()
        .claude
        .as_ref()
        .unwrap()
        .sessions
        .is_empty());

    // A listing is handed out once.
    workspace
        .accept_claude(claude_frame(
            &identity,
            1,
            claude_listing(4, &[("Spec task", "/bg")]),
        ))
        .unwrap();
    let listing = workspace.take_claude_listing().unwrap();
    assert_eq!(listing.background[0].cwd, path("/bg"));
    assert!(workspace.take_claude_listing().is_none());
    workspace
        .accept_claude(claude_frame(
            &identity,
            1,
            claude_listing(4, &[("Spec task", "/bg")]),
        ))
        .unwrap();
    assert!(
        workspace.take_claude_listing().is_none(),
        "a duplicated listing is not applied twice"
    );
    assert!(workspace
        .accept_claude(claude_frame(&identity, 1, claude_listing(3, &[])))
        .is_err());

    // Corrupt or oversized items fail bounded and change nothing.
    let mut long_title = claude_session("b", 41, None, 2);
    long_title.title = "x".repeat(made_remote::protocol::MAX_CLAUDE_TITLE_CHARS + 1);
    assert!(workspace
        .accept_claude(claude_frame(
            &identity,
            1,
            claude_event(9, vec![long_title])
        ))
        .is_err());
    let crowded: Vec<(String, String)> = (0..=made_remote::protocol::MAX_CLAUDE_BACKGROUND)
        .map(|index| (format!("n{index}"), format!("/bg{index}")))
        .collect();
    let crowded: Vec<(&str, &str)> = crowded
        .iter()
        .map(|(name, cwd)| (name.as_str(), cwd.as_str()))
        .collect();
    assert!(workspace
        .accept_claude(claude_frame(&identity, 1, claude_listing(10, &crowded)))
        .is_err());
    assert!(workspace
        .accept_claude(claude_frame(
            &identity,
            1,
            Operation::GrokSnapshot {
                snapshot: grok_snapshot(11, true, vec![]),
            },
        ))
        .is_err());
    assert_eq!(workspace.projection().claude.as_ref().unwrap().revision, 3);
    assert!(workspace.take_claude_listing().is_none());
}

#[test]
fn claude_push_never_consumes_pending_work_even_by_numeric_id() {
    let mut workspace = model(1);
    workspace.begin_resnapshot().unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    let list_id = workspace.load_directory(path("/project")).unwrap();
    let pending = workspace.pending_count();
    let identity = workspace.identity().clone();
    workspace
        .accept_claude(claude_frame(&identity, list_id, claude_event(1, vec![])))
        .unwrap();
    assert_eq!(workspace.pending_count(), pending);
    assert_eq!(workspace.next_command().unwrap().request_id, list_id);
}

#[test]
fn claude_root_sits_below_opencode_and_above_grok_and_each_is_retained() {
    let mut workspace = model(1);
    let identity = workspace.identity().clone();
    workspace
        .report_shell_cwd(&identity, path("/shell-a"))
        .unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    let inventory = grok_snapshot(
        1,
        true,
        vec![grok_session("g", Some("/grok-a"), 1, GrokActivity::Idle)],
    );
    workspace.refresh_grok().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&inventory));
    assert_eq!(workspace.root(), &path("/grok-a"));

    // Claude Code holds the root over Grok; Grok is retained under it.
    workspace.set_claude_root(Some(path("/claude-a"))).unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&inventory));
    assert_eq!(workspace.root(), &path("/claude-a"));
    assert_eq!(workspace.projection().source, RootSource::Claude);
    workspace.set_claude_root(None).unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(1)), Some(&inventory));
    assert_eq!(workspace.root(), &path("/grok-a"));
    assert_eq!(workspace.projection().source, RootSource::Grok);

    // OpenCode outranks Claude Code, whose directory is retained under it.
    workspace.refresh_sessions().unwrap();
    settle_with_grok(
        &mut workspace,
        Some(&active_snapshot(2, "/opencode")),
        Some(&inventory),
    );
    assert_eq!(workspace.root(), &path("/opencode"));
    workspace.set_claude_root(Some(path("/claude-b"))).unwrap();
    settle_with_grok(
        &mut workspace,
        Some(&active_snapshot(2, "/opencode")),
        Some(&inventory),
    );
    assert_eq!(workspace.root(), &path("/opencode"));
    assert_eq!(workspace.projection().source, RootSource::Session);
    workspace.refresh_sessions().unwrap();
    settle_with_grok(&mut workspace, Some(&empty_snapshot(3)), Some(&inventory));
    assert_eq!(workspace.root(), &path("/claude-b"));
    assert_eq!(workspace.projection().source, RootSource::Claude);
}

#[test]
fn a_claude_directory_rejected_by_the_server_does_not_move_the_explorer() {
    let mut workspace = model(1);
    let identity = workspace.identity().clone();
    workspace
        .report_shell_cwd(&identity, path("/shell-a"))
        .unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    assert_eq!(workspace.root(), &path("/shell-a"));

    workspace.set_claude_root(Some(path("/missing"))).unwrap();
    let select = workspace.next_command().unwrap();
    assert!(matches!(
        &select.operation,
        Operation::RootSelect { path: selected } if selected == &path("/missing")
    ));
    workspace
        .accept(reply(
            &select,
            Operation::Error {
                code: ErrorCode::Unavailable,
            },
        ))
        .unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    assert_eq!(workspace.root(), &path("/shell-a"));
    assert_eq!(workspace.projection().source, RootSource::Shell);
    assert_eq!(workspace.projection().root_state, Freshness::Current);
    // The same rejected directory is not retried; a different one is.
    workspace.set_claude_root(Some(path("/missing"))).unwrap();
    assert!(workspace.next_command().is_none());
    workspace.set_claude_root(Some(path("/claude-b"))).unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    assert_eq!(workspace.root(), &path("/claude-b"));
}

#[test]
fn a_transient_failure_retries_the_claude_directory_after_a_backoff() {
    use std::time::{Duration, Instant};
    let mut workspace = model(1);
    let identity = workspace.identity().clone();
    workspace
        .report_shell_cwd(&identity, path("/shell-a"))
        .unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    let fail = |workspace: &mut RemoteWorkspace, code| {
        let select = workspace.next_command().unwrap();
        assert!(matches!(
            &select.operation,
            Operation::RootSelect { path: selected } if selected == &path("/claude-a")
        ));
        workspace
            .accept(reply(&select, Operation::Error { code }))
            .unwrap();
        settle(workspace, &empty_snapshot(1));
    };
    for code in [ErrorCode::Timeout, ErrorCode::Stale, ErrorCode::Io] {
        workspace.set_claude_root(Some(path("/claude-a"))).unwrap();
        fail(&mut workspace, code);
        assert_eq!(workspace.root(), &path("/shell-a"), "{code:?}");
        // Not before the backoff.
        let started = Instant::now();
        workspace.expire(started).unwrap();
        workspace.set_claude_root(Some(path("/claude-a"))).unwrap();
        assert!(workspace.next_command().is_none(), "{code:?}");
        // After about a second the same directory is tried again.
        workspace
            .expire(started + Duration::from_millis(1100))
            .unwrap();
        settle(&mut workspace, &empty_snapshot(1));
        assert_eq!(workspace.root(), &path("/claude-a"), "{code:?}");
        assert_eq!(workspace.projection().source, RootSource::Claude);
        workspace.set_claude_root(None).unwrap();
        settle(&mut workspace, &empty_snapshot(1));
        assert_eq!(workspace.root(), &path("/shell-a"));
    }
    // A missing, denied or invalid directory is a rejection: no retry.
    for code in [
        ErrorCode::Unavailable,
        ErrorCode::Unauthorized,
        ErrorCode::InvalidRequest,
    ] {
        workspace.set_claude_root(Some(path("/claude-a"))).unwrap();
        fail(&mut workspace, code);
        workspace
            .expire(Instant::now() + Duration::from_secs(5))
            .unwrap();
        workspace.set_claude_root(Some(path("/claude-a"))).unwrap();
        assert!(workspace.next_command().is_none(), "{code:?}");
        assert_eq!(workspace.root(), &path("/shell-a"));
        workspace.set_claude_root(None).unwrap();
    }
}

#[test]
fn an_ended_session_cancels_a_pending_claude_directory_retry() {
    use std::time::{Duration, Instant};
    let mut workspace = model(1);
    let identity = workspace.identity().clone();
    workspace
        .report_shell_cwd(&identity, path("/shell-a"))
        .unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    workspace.set_claude_root(Some(path("/claude-a"))).unwrap();
    let select = workspace.next_command().unwrap();
    workspace
        .accept(reply(
            &select,
            Operation::Error {
                code: ErrorCode::Timeout,
            },
        ))
        .unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    // The session ends while its directory waits for the retry: the root
    // never comes back to it.
    workspace.set_claude_root(None).unwrap();
    workspace
        .expire(Instant::now() + Duration::from_secs(5))
        .unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    assert_eq!(workspace.root(), &path("/shell-a"));
    assert_ne!(workspace.projection().source, RootSource::Claude);
}

#[test]
fn disconnect_and_reattach_clear_claude_state_until_a_fresh_snapshot() {
    let mut workspace = model(1);
    workspace.begin_resnapshot().unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    let old = workspace.identity().clone();
    workspace
        .accept_claude(claude_frame(
            &old,
            1,
            claude_event(5, vec![claude_session("b", 40, Some("/claude-b"), 1)]),
        ))
        .unwrap();
    workspace
        .accept_claude(claude_frame(&old, 1, claude_listing(6, &[])))
        .unwrap();
    workspace.set_claude_root(Some(path("/claude-b"))).unwrap();
    settle(&mut workspace, &empty_snapshot(1));
    assert_eq!(workspace.root(), &path("/claude-b"));

    workspace.disconnect();
    assert!(workspace.projection().claude.is_none());
    assert_eq!(workspace.claude_hooks_available(), None);
    assert!(workspace.take_claude_listing().is_none());
    workspace.reattach(2).unwrap();
    // Previous-epoch state cannot apply to the fresh attachment.
    assert!(workspace
        .accept_claude(claude_frame(&old, 1, claude_event(7, vec![])))
        .is_err());
    settle(&mut workspace, &empty_snapshot(1));
    assert_ne!(workspace.projection().source, RootSource::Claude);
    // The fresh epoch restarts its revisions at 1.
    let fresh = workspace.identity().clone();
    workspace
        .accept_claude(claude_frame(
            &fresh,
            1,
            claude_event(1, vec![claude_session("b", 40, Some("/claude-c"), 1)]),
        ))
        .unwrap();
    assert_eq!(workspace.projection().claude.as_ref().unwrap().revision, 1);
}

mod remote_claude_row {
    use made_app::diagnostics::DiagnosticsPill;
    use made_app::diagnostics::DiagnosticsPill::{Degraded, Inactive, Ready};
    use made_app::integrations::claude_code::diagnostics::{
        claude_diagnostics_row, ClaudeDiagnosticsInputs, ClaudeDiagnosticsPhase, CLAUDE_GRACE,
    };
    use std::time::Duration;

    /// A remote tab's inputs: its server's detection, whether the staged
    /// package is unavailable for the tab (as on an older supervisor), its
    /// presence, live owned sessions and observed protocol.
    fn inputs(
        phase: ClaudeDiagnosticsPhase,
        staged_unavailable: bool,
        present: bool,
        present_for: Duration,
        live_session: bool,
        protocol_observed: bool,
    ) -> ClaudeDiagnosticsInputs {
        ClaudeDiagnosticsInputs {
            phase,
            plugin_missing: staged_unavailable,
            present,
            present_for,
            live_session,
            protocol_observed,
            live_at_attach: false,
            hook_event_age: None,
        }
    }

    fn row(inputs: ClaudeDiagnosticsInputs) -> (DiagnosticsPill, String) {
        let report = claude_diagnostics_row(&inputs);
        (report.pill, report.sentence)
    }

    #[test]
    fn remote_states_use_the_tabs_own_detection_and_the_local_sentences() {
        use ClaudeDiagnosticsPhase::{Available, Checking, NotOnPath};
        let young = Duration::from_secs(1);
        let old = CLAUDE_GRACE + Duration::from_secs(1);
        assert_eq!(
            row(inputs(Checking, false, false, Duration::ZERO, false, false)),
            (Inactive, "Checking for Claude Code.".to_owned())
        );
        assert_eq!(
            row(inputs(
                NotOnPath,
                false,
                false,
                Duration::ZERO,
                false,
                false
            )),
            (Inactive, "Claude Code is not on PATH.".to_owned())
        );
        assert_eq!(
            row(inputs(
                Available,
                false,
                false,
                Duration::ZERO,
                false,
                false
            )),
            (Inactive, "Claude Code is not running.".to_owned())
        );
        assert_eq!(
            row(inputs(Available, false, true, young, false, false)),
            (Inactive, "Claude Code is starting.".to_owned())
        );
        // `--bare` past the grace period: protocol only, no live session.
        assert_eq!(
            row(inputs(Available, false, true, old, false, true)),
            (
                Degraded,
                "Claude Code session-status hooks are unavailable.".to_owned()
            )
        );
        // A live owned session without a session-level emission.
        assert_eq!(
            row(inputs(Available, false, true, old, true, false)),
            (
                Degraded,
                "Claude Code status protocol is unavailable.".to_owned()
            )
        );
        for (_, sentence) in [
            row(inputs(Available, false, true, old, false, true)),
            row(inputs(Available, false, true, old, true, false)),
        ] {
            assert!(!sentence.contains("over SSH"), "{sentence}");
        }
    }

    #[test]
    fn a_remote_row_reaches_ready_with_a_live_owned_session_and_the_protocol() {
        let report = row(inputs(
            ClaudeDiagnosticsPhase::Available,
            false,
            true,
            Duration::from_secs(1),
            true,
            true,
        ));
        assert_eq!(
            report,
            (Ready, "Claude Code session follow is ready.".to_owned())
        );
    }

    #[test]
    fn an_older_supervisor_reports_session_status_hooks_unavailable() {
        for present in [false, true] {
            assert_eq!(
                row(inputs(
                    ClaudeDiagnosticsPhase::Available,
                    true,
                    present,
                    CLAUDE_GRACE * 2,
                    false,
                    true,
                )),
                (
                    Degraded,
                    "Claude Code session-status hooks are unavailable.".to_owned()
                )
            );
        }
    }
}

// ---- Open workspace remote browse grant, client side (SSH-12, task 5.5) ----

mod browse {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use made_app::integrations::{CLAUDE_CODE, GROK, OPENCODE, PRODUCT};
    use made_app::open_workspace::{
        ConnectionState, CountsState, GitState, HostId, LaunchKind, OpenWorkspace, SshHost,
    };
    use made_app::remote_session::SshFailureClass;
    use made_app::remote_workspace::{
        browse_consent, parse_remote_address, remote_launch_target, BrowseConnection,
        BrowseConsent, BrowseEvent, BrowsePhase, RemoteBrowse, RemoteFolder, BROWSE_TIMEOUT,
        MAX_WORKTREES,
    };
    use made_app::workspace_picker::AddressError;
    use made_app::TerminalTarget;
    use made_platform::ssh::SshEvent;
    use made_platform::ssh_askpass::{PromptAnswer, PromptRequest};
    use made_remote::git::ChangeCounts;
    use made_remote::protocol::MAX_IN_FLIGHT;
    use made_remote::protocol::{
        encode_browse, AuthorityId, BrowseEnvelope, BrowseOperation, Chunk, DirectoryCheck,
        DirectoryEntry, EntryKind, ErrorCode, GitRead, RemotePath,
    };

    const A: AuthorityId = AuthorityId([7; 16]);

    fn path(value: &str) -> RemotePath {
        RemotePath::new(value.as_bytes().to_vec()).unwrap()
    }

    fn reply(request: &BrowseEnvelope, operation: BrowseOperation) -> BrowseEnvelope {
        BrowseEnvelope::new(request.identity.clone(), request.request_id, operation)
    }

    /// An open grant with its open frame answered.
    fn opened() -> RemoteBrowse {
        let mut browse = RemoteBrowse::open(A, 1).unwrap();
        let open = browse.next_frame().unwrap();
        assert_eq!(open.operation, BrowseOperation::BrowseOpen);
        let events = browse
            .accept(reply(
                &open,
                BrowseOperation::BrowseOpened {
                    home: Some(path("/home/me")),
                },
            ))
            .unwrap();
        assert_eq!(
            events,
            vec![BrowseEvent::Opened {
                home: Some(path("/home/me"))
            }]
        );
        assert_eq!(browse.phase(), BrowsePhase::Open);
        browse
    }

    fn frames(browse: &mut RemoteBrowse) -> Vec<BrowseEnvelope> {
        std::iter::from_fn(|| browse.next_frame()).collect()
    }

    fn session_reply(
        request: &BrowseEnvelope,
        offset: u64,
        data: &[u8],
        done: bool,
    ) -> BrowseEnvelope {
        reply(
            request,
            BrowseOperation::BrowseSessionsResult {
                offset,
                data: Chunk::new(data.to_vec()).unwrap(),
                done,
            },
        )
    }

    fn session_list(id: &str) -> made_remote::sessions::SessionList {
        use made_remote::sessions::{DirectoryState, SessionList, SessionProgram, SessionRecord};
        SessionList {
            now_ms: 2_000,
            home: Some("/home/me".to_owned()),
            records: vec![SessionRecord {
                program: SessionProgram::Codex,
                id: id.to_owned(),
                title: Some("Fix the build".to_owned()),
                directory: "/home/me/project".to_owned(),
                directory_state: DirectoryState::Ready,
                branch: None,
                created_ms: None,
                updated_ms: 1_000,
            }],
            truncated: false,
            failures: Vec::new(),
        }
    }

    #[test]
    fn a_session_list_is_reassembled_and_read_once_at_a_time() {
        use made_remote::sessions::SessionProgram;
        let mut browse = opened();
        browse.read_sessions(vec![SessionProgram::Codex]).unwrap();
        browse.read_sessions(vec![SessionProgram::Codex]).unwrap();
        let sent = frames(&mut browse);
        assert_eq!(sent.len(), 1, "a read that runs is not repeated");
        let list = session_list("ses_1");
        let bytes = serde_json::to_vec(&list).unwrap();
        let (head, tail) = bytes.split_at(20);
        let first = browse
            .accept(session_reply(&sent[0], 0, head, false))
            .unwrap();
        assert!(
            first.is_empty(),
            "nothing is shown before the list is whole"
        );
        assert_eq!(
            browse
                .accept(session_reply(&sent[0], 20, tail, true))
                .unwrap(),
            [BrowseEvent::Sessions { list: Some(list) }]
        );
        browse.read_sessions(vec![SessionProgram::Codex]).unwrap();
        assert_eq!(frames(&mut browse).len(), 1);
    }

    #[test]
    fn a_hostile_or_missing_session_list_fails_without_ending_the_grant() {
        use made_remote::sessions::SessionProgram;
        let hostile = serde_json::to_vec(&session_list("--dangerous")).unwrap();
        for data in [hostile.as_slice(), b"not json", b""] {
            let mut browse = opened();
            browse.read_sessions(vec![SessionProgram::Codex]).unwrap();
            let sent = frames(&mut browse);
            assert_eq!(
                browse
                    .accept(session_reply(&sent[0], 0, data, true))
                    .unwrap(),
                [BrowseEvent::Sessions { list: None }]
            );
            assert_eq!(browse.phase(), BrowsePhase::Open);
        }
        let mut browse = opened();
        browse.read_sessions(vec![SessionProgram::Codex]).unwrap();
        frames(&mut browse);
        assert_eq!(
            browse.expire(Instant::now() + BROWSE_TIMEOUT),
            [BrowseEvent::Sessions { list: None }]
        );
        assert_eq!(browse.phase(), BrowsePhase::Open);
    }

    #[test]
    fn a_resume_check_reports_what_the_server_found() {
        use made_remote::protocol::ResumeCheck;
        use made_remote::sessions::SessionProgram;
        let folder = path("/home/me/project");
        let expected = |result| {
            [BrowseEvent::ResumeChecked {
                program: SessionProgram::Codex,
                id: "ses_1".to_owned(),
                path: folder.clone(),
                result,
            }]
        };
        let ask = || {
            let mut browse = opened();
            browse
                .check_resume(SessionProgram::Codex, "ses_1".to_owned(), folder.clone())
                .unwrap();
            let request = frames(&mut browse).remove(0);
            (browse, request)
        };
        for result in [
            ResumeCheck::Ready,
            ResumeCheck::FolderMissing,
            ResumeCheck::ProgramMissing,
        ] {
            let (mut browse, request) = ask();
            let answer = reply(
                &request,
                BrowseOperation::BrowseResumeChecked {
                    program: SessionProgram::Codex,
                    path: folder.clone(),
                    result,
                },
            );
            assert_eq!(browse.accept(answer).unwrap(), expected(Some(result)));
        }
        let (mut browse, request) = ask();
        let refused = reply(
            &request,
            BrowseOperation::Error {
                code: ErrorCode::Unsupported,
            },
        );
        assert_eq!(browse.accept(refused).unwrap(), expected(None));
    }

    fn git_result(request: &BrowseEnvelope, bytes: &[u8]) -> BrowseEnvelope {
        let BrowseOperation::BrowseGitRead { path, command } = &request.operation else {
            panic!("not a git read");
        };
        reply(
            request,
            BrowseOperation::BrowseGitResult {
                path: path.clone(),
                command: *command,
                offset: 0,
                data: Chunk::new(bytes.to_vec()).unwrap(),
                done: true,
            },
        )
    }

    fn checked(request: &BrowseEnvelope, result: DirectoryCheck) -> BrowseEnvelope {
        let BrowseOperation::BrowseCheck { path } = &request.operation else {
            panic!("not a check");
        };
        reply(
            request,
            BrowseOperation::BrowseChecked {
                requested: path.clone(),
                result,
            },
        )
    }

    #[test]
    fn the_first_frame_opens_a_fresh_random_grant() {
        let mut one = RemoteBrowse::open(A, 1).unwrap();
        let mut two = RemoteBrowse::open(A, 1).unwrap();
        let first = one.next_frame().unwrap();
        assert_eq!(first.operation, BrowseOperation::BrowseOpen);
        assert_eq!(
            two.next_frame().unwrap().operation,
            BrowseOperation::BrowseOpen
        );
        assert_ne!(one.identity().grant, two.identity().grant);
        // Requests queued before the open reply follow the open frame.
        one.list(path("/srv")).unwrap();
        assert!(matches!(
            one.next_frame().unwrap().operation,
            BrowseOperation::BrowseList { .. }
        ));
    }

    #[test]
    fn listings_show_sanitized_folders_with_the_truncation_notice() {
        let mut browse = opened();
        browse.set_root(path("/srv"));
        browse.list(path("/srv")).unwrap();
        let request = browse.next_frame().unwrap();
        let entry = |name: &str, kind| DirectoryEntry {
            path: path(&format!("/srv/{name}")),
            kind,
        };
        let first = reply(
            &request,
            BrowseOperation::BrowseListed {
                path: path("/srv"),
                entries: vec![
                    entry("app", EntryKind::Directory),
                    entry("notes.txt", EntryKind::File),
                ],
                truncated: false,
                done: false,
            },
        );
        assert_eq!(
            browse.accept(first).unwrap(),
            Vec::new(),
            "partial listing is not published"
        );
        let last = reply(
            &request,
            BrowseOperation::BrowseListed {
                path: path("/srv"),
                entries: vec![
                    entry("link", EntryKind::Symlink),
                    entry("-rf $(x)\u{1b}[31m", EntryKind::Directory),
                ],
                truncated: true,
                done: true,
            },
        );
        let events = browse.accept(last).unwrap();
        let [BrowseEvent::Listed {
            path: listed,
            folders,
            truncated,
        }] = events.as_slice()
        else {
            panic!("{events:?}");
        };
        assert_eq!(*listed, path("/srv"));
        assert!(*truncated);
        let names: Vec<&str> = folders
            .iter()
            .map(|folder: &RemoteFolder| folder.name.as_str())
            .collect();
        assert_eq!(names.len(), 2, "folders only; links are not followed");
        assert_eq!(names[0], "app");
        assert!(!names[1].contains('\u{1b}'), "{:?}", names[1]);
        assert!(
            names[1].starts_with("-rf $(x)"),
            "shown as text, never executed"
        );
    }

    #[test]
    fn stale_root_listings_and_foreign_identity_replies_are_discarded() {
        let mut browse = opened();
        browse.set_root(path("/srv/app"));
        browse.list(path("/srv/app/src")).unwrap();
        let request = browse.next_frame().unwrap();
        // A reply under another epoch is rejected and leaves the request.
        let mut foreign = reply(
            &request,
            BrowseOperation::BrowseListed {
                path: path("/srv/app/src"),
                entries: Vec::new(),
                truncated: false,
                done: true,
            },
        );
        foreign.identity.epoch = 2;
        assert!(browse.accept(foreign).is_err());
        assert_eq!(browse.pending_count(), 1);
        // The root moved: the late listing is dropped.
        browse.set_root(path("/other"));
        let late = reply(
            &request,
            BrowseOperation::BrowseListed {
                path: path("/srv/app/src"),
                entries: Vec::new(),
                truncated: false,
                done: true,
            },
        );
        assert_eq!(browse.accept(late).unwrap(), Vec::new());
        assert_eq!(browse.pending_count(), 0);
        // A reply nobody asked for is rejected.
        assert!(browse
            .accept(reply(&request, BrowseOperation::BrowseClosed))
            .is_err());
    }

    #[test]
    fn address_checks_are_server_side_and_map_to_the_four_reasons() {
        assert_eq!(
            parse_remote_address("srv/app"),
            Err(AddressError::NotAbsolute)
        );
        assert_eq!(parse_remote_address("  /srv/app// "), Ok(path("/srv/app")));
        assert_eq!(parse_remote_address(" / "), Ok(path("/")));
        let mut browse = opened();
        for (result, expected) in [
            (
                DirectoryCheck::Directory {
                    path: path("/srv/real"),
                },
                Ok(path("/srv/real")),
            ),
            (DirectoryCheck::Missing, Err(AddressError::NotFound)),
            (DirectoryCheck::Unreadable, Err(AddressError::NotReadable)),
            (DirectoryCheck::NotDirectory, Err(AddressError::NotAFolder)),
        ] {
            browse.check_address(path("/srv/link")).unwrap();
            let request = browse.next_frame().unwrap();
            assert_eq!(
                request.operation,
                BrowseOperation::BrowseCheck {
                    path: path("/srv/link")
                }
            );
            let events = browse.accept(checked(&request, result)).unwrap();
            assert_eq!(
                events,
                vec![BrowseEvent::AddressChecked {
                    requested: path("/srv/link"),
                    result: expected,
                }]
            );
        }
    }

    /// Answer every git step of a scripted remote repository.
    fn serve_repository(browse: &mut RemoteBrowse) -> Vec<BrowseEvent> {
        let porcelain = "worktree /work/made\nHEAD 0123456789abcdef0123456789abcdef01234567\nbranch refs/heads/main\n\nworktree /work/made-wt/feature-a\nHEAD 1111111111111111111111111111111111111111\nbranch refs/heads/feature-a\n\nworktree /work/made-wt/fix\nHEAD abcdef0123456789abcdef0123456789abcdef01\ndetached\n\n";
        let mut events = Vec::new();
        for _ in 0..20 {
            let requests = frames(browse);
            if requests.is_empty() {
                break;
            }
            for request in requests {
                let answer = match &request.operation {
                    BrowseOperation::BrowseGitRead { path: at, command } => {
                        let at = at.to_utf8().unwrap();
                        match command {
                            GitRead::ShowToplevel => git_result(&request, format!("{at}\n").as_bytes()),
                            GitRead::WorktreeList => git_result(&request, porcelain.as_bytes()),
                            GitRead::Status if at == "/work/made" => git_result(
                                &request,
                                b"UU clash\0MM both.rs\0M  staged.rs\0 M dirty.rs\0!! ignored.log\0",
                            ),
                            GitRead::Status => git_result(&request, b"?? a\0?? b\0"),
                            other => panic!("unexpected git read {other:?}"),
                        }
                    }
                    BrowseOperation::BrowseCheck { path: at } => {
                        if at.to_utf8().unwrap() == "/work/made-wt/fix" {
                            checked(&request, DirectoryCheck::Missing)
                        } else {
                            checked(&request, DirectoryCheck::Directory { path: at.clone() })
                        }
                    }
                    other => panic!("unexpected request {other:?}"),
                };
                events.extend(browse.accept(answer).unwrap());
            }
        }
        events
    }

    fn remote_screen() -> OpenWorkspace {
        let mut screen = OpenWorkspace::new(
            PRODUCT,
            vec![SshHost {
                id: A,
                initial_directory: Some(PathBuf::from("/work/made")),
            }],
            Some(HostId::Ssh(A)),
            std::env::temp_dir(),
        );
        screen.set_connection(A, ConnectionState::Connected);
        screen
    }

    #[test]
    fn remote_git_parity_preselects_the_root_and_counts_like_the_git_view() {
        let mut screen = remote_screen();
        let request = screen.sync().unwrap();
        let mut browse = opened();
        browse
            .read_git(request.generation, path("/work/made"))
            .unwrap();
        let events = serve_repository(&mut browse);
        for event in &events {
            match event {
                BrowseEvent::Git { generation, state } => {
                    assert!(screen.apply_git(*generation, state.clone()));
                }
                BrowseEvent::Counts {
                    generation,
                    path,
                    counts,
                } => {
                    assert!(screen.apply_counts(*generation, path, *counts));
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(screen.git_indicator() && screen.worktrees_shown());
        let items = screen.worktrees();
        assert_eq!(
            items
                .iter()
                .map(|item| item.path.clone())
                .collect::<Vec<_>>(),
            vec![
                PathBuf::from("/work/made"),
                PathBuf::from("/work/made-wt/feature-a"),
                PathBuf::from("/work/made-wt/fix"),
            ]
        );
        assert_eq!(items[1].label.as_deref(), Some("feature-a"));
        assert_eq!(items[2].label.as_deref(), Some("abcdef01"));
        assert!(items[2].missing, "a deleted remote worktree is missing");
        assert_eq!(screen.worktree_selection(), Some(0));
        assert_eq!(
            items[0].counts,
            CountsState::Ready(ChangeCounts {
                conflicted: 1,
                staged: 2,
                modified: 2,
                untracked: 0,
            })
        );
        assert_eq!(
            items[1].counts,
            CountsState::Ready(ChangeCounts {
                untracked: 2,
                ..ChangeCounts::default()
            })
        );
        assert_eq!(
            items[2].counts,
            CountsState::Pending,
            "a missing worktree is not read"
        );
    }

    #[test]
    fn a_non_repository_or_missing_git_degrades_to_no_indicator() {
        let mut browse = opened();
        browse.read_git(4, path("/srv/plain")).unwrap();
        let request = browse.next_frame().unwrap();
        let events = browse
            .accept(reply(
                &request,
                BrowseOperation::Error {
                    code: ErrorCode::Unavailable,
                },
            ))
            .unwrap();
        assert_eq!(
            events,
            vec![BrowseEvent::Git {
                generation: 4,
                state: GitState::NoRepository,
            }]
        );
        assert!(browse.next_frame().is_none(), "no further git read");
    }

    #[test]
    fn stale_git_generations_are_discarded_without_further_reads() {
        let mut browse = opened();
        browse.read_git(1, path("/work/made")).unwrap();
        let old = browse.next_frame().unwrap();
        browse.read_git(2, path("/srv/plain")).unwrap();
        // One git read at a time: the new one is sent once the old answers,
        // since the server would run it only after the old one anyway.
        assert!(browse.next_frame().is_none());
        assert_eq!(
            browse.accept(git_result(&old, b"/work/made\n")).unwrap(),
            Vec::new()
        );
        let current = browse.next_frame().unwrap();
        assert!(
            matches!(&current.operation, BrowseOperation::BrowseGitRead { path: at, command: GitRead::ShowToplevel } if *at == path("/srv/plain"))
        );
        assert!(browse.next_frame().is_none(), "the stale sequence stops");
        let events = browse
            .accept(reply(
                &current,
                BrowseOperation::Error {
                    code: ErrorCode::Unavailable,
                },
            ))
            .unwrap();
        assert_eq!(
            events,
            vec![BrowseEvent::Git {
                generation: 2,
                state: GitState::NoRepository
            }]
        );
    }

    #[test]
    fn launch_revalidates_the_path_and_fails_contextually_when_it_vanished() {
        let mut browse = opened();
        browse
            .check_launch(LaunchKind::Tui(GROK), path("/srv/app"))
            .unwrap();
        let request = browse.next_frame().unwrap();
        let events = browse
            .accept(checked(&request, DirectoryCheck::Missing))
            .unwrap();
        assert_eq!(
            events,
            vec![BrowseEvent::LaunchChecked {
                kind: LaunchKind::Tui(GROK),
                requested: path("/srv/app"),
                result: Err(AddressError::NotFound),
            }]
        );
        browse
            .check_launch(LaunchKind::Terminal, path("/srv/app"))
            .unwrap();
        let request = browse.next_frame().unwrap();
        let events = browse
            .accept(checked(
                &request,
                DirectoryCheck::Directory {
                    path: path("/srv/app"),
                },
            ))
            .unwrap();
        assert!(matches!(
            events.as_slice(),
            [BrowseEvent::LaunchChecked { result: Ok(_), .. }]
        ));
    }

    #[test]
    fn remote_launch_targets_bind_to_the_selected_server_only() {
        assert_eq!(
            remote_launch_target(LaunchKind::Terminal, A),
            TerminalTarget::RemoteShell { authority: A }
        );
        assert_eq!(
            remote_launch_target(LaunchKind::Tui(OPENCODE), A),
            TerminalTarget::RemoteOpenCode { authority: A }
        );
        assert_eq!(
            remote_launch_target(LaunchKind::Tui(GROK), A),
            TerminalTarget::RemoteGrok { authority: A }
        );
        assert_eq!(
            remote_launch_target(LaunchKind::Tui(CLAUDE_CODE), A),
            TerminalTarget::RemoteClaude { authority: A }
        );
        for kind in [LaunchKind::Terminal, LaunchKind::Tui(GROK)] {
            let target = remote_launch_target(kind, A);
            assert!(target.is_remote());
            assert!(
                target
                    .pty_options("/tmp", std::ffi::OsStr::new("/usr/bin"))
                    .is_none(),
                "never a host executable"
            );
        }
    }

    #[test]
    fn a_stalled_server_times_out_without_blocking_and_ends_cleanly() {
        let mut browse = opened();
        browse.set_root(path("/srv"));
        browse.list(path("/srv")).unwrap();
        browse.read_git(3, path("/srv")).unwrap();
        browse.check_address(path("/srv/x")).unwrap();
        assert_eq!(frames(&mut browse).len(), 3);
        // Nothing answers: expiry fails each request on its own.
        assert!(browse.expire(Instant::now()).is_empty());
        let events = browse.expire(Instant::now() + Duration::from_secs(60));
        assert!(events.contains(&BrowseEvent::ListFailed { path: path("/srv") }));
        assert!(events.contains(&BrowseEvent::Git {
            generation: 3,
            state: GitState::NoRepository
        }));
        assert!(events.contains(&BrowseEvent::AddressChecked {
            requested: path("/srv/x"),
            result: Err(AddressError::NotReadable),
        }));
        assert_eq!(browse.pending_count(), 0);

        // Selecting Local never waits on the grant.
        let mut screen = remote_screen();
        screen.select_host(HostId::Local);
        assert_eq!(screen.selected_host(), HostId::Local);

        // Ending the grant drops late replies and refuses new requests.
        browse.list(path("/srv")).unwrap();
        let late = browse.next_frame().unwrap();
        browse.close();
        let close = browse.next_frame().unwrap();
        assert_eq!(close.operation, BrowseOperation::BrowseClose);
        assert_eq!(browse.phase(), BrowsePhase::Closing);
        let listed = reply(
            &late,
            BrowseOperation::BrowseListed {
                path: path("/srv"),
                entries: Vec::new(),
                truncated: false,
                done: true,
            },
        );
        assert!(browse.accept(listed).is_err());
        assert_eq!(
            browse
                .accept(reply(&close, BrowseOperation::BrowseClosed))
                .unwrap(),
            vec![BrowseEvent::Ended]
        );
        assert_eq!(browse.phase(), BrowsePhase::Ended);
        assert!(browse.list(path("/srv")).is_err());
    }

    #[test]
    fn consent_refusal_writes_nothing_and_gives_an_actionable_reason() {
        assert_eq!(browse_consent(true, None), BrowseConsent::Proceed);
        assert_eq!(browse_consent(false, Some(true)), BrowseConsent::Proceed);
        assert_eq!(browse_consent(false, None), BrowseConsent::Ask);
        let BrowseConsent::Refused(reason) = browse_consent(false, Some(false)) else {
            panic!("refused");
        };
        assert!(reason.contains("approve"), "{reason}");
        assert!(reason.contains("Nothing was written"), "{reason}");
    }

    /// A scripted stream: records written bytes and replays queued events.
    #[derive(Default)]
    struct Scripted {
        written: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        events: std::collections::VecDeque<SshEvent>,
        /// Writes refused with `WouldBlock` before writes are accepted.
        would_block: usize,
        prompts: std::collections::VecDeque<PromptRequest>,
    }
    impl made_remote::client::ClientStream for Scripted {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            if self.would_block > 0 {
                self.would_block -= 1;
                return Err(std::io::ErrorKind::WouldBlock.into());
            }
            self.written.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }
        fn poll(&mut self) -> Option<SshEvent> {
            self.events.pop_front()
        }
        fn detach(&mut self) {}
        fn poll_prompt(&mut self) -> Option<PromptRequest> {
            self.prompts.pop_front()
        }
        fn answer_prompt(&mut self, _: u64, _: Option<PromptAnswer>) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn written_frames(written: &std::sync::Mutex<Vec<u8>>) -> Vec<BrowseEnvelope> {
        let bytes = written.lock().unwrap().clone();
        let mut decoder = made_remote::protocol::BrowseFrameDecoder::new();
        let mut rest = bytes.as_slice();
        let mut frames = Vec::new();
        while !rest.is_empty() {
            let (used, frame) = decoder.push(rest).unwrap();
            rest = &rest[used..];
            frames.extend(frame);
        }
        frames
    }

    #[test]
    fn requests_beyond_the_in_flight_cap_wait_their_turn() {
        let mut browse = opened();
        browse.set_root(path("/srv"));
        let ids: Vec<u64> = (0..40)
            .map(|index| browse.list(path(&format!("/srv/d{index}"))).unwrap())
            .collect();
        let sent = frames(&mut browse);
        assert_eq!(sent.len(), MAX_IN_FLIGHT, "only the cap is on the wire");
        assert_eq!(browse.pending_count(), 40);
        assert_eq!(
            sent.iter()
                .map(|frame| frame.request_id)
                .collect::<Vec<_>>(),
            ids[..MAX_IN_FLIGHT].to_vec()
        );
        // One answer releases exactly one more, in order.
        let events = browse
            .accept(reply(
                &sent[0],
                BrowseOperation::BrowseListed {
                    path: path("/srv/d0"),
                    entries: Vec::new(),
                    truncated: false,
                    done: true,
                },
            ))
            .unwrap();
        assert_eq!(events.len(), 1);
        let next = frames(&mut browse);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].request_id, ids[MAX_IN_FLIGHT]);
        // Waiting requests never time out before they are sent.
        let events = browse.expire(Instant::now() + Duration::from_secs(60));
        assert_eq!(events.len(), MAX_IN_FLIGHT);
        assert_eq!(frames(&mut browse).len(), MAX_IN_FLIGHT);
    }

    #[test]
    fn a_huge_worktree_list_is_deduplicated_capped_and_checked_within_the_cap() {
        let mut browse = opened();
        browse.read_git(1, path("/r/main")).unwrap();
        let top = frames(&mut browse).remove(0);
        assert!(browse
            .accept(git_result(&top, b"/r/main\n"))
            .unwrap()
            .is_empty());
        let list = frames(&mut browse).remove(0);
        let mut porcelain = String::from("worktree /r/main\nbranch refs/heads/main\n\n");
        for index in 0..5000 {
            // Every path twice.
            for _ in 0..2 {
                porcelain.push_str(&format!("worktree /r/wt{index}\nHEAD {index:040}\n\n"));
            }
        }
        let mut events = Vec::new();
        let chunks: Vec<&[u8]> = porcelain.as_bytes().chunks(60_000).collect();
        let mut offset = 0u64;
        for (index, chunk) in chunks.iter().enumerate() {
            let BrowseOperation::BrowseGitRead { path: at, command } = &list.operation else {
                panic!("git read");
            };
            events.extend(
                browse
                    .accept(reply(
                        &list,
                        BrowseOperation::BrowseGitResult {
                            path: at.clone(),
                            command: *command,
                            offset,
                            data: Chunk::new(chunk.to_vec()).unwrap(),
                            done: index + 1 == chunks.len(),
                        },
                    ))
                    .unwrap(),
            );
            offset += chunk.len() as u64;
        }
        assert!(events.is_empty());
        let mut checks = 0;
        let mut git = None;
        for _ in 0..100 {
            let wire = frames(&mut browse);
            assert!(wire.len() <= MAX_IN_FLIGHT, "{} frames at once", wire.len());
            if wire.is_empty() {
                break;
            }
            for request in wire {
                let answer = match &request.operation {
                    BrowseOperation::BrowseCheck { path: at } => {
                        checks += 1;
                        checked(&request, DirectoryCheck::Directory { path: at.clone() })
                    }
                    BrowseOperation::BrowseGitRead { .. } => git_result(&request, b""),
                    other => panic!("unexpected {other:?}"),
                };
                for event in browse.accept(answer).unwrap() {
                    if let BrowseEvent::Git { state, .. } = event {
                        git = Some(state);
                    }
                }
            }
        }
        let Some(GitState::Repository { worktrees, .. }) = git else {
            panic!("no repository state");
        };
        assert_eq!(worktrees.len(), MAX_WORKTREES);
        assert_eq!(checks, MAX_WORKTREES);
        let mut unique: Vec<_> = worktrees.iter().map(|item| item.path.clone()).collect();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), MAX_WORKTREES, "duplicates were kept");
        assert_eq!(worktrees[0].path, PathBuf::from("/r/main"));
        assert!(browse.git_truncated());
    }

    #[test]
    fn one_git_read_is_on_the_wire_at_a_time_and_none_waits_out_its_timeout() {
        let mut browse = opened();
        browse.set_root(path("/r"));
        browse.read_git(1, path("/r/main")).unwrap();
        let top = frames(&mut browse).remove(0);
        assert!(browse
            .accept(git_result(&top, b"/r/main\n"))
            .unwrap()
            .is_empty());
        let list = frames(&mut browse).remove(0);
        let mut porcelain = String::from("worktree /r/main\nbranch refs/heads/main\n\n");
        for index in 0..20 {
            porcelain.push_str(&format!("worktree /r/wt{index}\nHEAD {index:040}\n\n"));
        }
        assert!(browse
            .accept(git_result(&list, porcelain.as_bytes()))
            .unwrap()
            .is_empty());
        // Every worktree is checked; listings are not held back by git reads.
        let mut counts = 0;
        for round in 0..100 {
            if round == 1 {
                browse.list(path("/r")).unwrap();
            }
            let wire = frames(&mut browse);
            if wire.is_empty() {
                break;
            }
            let git_reads = wire
                .iter()
                .filter(|frame| matches!(frame.operation, BrowseOperation::BrowseGitRead { .. }))
                .count();
            assert!(git_reads <= 1, "{git_reads} git reads at once");
            for request in wire {
                let answer = match &request.operation {
                    BrowseOperation::BrowseCheck { path: at } => {
                        checked(&request, DirectoryCheck::Directory { path: at.clone() })
                    }
                    BrowseOperation::BrowseGitRead { .. } => git_result(&request, b""),
                    BrowseOperation::BrowseList { path: at } => reply(
                        &request,
                        BrowseOperation::BrowseListed {
                            path: at.clone(),
                            entries: Vec::new(),
                            truncated: false,
                            done: true,
                        },
                    ),
                    other => panic!("unexpected {other:?}"),
                };
                for event in browse.accept(answer).unwrap() {
                    if matches!(
                        event,
                        BrowseEvent::Counts {
                            counts: CountsState::Ready(_),
                            ..
                        }
                    ) {
                        counts += 1;
                    }
                }
            }
            // Each status may take nine seconds on the server: a waiting
            // read's clock starts only when it is sent.
            assert!(
                browse
                    .expire(Instant::now() + Duration::from_secs(9))
                    .is_empty(),
                "a queued git read timed out"
            );
        }
        assert_eq!(counts, 21);
    }

    #[test]
    fn a_full_write_queue_is_retried_on_the_next_pump() {
        let browse = RemoteBrowse::open(A, 1).unwrap();
        let written = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let stream = Scripted {
            written: written.clone(),
            would_block: 2,
            ..Scripted::default()
        };
        let mut connection = BrowseConnection::new(stream, browse);
        assert!(connection.pump(Instant::now()).is_empty());
        assert!(connection.pump(Instant::now()).is_empty());
        assert_eq!(connection.browse().phase(), BrowsePhase::Opening);
        assert!(written.lock().unwrap().is_empty());
        assert!(connection.pump(Instant::now()).is_empty());
        let sent = written_frames(&written);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].operation, BrowseOperation::BrowseOpen);
    }

    #[test]
    fn a_flood_of_unknown_reply_frames_is_processed_within_a_pump_budget() {
        let browse = RemoteBrowse::open(A, 1).unwrap();
        let identity = browse.identity().clone();
        let mut events = std::collections::VecDeque::new();
        for index in 0..20_000u64 {
            let frame = BrowseEnvelope::new(
                identity.clone(),
                1_000 + index,
                BrowseOperation::BrowseOpened { home: None },
            );
            events.push_back(SshEvent::Data(encode_browse(&frame).unwrap()));
        }
        let stream = Scripted {
            events,
            ..Scripted::default()
        };
        let mut connection = BrowseConnection::new(stream, browse);
        assert!(connection.pump(Instant::now()).is_empty());
        let left = connection.stream_mut().events.len();
        assert!(left > 0, "one pump drained the whole flood");
        assert!(left < 20_000);
        assert_eq!(connection.browse().phase(), BrowsePhase::Opening);
    }

    #[test]
    fn the_open_timeout_waits_while_a_prompt_awaits_the_user() {
        let browse = RemoteBrowse::open(A, 1).unwrap();
        let stream = Scripted {
            prompts: [PromptRequest {
                id: 9,
                text: "me@srv's password:".to_owned(),
                expires_at: Instant::now() + Duration::from_secs(300),
            }]
            .into(),
            ..Scripted::default()
        };
        let mut connection = BrowseConnection::new(stream, browse);
        assert!(connection.pump(Instant::now()).is_empty());
        let prompt = connection.poll_prompt().expect("the prompt");
        // The user takes a minute: the open request is not expired.
        assert!(connection
            .pump(Instant::now() + Duration::from_secs(60))
            .is_empty());
        assert_eq!(connection.browse().phase(), BrowsePhase::Opening);
        connection
            .answer_prompt(prompt.id, PromptAnswer::new(b"secret".to_vec()).ok())
            .unwrap();
        // Answered: the open gets a fresh window, then expires on its own.
        assert!(connection
            .pump(Instant::now() + Duration::from_secs(5))
            .is_empty());
        assert_eq!(
            connection.pump(Instant::now() + BROWSE_TIMEOUT + Duration::from_secs(1)),
            vec![BrowseEvent::Ended]
        );
        assert_eq!(connection.end_failure(), None);
    }

    #[test]
    fn a_changed_host_key_ends_the_grant_with_the_changed_key_class() {
        for (event, class) in [
            (
                SshEvent::Failed(made_platform::ssh::classify_ssh_stderr(
                    b"@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @",
                )),
                Some(SshFailureClass::ChangedHostKey),
            ),
            (
                SshEvent::Failed(made_platform::ssh::classify_ssh_stderr(
                    b"Permission denied (publickey).",
                )),
                Some(SshFailureClass::AuthFailed),
            ),
            (SshEvent::Eof, None),
        ] {
            let browse = RemoteBrowse::open(A, 1).unwrap();
            let stream = Scripted {
                events: [event].into(),
                ..Scripted::default()
            };
            let mut connection = BrowseConnection::new(stream, browse);
            assert_eq!(connection.pump(Instant::now()), vec![BrowseEvent::Ended]);
            assert_eq!(connection.end_failure(), class);
            assert_eq!(connection.browse().phase(), BrowsePhase::Ended);
        }
    }

    #[test]
    fn the_connection_pumps_frames_without_blocking_and_ends_on_eof() {
        let browse = RemoteBrowse::open(A, 1).unwrap();
        let identity = browse.identity().clone();
        let written = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let opened = BrowseEnvelope::new(identity, 1, BrowseOperation::BrowseOpened { home: None });
        let bytes = encode_browse(&opened).unwrap();
        let (head, tail) = bytes.split_at(3);
        let stream = Scripted {
            written: written.clone(),
            events: [
                SshEvent::Data(head.to_vec()),
                SshEvent::Data(tail.to_vec()),
                SshEvent::Eof,
            ]
            .into(),
            ..Scripted::default()
        };
        let mut connection = BrowseConnection::new(stream, browse);
        let events = connection.pump(Instant::now());
        assert_eq!(
            events,
            vec![BrowseEvent::Opened { home: None }, BrowseEvent::Ended]
        );
        assert!(
            !written.lock().unwrap().is_empty(),
            "the open frame was sent"
        );
        assert_eq!(connection.browse().phase(), BrowsePhase::Ended);
        // Nothing more happens and nothing blocks.
        assert!(connection.pump(Instant::now()).is_empty());
    }
}

mod remote_launch {
    use made_app::open_workspace::{HostId, OpenWorkspace, SshHost};
    use made_app::{AppModel, AppOptions, TerminalTarget, WorkspaceLaunch};
    use made_remote::protocol::{AuthorityId, RemotePath};
    use std::path::PathBuf;

    #[test]
    fn a_remote_launch_refuses_local_targets_and_unknown_servers_and_starts_nothing() {
        if crate::isolated_home::isolated(
            "remote_launch::a_remote_launch_refuses_local_targets_and_unknown_servers_and_starts_nothing",
        ) {
            return;
        }
        let mut model =
            AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
        let directory = RemotePath::new(b"/srv/app".to_vec()).unwrap();
        assert!(model
            .begin_remote_workspace_in(TerminalTarget::Shell, directory.clone())
            .is_err());
        let unknown = AuthorityId([0xEE; 16]);
        assert!(model
            .begin_remote_workspace_in(
                TerminalTarget::RemoteShell { authority: unknown },
                directory
            )
            .is_err());
        assert_eq!(model.workspace_count(), 0);
        assert!(model.is_picker(), "the screen stays open");
    }

    #[test]
    fn the_server_reported_or_typed_root_reroots_the_remote_tree() {
        let a = AuthorityId([3; 16]);
        let mut screen = OpenWorkspace::new(
            made_app::integrations::PRODUCT,
            vec![SshHost {
                id: a,
                initial_directory: None,
            }],
            Some(HostId::Ssh(a)),
            std::env::temp_dir(),
        );
        assert_eq!(screen.launch_target(), None);
        assert!(screen.set_remote_root(PathBuf::from("/home/deploy")));
        assert_eq!(screen.launch_target(), Some(PathBuf::from("/home/deploy")));
        assert!(screen.set_remote_selection(Some(PathBuf::from("/home/deploy/app"))));
        assert_eq!(
            screen.launch_target(),
            Some(PathBuf::from("/home/deploy/app"))
        );
        // A selection outside the root is refused.
        assert!(!screen.set_remote_selection(Some(PathBuf::from("/etc"))));
        assert!(screen.set_remote_root(PathBuf::from("/srv")));
        assert_eq!(
            screen.launch_target(),
            Some(PathBuf::from("/srv")),
            "re-rooting clears the selection"
        );
        screen.select_host(HostId::Local);
        assert!(
            !screen.set_remote_root(PathBuf::from("/srv")),
            "Local has no remote root"
        );
    }
}

// ── Editing, media, file operations, diff and branches over the remote workspace (F4.1) ──

mod editing {
    use super::*;
    use made_app::unsaved::SaveOutcome;
    use made_remote::{
        git_branch::{BranchList, BranchListRead, BranchOutcome, BranchWrite, LocalBranch},
        git_diff::DiffSide,
        protocol::{
            Capabilities, DeleteWire, DiffState, DiskWire, FileFailure, FileOpReply, FileOpWire,
            FileVersionWire, MediaState, OwningRoot, SaveFailure, SaveWire, WriteState,
            MAX_CHUNK_BYTES, RPC_BOUND, WRITE_POLL_INTERVAL,
        },
    };
    use std::time::{Duration, Instant};

    fn features(workspace: &mut RemoteWorkspace) {
        workspace.set_features(RemoteFeatures {
            editing: true,
            media: true,
            file_ops: true,
            git_diff: true,
            git_branches: true,
            git_discard: true,
            ..RemoteFeatures::default()
        });
    }

    fn capable(authority: u8) -> RemoteWorkspace {
        let mut workspace = model(authority);
        features(&mut workspace);
        workspace
    }

    fn version(size: u64) -> FileVersionWire {
        FileVersionWire {
            size,
            modified: Some((1, 2)),
            hash: 3,
        }
    }

    fn next(workspace: &mut RemoteWorkspace) -> WireEnvelope {
        workspace.next_command().expect("a request was queued")
    }

    fn feed(workspace: &mut RemoteWorkspace, request: &WireEnvelope, operation: Operation) {
        workspace.accept(reply(request, operation)).unwrap();
    }

    fn document_reply(request: &WireEnvelope, text: &str) -> WireEnvelope {
        reply(
            request,
            Operation::DocumentResult {
                path: path("/project/a.txt"),
                kind: PreviewKind::Text,
                version: Some(version(text.len() as u64)),
                writable: true,
                offset: 0,
                data: Chunk::new(text.as_bytes().to_vec()).unwrap(),
                done: true,
            },
        )
    }

    #[test]
    fn requests_carry_authority_epoch_and_generation_and_stale_replies_are_rejected() {
        let mut workspace = capable(1);
        let identity = workspace.identity().clone();
        type Request = Box<dyn Fn(&mut RemoteWorkspace) -> u64>;
        let operations: Vec<Request> = vec![
            Box::new(|w| w.open_document(path("/project/a.txt")).unwrap()),
            Box::new(|w| w.read_media(path("/project/p.png")).unwrap()),
            Box::new(|w| w.create_entry(&path("/project"), "n.txt", false).unwrap()),
            Box::new(|w| w.rename_entry(&path("/project/a.txt"), "b.txt").unwrap()),
            Box::new(|w| {
                w.move_entry(&path("/project/a.txt"), &path("/project/d"))
                    .unwrap()
            }),
            Box::new(|w| {
                w.read_diff(DiffSide::WorkingTree, path("/project/a.txt"), None)
                    .unwrap()
            }),
            Box::new(|w| w.read_branches().unwrap()),
        ];
        for operation in operations {
            let id = operation(&mut workspace);
            let request = next(&mut workspace);
            assert_eq!(request.request_id, id);
            assert!(request.identity.matches(&identity));
            assert_eq!(
                (
                    request.identity.authority,
                    request.identity.epoch,
                    request.identity.generation
                ),
                (identity.authority, identity.epoch, identity.generation)
            );
            // A reply for another tab, authority, epoch, generation or request
            // is refused before any state changes.
            let good = match &request.operation {
                Operation::DocumentOpen { .. } => document_reply(&request, "x"),
                Operation::MediaRead { .. } => reply(
                    &request,
                    Operation::MediaResult {
                        path: path("/project/p.png"),
                        state: MediaState::Missing,
                        size: 0,
                        offset: 0,
                        data: Chunk::new(vec![]).unwrap(),
                        done: true,
                    },
                ),
                Operation::DiffRead { .. } => reply(
                    &request,
                    Operation::DiffResult {
                        state: DiffState::TooLarge,
                        offset: 0,
                        data: Chunk::new(vec![]).unwrap(),
                        done: true,
                    },
                ),
                Operation::BranchRead => reply(
                    &request,
                    Operation::BranchListResult {
                        offset: 0,
                        data: Chunk::new(vec![]).unwrap(),
                        done: true,
                    },
                ),
                _ => reply(
                    &request,
                    Operation::FileOpResult {
                        reply: FileOpReply::Done {
                            done: FileOpWire::NoChange,
                        },
                    },
                ),
            };
            for mutate in [
                (|e: &mut WireEnvelope| e.identity.tab = TabCapability::random().unwrap())
                    as fn(&mut WireEnvelope),
                |e| e.identity.authority = AuthorityId([9; 16]),
                |e| e.identity.epoch += 1,
                |e| e.identity.generation += 1,
            ] {
                let mut forged = good.clone();
                mutate(&mut forged);
                assert!(workspace.accept(forged).is_err());
            }
            let mut wrong_id = good.clone();
            wrong_id.request_id += 1000;
            assert!(workspace.accept(wrong_id).is_err());
            assert!(
                workspace.pending_count() >= 1,
                "a forged reply completed nothing"
            );
            workspace.cancel(id);
        }
        // A request outside the root is not generated.
        assert!(workspace.open_document(path("/etc/passwd")).is_err());
        assert!(workspace.create_entry(&path("/etc"), "x", false).is_err());
        assert!(workspace.next_command().is_none());
    }

    #[test]
    fn a_reply_from_before_a_root_change_cannot_populate_the_new_root() {
        let mut workspace = capable(1);
        workspace.open_document(path("/project/a.txt")).unwrap();
        let stale = next(&mut workspace);
        workspace.select_root(path("/project/next")).unwrap();
        let select = next(&mut workspace);
        feed(
            &mut workspace,
            &select,
            Operation::RootResult {
                requested: path("/project/next"),
                path: path("/project/next"),
                generation: 2,
            },
        );
        assert!(workspace
            .accept(document_reply(&stale, "old root text"))
            .is_err());
        assert_eq!(workspace.identity().generation, 2);
    }

    #[test]
    fn an_older_companion_makes_the_actions_unavailable_with_a_program_neutral_reason() {
        // The frame an older companion sends has none of the new flags.
        let legacy: Capabilities = serde_json::from_str(
            r#"{"target":"LinuxX64","tmux":false,"opencode":true,"shell_cwd":false,"helper_version":"0.1.0"}"#,
        )
        .unwrap();
        let mut workspace = model(1);
        // Before the Capabilities reply nothing new is offered either.
        assert_eq!(
            workspace.open_document(path("/project/a.txt")),
            Err(ActionError::NeedsUpdatedHelper)
        );
        workspace.set_features(RemoteFeatures::from_capabilities(&legacy));
        assert_eq!(workspace.features(), Some(RemoteFeatures::default()));
        let refusals = [
            workspace.open_document(path("/project/a.txt")),
            workspace.read_media(path("/project/a.png")),
            workspace.create_entry(&path("/project"), "n", false),
            workspace.rename_entry(&path("/project/a"), "b"),
            workspace.move_entry(&path("/project/a"), &path("/project")),
            workspace.read_diff(DiffSide::Staged, path("/project/a"), None),
            workspace.read_branches(),
            workspace.start_branch_write(BranchWrite::Switch { name: "x".into() }),
            workspace.save_document(SaveRequest {
                path: path("/project/a.txt"),
                bytes: b"x".to_vec(),
                expected: version(1),
                overwrite: false,
                owner: None,
            }),
        ];
        for refusal in refusals {
            assert_eq!(refusal, Err(ActionError::NeedsUpdatedHelper));
        }
        assert_eq!(
            workspace.begin_delete(path("/project/a.txt")),
            Err(ActionError::NeedsUpdatedHelper)
        );
        let reason = ActionError::NeedsUpdatedHelper.reason();
        assert_eq!(reason, "This needs the updated server helper.");
        for program in ["OpenCode", "Grok", "Claude", "opencode", "grok", "claude"] {
            assert!(!reason.contains(program));
        }
        // Not one frame was queued for a companion that cannot decode it, and
        // today's read-only preview and listing keep working.
        assert!(workspace.next_command().is_none());
        assert!(workspace.open_preview(path("/project/a.txt")).is_ok());
        assert!(workspace.load_directory(path("/project")).is_ok());
        assert!(matches!(
            workspace.next_command().unwrap().operation,
            Operation::Preview { .. }
        ));
        // Features are per capability: a companion with only some of them.
        workspace.set_features(RemoteFeatures {
            editing: true,
            ..RemoteFeatures::default()
        });
        assert!(workspace.open_document(path("/project/a.txt")).is_ok());
        assert_eq!(
            workspace.read_media(path("/project/a.png")),
            Err(ActionError::NeedsUpdatedHelper)
        );
    }

    #[test]
    fn a_document_opens_with_the_server_version_and_a_stale_or_malformed_reply_changes_nothing() {
        let mut workspace = capable(1);
        workspace.open_document(path("/project/a.txt")).unwrap();
        let request = next(&mut workspace);
        let Some(RemoteResult::Document {
            path: opened,
            kind,
            version: stamped,
            writable,
            text,
        }) = workspace
            .accept(document_reply(&request, "one\r\ntwo\r\n"))
            .unwrap()
        else {
            panic!("a document result")
        };
        assert_eq!(opened, path("/project/a.txt"));
        assert_eq!((kind, writable), (PreviewKind::Text, true));
        assert_eq!(text, "one\r\ntwo\r\n", "CRLF is kept");
        assert_eq!(stamped, Some(version(10)));
        // A document of another path for the same request is malformed.
        workspace.open_document(path("/project/b.txt")).unwrap();
        let request = next(&mut workspace);
        let wrong = reply(
            &request,
            Operation::DocumentResult {
                path: path("/project/other.txt"),
                kind: PreviewKind::Missing,
                version: None,
                writable: false,
                offset: 0,
                data: Chunk::new(vec![]).unwrap(),
                done: true,
            },
        );
        assert!(workspace.accept(wrong).is_err());
        // The server refusing the read is a failure the caller can name.
        workspace.open_document(path("/project/c.txt")).unwrap();
        let request = next(&mut workspace);
        let failed = workspace
            .accept(reply(
                &request,
                Operation::Error {
                    code: ErrorCode::Unauthorized,
                },
            ))
            .unwrap();
        assert!(matches!(
            failed,
            Some(RemoteResult::Failed(ActionFailure {
                kind: ActionKind::Document,
                code: ErrorCode::Unauthorized,
                ..
            }))
        ));
    }

    fn save_request(bytes: &[u8], owner: Option<OwningRoot>) -> SaveRequest {
        SaveRequest {
            path: path("/project/a.txt"),
            bytes: bytes.to_vec(),
            expected: version(5),
            overwrite: false,
            owner,
        }
    }

    /// Drives one save to its commit, acknowledging every step, and returns
    /// the commit request.
    fn drive_to_commit(workspace: &mut RemoteWorkspace, bytes: &[u8]) -> (u64, WireEnvelope) {
        let mut sent = Vec::new();
        let mut commit = None;
        let mut save_id = 0;
        for _ in 0..200 {
            let Some(request) = workspace.next_command() else {
                break;
            };
            match &request.operation {
                Operation::SaveBegin {
                    save_id: id, total, ..
                } => {
                    assert_eq!(*total, bytes.len() as u64);
                    save_id = *id;
                    feed(workspace, &request, Operation::Ack);
                }
                Operation::SaveChunk { offset, data, .. } => {
                    assert_eq!(*offset as usize, sent.len(), "chunks go out in order");
                    sent.extend_from_slice(data.as_bytes());
                    feed(workspace, &request, Operation::Ack);
                }
                Operation::SaveCommit { .. } => {
                    assert_eq!(sent, bytes, "every byte was sent before the commit");
                    commit = Some(request);
                    break;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        (save_id, commit.expect("the save reached its commit"))
    }

    #[test]
    fn a_save_streams_acknowledged_chunks_then_commits_and_maps_the_server_outcome() {
        let mut workspace = capable(1);
        let bytes: Vec<u8> = (0..MAX_CHUNK_BYTES * 3 + 17)
            .map(|n| (n % 251) as u8)
            .collect();
        let id = workspace.save_document(save_request(&bytes, None)).unwrap();
        let (save_id, commit) = drive_to_commit(&mut workspace, &bytes);
        assert_eq!(id, save_id);
        let saved = workspace
            .accept(reply(
                &commit,
                Operation::SaveResult {
                    save_id,
                    outcome: SaveWire::Saved {
                        version: version(bytes.len() as u64),
                        recreated: false,
                    },
                },
            ))
            .unwrap();
        assert!(matches!(
            saved,
            Some(RemoteResult::Saved {
                outcome: SaveWire::Saved { .. },
                ..
            })
        ));
        assert_eq!(
            workspace.pending_count(),
            0,
            "nothing lingers after the commit"
        );
        assert_eq!(
            save_outcome(&SaveWire::Saved {
                version: version(1),
                recreated: false
            }),
            SaveOutcome::Saved { still_dirty: false }
        );
        // The save-conflict mapping: a changed, missing or unreadable file
        // is the unsaved-edits conflict, never an overwrite.
        for disk in [DiskWire::Changed, DiskWire::Missing, DiskWire::Unreadable] {
            assert_eq!(
                save_outcome(&SaveWire::Conflict { disk }),
                SaveOutcome::Conflict
            );
        }
        for reason in [
            SaveFailure::TooLarge,
            SaveFailure::OutsideRoot,
            SaveFailure::NotRegular,
            SaveFailure::FolderMissing,
            SaveFailure::ReadOnly,
            SaveFailure::Io,
            SaveFailure::Unauthorized,
        ] {
            let SaveOutcome::Failed(text) = save_outcome(&SaveWire::Failed { reason }) else {
                panic!("a failure maps to a message")
            };
            assert!(
                !text.is_empty() && text.contains("Nothing was written"),
                "{text}"
            );
            for program in ["OpenCode", "Grok", "Claude"] {
                assert!(!text.contains(program));
            }
        }
        // A conflict result completes the save without an overwrite.
        workspace.save_document(save_request(b"abc", None)).unwrap();
        let (save_id, commit) = drive_to_commit(&mut workspace, b"abc");
        let conflict = workspace
            .accept(reply(
                &commit,
                Operation::SaveResult {
                    save_id,
                    outcome: SaveWire::Conflict {
                        disk: DiskWire::Changed,
                    },
                },
            ))
            .unwrap();
        assert!(matches!(
            conflict,
            Some(RemoteResult::Saved {
                outcome: SaveWire::Conflict { .. },
                ..
            })
        ));
        // A refusal in the middle aborts the transfer and sends nothing more.
        workspace.save_document(save_request(&bytes, None)).unwrap();
        let begin = next(&mut workspace);
        let failed = workspace
            .accept(reply(
                &begin,
                Operation::Error {
                    code: ErrorCode::Limit,
                },
            ))
            .unwrap();
        assert!(matches!(
            failed,
            Some(RemoteResult::Failed(ActionFailure {
                kind: ActionKind::Save,
                save_id: Some(_),
                ..
            }))
        ));
        assert!(workspace.next_command().is_none());
    }

    #[test]
    fn a_retained_document_save_carries_the_root_identity_that_owned_it() {
        let mut workspace = capable(1);
        let owner = workspace.owning_root();
        assert_eq!(owner.path, path("/project"));
        assert_eq!(owner.generation, 1);
        // The tab's root changes; the retained document still names the old one.
        workspace.select_root(path("/project/next")).unwrap();
        let select = next(&mut workspace);
        feed(
            &mut workspace,
            &select,
            Operation::RootResult {
                requested: path("/project/next"),
                path: path("/project/next"),
                generation: 2,
            },
        );
        while workspace.next_command().is_some() {}
        workspace
            .save_document(save_request(b"kept", Some(owner.clone())))
            .unwrap();
        let begin = next(&mut workspace);
        let Operation::SaveBegin {
            owner: sent_owner,
            path: target,
            ..
        } = &begin.operation
        else {
            panic!("SaveBegin")
        };
        assert_eq!(sent_owner.as_ref(), Some(&owner));
        assert_eq!(target, &path("/project/a.txt"));
        assert_eq!(
            begin.identity.generation, 2,
            "the request is for the current generation"
        );
        // A document outside its named owner is never sent.
        assert!(workspace
            .save_document(SaveRequest {
                path: path("/elsewhere/a.txt"),
                ..save_request(b"x", Some(owner))
            })
            .is_err());
        // Without an owner the old root's path is outside the current root.
        assert!(workspace.save_document(save_request(b"x", None)).is_err());
    }

    #[test]
    fn a_kept_document_declares_its_root_and_release_drops_it() {
        let mut workspace = capable(1);
        let owner = workspace.owning_root();
        workspace.select_root(path("/project/next")).unwrap();
        let select = next(&mut workspace);
        feed(
            &mut workspace,
            &select,
            Operation::RootResult {
                requested: path("/project/next"),
                path: path("/project/next"),
                generation: 2,
            },
        );
        while workspace.next_command().is_some() {}
        workspace.retain_root(owner.clone()).unwrap();
        let retain = next(&mut workspace);
        assert_eq!(retain.operation, Operation::RetainRoot { owner });
        assert_eq!(retain.identity.generation, 2);
        feed(&mut workspace, &retain, Operation::Ack);
        workspace.release_root().unwrap();
        let release = next(&mut workspace);
        assert_eq!(release.operation, Operation::ReleaseRoot);
        feed(&mut workspace, &release, Operation::Ack);
        assert!(workspace.next_command().is_none());
        // An older helper is never sent either; nor a lost connection.
        let mut old = model(2);
        old.set_features(RemoteFeatures::default());
        assert_eq!(
            old.retain_root(old.owning_root()),
            Err(ActionError::NeedsUpdatedHelper)
        );
        workspace.disconnect();
        assert_eq!(workspace.release_root(), Err(ActionError::ConnectionLost));
    }

    #[test]
    fn a_root_change_declares_the_root_of_a_kept_document_before_selecting_the_next() {
        let mut workspace = capable(1);
        let owner = workspace.owning_root();
        workspace.keep_document_root(Some(owner.clone()));
        workspace.select_root(path("/project/next")).unwrap();
        // The root is declared while it is still the current one.
        let retain = next(&mut workspace);
        assert_eq!(
            retain.operation,
            Operation::RetainRoot {
                owner: owner.clone()
            }
        );
        assert_eq!(retain.identity.generation, 1);
        let select = next(&mut workspace);
        assert!(matches!(select.operation, Operation::RootSelect { .. }));
        feed(&mut workspace, &retain, Operation::Ack);
        feed(
            &mut workspace,
            &select,
            Operation::RootResult {
                requested: path("/project/next"),
                path: path("/project/next"),
                generation: 2,
            },
        );
        while workspace.next_command().is_some() {}
        assert!(workspace.root_declared(&owner));
        // A second change keeps the first root pinned: nothing is declared
        // again, and the old root is not replaced by the one just left.
        workspace.select_root(path("/project/third")).unwrap();
        let second = next(&mut workspace);
        assert!(
            matches!(second.operation, Operation::RootSelect { .. }),
            "{:?}",
            second.operation
        );
        // Releasing forgets it.
        workspace.release_root().unwrap();
        assert!(!workspace.root_declared(&owner));
    }

    /// What was asked of the server about the root it keeps, and which root was
    /// selected, as it is sent.
    fn root_frames(workspace: &mut RemoteWorkspace) -> Vec<String> {
        let mut frames = Vec::new();
        while let Some(request) = workspace.next_command() {
            frames.push(match &request.operation {
                Operation::RetainRoot { owner } => format!("retain {}", owner.generation),
                Operation::ReleaseRoot => "release".to_owned(),
                Operation::RootSelect { path } => {
                    format!("select {}", String::from_utf8_lossy(path.as_bytes()))
                }
                other => panic!("unexpected {other:?}"),
            });
        }
        frames
    }

    /// Root changes before anything was sent: what is said about the kept root
    /// goes out once, in the order it was decided and ahead of the last change.
    #[test]
    fn the_kept_root_is_declared_and_released_in_order_across_root_changes_not_sent_yet() {
        let mut workspace = capable(1);
        let owner = workspace.owning_root();
        workspace.keep_document_root(Some(owner.clone()));
        workspace.select_root(path("/project/next")).unwrap();
        workspace.select_root(path("/project/third")).unwrap();
        assert!(workspace.root_declared(&owner));
        assert_eq!(
            root_frames(&mut workspace),
            ["retain 1", "select /project/third"]
        );

        let mut workspace = capable(1);
        workspace.keep_document_root(Some(owner.clone()));
        workspace.select_root(path("/project/next")).unwrap();
        workspace.release_root().unwrap();
        workspace.select_root(path("/project/third")).unwrap();
        workspace.select_root(path("/project/last")).unwrap();
        assert!(workspace.root_declared(&owner));
        assert_eq!(
            root_frames(&mut workspace),
            ["retain 1", "release", "retain 1", "select /project/last"]
        );
    }

    /// Select `root` and take the request, which is then on its way.
    fn selecting(workspace: &mut RemoteWorkspace, root: &str) -> WireEnvelope {
        workspace.select_root(path(root)).unwrap();
        let mut selects = std::iter::from_fn(|| workspace.next_command())
            .filter(|request| matches!(request.operation, Operation::RootSelect { .. }));
        let select = selects.next().expect("the root is selected");
        assert!(selects.next().is_none());
        select
    }

    /// What the client hands over for an answer to a root request.
    fn resolved(
        workspace: &mut RemoteWorkspace,
        request: &WireEnvelope,
        result: Result<RemotePath, ErrorCode>,
        generation: u64,
    ) -> Result<Option<RemoteResult>, made_remote::protocol::ProtocolError> {
        workspace.accept_root(made_remote::protocol::RootResolution {
            identity: request.identity.clone(),
            request_id: request.request_id,
            result,
            generation,
        })
    }

    fn selected(workspace: &mut RemoteWorkspace, request: &WireEnvelope) {
        let Operation::RootSelect { path } = &request.operation else {
            panic!("{:?}", request.operation)
        };
        let generation = workspace.identity().generation + 1;
        resolved(workspace, request, Ok(path.clone()), generation).unwrap();
    }

    fn root_of(workspace: &RemoteWorkspace) -> String {
        String::from_utf8_lossy(workspace.root().as_bytes()).into_owned()
    }

    fn drained(workspace: &mut RemoteWorkspace) -> Vec<WireEnvelope> {
        std::iter::from_fn(|| workspace.next_command()).collect()
    }

    fn reads(requests: &[WireEnvelope]) -> bool {
        requests
            .iter()
            .any(|request| matches!(request.operation, Operation::List { .. }))
    }

    /// The server refuses what is sent under the root it left: one change is
    /// answered before the next is sent, and only the last one asked for is.
    #[test]
    fn a_root_change_waits_for_the_one_on_its_way_and_the_last_one_wins() {
        let mut workspace = capable(1);
        let first = selecting(&mut workspace, "/a");
        for root in ["/b", "/c", "/d", "/e"] {
            workspace.select_root(path(root)).unwrap();
            assert!(drained(&mut workspace).is_empty(), "{root} waits");
        }
        assert!(!workspace.root_settled());
        assert_eq!(
            workspace.projection().requested_root,
            Some(path("/e")),
            "the last one is what the tab is going to"
        );
        selected(&mut workspace, &first);
        let sent = drained(&mut workspace);
        assert!(!reads(&sent), "nothing is read of a root that is left");
        let [last] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(last.operation, Operation::RootSelect { path: path("/e") });
        assert_eq!(last.identity.generation, 2);
        assert_eq!(workspace.projection().root_state, Freshness::Loading);
        selected(&mut workspace, last);
        assert_eq!(root_of(&workspace), "/e");
        assert_eq!(workspace.projection().root_state, Freshness::Current);
        assert!(workspace.root_settled());
        assert!(reads(&drained(&mut workspace)));

        // Back to the one on its way: there is nothing more to ask for.
        let there = selecting(&mut workspace, "/a");
        workspace.select_root(path("/b")).unwrap();
        workspace.select_root(path("/a")).unwrap();
        selected(&mut workspace, &there);
        assert_eq!(root_of(&workspace), "/a");
        assert_eq!(workspace.projection().root_state, Freshness::Current);
        assert!(drained(&mut workspace)
            .iter()
            .all(|request| !matches!(request.operation, Operation::RootSelect { .. })));

        // Back to where it was, and one that fails, do not hold up the next.
        let away = selecting(&mut workspace, "/gone");
        workspace.select_root(path("/a")).unwrap();
        resolved(&mut workspace, &away, Err(ErrorCode::Unavailable), 4).unwrap();
        let sent = drained(&mut workspace);
        assert_eq!(sent.len(), 1);
        selected(&mut workspace, &sent[0]);
        assert_eq!(root_of(&workspace), "/a");
        assert_eq!(workspace.projection().root_state, Freshness::Current);
    }

    /// What is said about the kept root while a change is on its way is of the
    /// root after it, in order and ahead of the change that waits.
    #[test]
    fn what_is_said_about_the_kept_root_waits_for_the_change_on_its_way() {
        let mut workspace = capable(1);
        let owner = workspace.owning_root();
        workspace.keep_document_root(Some(owner.clone()));
        workspace.select_root(path("/project/next")).unwrap();
        let retain = next(&mut workspace);
        let select = next(&mut workspace);
        assert!(matches!(retain.operation, Operation::RetainRoot { .. }));
        feed(&mut workspace, &retain, Operation::Ack);
        workspace.keep_document_root(None);
        workspace.release_root().unwrap();
        workspace.select_root(path("/project/third")).unwrap();
        workspace.retain_root(owner.clone()).unwrap();
        assert!(workspace.next_command().is_none(), "it would be refused");
        selected(&mut workspace, &select);
        let sent = drained(&mut workspace);
        assert!(sent
            .iter()
            .all(|request| request.identity.generation == workspace.identity().generation));
        let [release, retain, select] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(release.operation, Operation::ReleaseRoot);
        assert_eq!(
            retain.operation,
            Operation::RetainRoot {
                owner: owner.clone()
            }
        );
        assert!(matches!(select.operation, Operation::RootSelect { .. }));
        // Their answers are taken, and a refusal is noticed.
        feed(&mut workspace, release, Operation::Ack);
        feed(
            &mut workspace,
            retain,
            Operation::Error {
                code: ErrorCode::Unauthorized,
            },
        );
        assert!(!workspace.root_declared(&owner));
        selected(&mut workspace, select);
        assert_eq!(root_of(&workspace), "/project/third");
    }

    /// What the helper can do is asked again by a root change that dropped the
    /// answer: a root to keep waits for it, and is not refused meanwhile.
    #[test]
    fn a_root_to_keep_waits_for_what_the_helper_can_do() {
        for (helper, released) in [(true, false), (false, false), (true, true)] {
            let mut workspace = model(1);
            let owner = workspace.owning_root();
            workspace.keep_document_root(Some(owner.clone()));
            let select = selecting(&mut workspace, "/project/next");
            selected(&mut workspace, &select);
            drained(&mut workspace);
            workspace.retain_root(owner.clone()).unwrap();
            assert!(!workspace.root_declared(&owner) && drained(&mut workspace).is_empty());
            if released {
                assert_eq!(
                    workspace.release_root(),
                    Err(ActionError::NeedsUpdatedHelper)
                );
            }
            workspace.set_features(RemoteFeatures {
                editing: helper,
                ..RemoteFeatures::default()
            });
            let sent = drained(&mut workspace);
            let sends = helper && !released;
            assert_eq!(sent.len(), usize::from(sends));
            assert_eq!(workspace.root_declared(&owner), sends);
            if sends {
                assert_eq!(sent[0].identity.generation, 2);
                assert_eq!(sent[0].operation, Operation::RetainRoot { owner });
            }
            let lost = workspace.take_lost();
            assert_eq!(lost.len(), usize::from(!helper), "{lost:?}");
            assert!(lost.iter().all(|lost| lost.kind == ActionKind::Retain));
        }
    }

    /// The root has changed, whatever has no room behind what waited for it:
    /// that is asked for later, the folder the shell reported too.
    #[test]
    fn a_root_change_is_over_when_there_is_no_room_for_what_follows_it() {
        for waiting in 0..9 {
            let mut workspace = capable(1);
            workspace.set_watch_dirs(true);
            let select = selecting(&mut workspace, "/next");
            for _ in 0..waiting {
                workspace.release_root().unwrap();
            }
            let identity = workspace.identity().clone();
            workspace.report_shell_cwd(&identity, path("/cd")).unwrap();
            let there = resolved(&mut workspace, &select, Ok(path("/next")), 2);
            assert_eq!(there, Ok(Some(RemoteResult::Root(path("/next")))));
            assert_eq!(workspace.identity().generation, 2, "{waiting}");
            assert_eq!(workspace.projection().root_state, Freshness::Current);
            let mut sent = Vec::new();
            if waiting > 2 {
                // Not tried over and over while there is no room.
                let unanswered = drained(&mut workspace);
                workspace.expire(Instant::now()).unwrap();
                assert!(drained(&mut workspace).is_empty(), "{waiting}");
                for request in unanswered.into_iter().rev() {
                    workspace.requeue(request);
                }
            }
            for round in 0..6 {
                for request in drained(&mut workspace) {
                    let answer = match &request.operation {
                        Operation::Cancel { .. } => continue,
                        Operation::ReleaseRoot => Operation::Ack,
                        Operation::WatchDir { path } => Operation::Changed { path: path.clone() },
                        _ => Operation::Error {
                            code: ErrorCode::Unavailable,
                        },
                    };
                    assert_eq!(request.identity.generation, 2);
                    sent.push(request.operation.clone());
                    if !matches!(request.operation, Operation::RootValidate { .. }) {
                        feed(&mut workspace, &request, answer);
                    }
                }
                workspace.expire(Instant::now()).unwrap();
                if round > 2 {
                    assert!(drained(&mut workspace).is_empty(), "{waiting} {round}");
                }
            }
            let count =
                |what: fn(&Operation) -> bool| sent.iter().filter(|sent| what(sent)).count();
            assert_eq!(
                count(|sent| matches!(sent, Operation::RootValidate { .. })),
                1
            );
            assert!(count(|sent| matches!(sent, Operation::List { .. })) >= 1);
            assert!(count(|sent| matches!(sent, Operation::GitRead { .. })) >= 8);
            assert!(count(|sent| matches!(sent, Operation::SessionState)) >= 1);
        }
    }

    /// A view with no usable folder ends the follow: the folder the shell
    /// reported meanwhile is asked about all the same.
    #[test]
    fn a_folder_reported_during_a_change_that_is_given_up_is_asked_about() {
        let mut workspace = capable(1);
        let _select = selecting(&mut workspace, "/a");
        let identity = workspace.identity().clone();
        workspace.report_shell_cwd(&identity, path("/cd")).unwrap();
        assert!(drained(&mut workspace).is_empty());
        let mut snapshot = active_snapshot(1, "/a");
        snapshot.sessions[0].directory = None;
        let event = Operation::SessionSnapshot { snapshot };
        workspace
            .accept_session_event(WireEnvelope::new(identity, 1, event))
            .unwrap();
        assert!(drained(&mut workspace)
            .iter()
            .any(|sent| sent.operation == Operation::RootValidate { path: path("/cd") }));
    }

    /// A change that is not answered holds the one that waits for it only so
    /// long; one nothing waits for has the time of a slow server.
    #[test]
    fn a_root_change_that_is_not_answered_holds_the_next_one_only_so_long() {
        use made_remote::protocol::RPC_TIMEOUT;
        let now = Instant::now();
        // Nothing waits: a slow answer is taken, and what is kept open has not
        // run out of time with it.
        let mut workspace = capable(1);
        let owner = workspace.owning_root();
        let change = selecting(&mut workspace, "/slow");
        workspace.retain_root(owner.clone()).unwrap();
        let said = Instant::now();
        std::thread::sleep(Duration::from_millis(30));
        let late = now + 2 * RPC_BOUND;
        assert!(workspace.expire(late).unwrap().is_empty());
        assert!(drained(&mut workspace).is_empty());
        selected(&mut workspace, &change);
        let retain = next(&mut workspace);
        assert_eq!(retain.operation, Operation::RetainRoot { owner });
        // From here on it has.
        let held = said + RPC_BOUND + Duration::from_millis(15);
        assert!(!workspace.expire(held).unwrap().contains(&retain.request_id));
        let ended = workspace.expire(Instant::now() + RPC_BOUND).unwrap();
        assert!(ended.contains(&retain.request_id));
        assert_eq!(root_of(&workspace), "/slow");

        // The server took it, or did not, or is an older one that names no
        // generation; a document is kept open meanwhile.
        for (took, names) in [(true, true), (false, true), (true, false)] {
            let mut workspace = capable(1);
            let owner = workspace.owning_root();
            let first = selecting(&mut workspace, "/a");
            workspace.keep_document_root(Some(owner.clone()));
            workspace.retain_root(owner.clone()).unwrap();
            workspace.select_root(path("/b")).unwrap();
            workspace.select_root(path("/c")).unwrap();
            let soon = now + RPC_BOUND - Duration::from_secs(1);
            assert!(workspace.expire(soon).unwrap().is_empty());
            assert!(drained(&mut workspace).is_empty());
            let ended = workspace.expire(Instant::now() + RPC_BOUND).unwrap();
            assert_eq!(ended, [first.request_id]);
            let mut sent = drained(&mut workspace);
            sent.retain(|sent| !matches!(sent.operation, Operation::Cancel { .. }));
            let [select] = &sent[..] else {
                panic!("what is kept is said once it is known where: {sent:?}")
            };
            assert_eq!(select.operation, Operation::RootSelect { path: path("/c") });
            assert!(!workspace.root_settled());
            // What the first one answers after that is nothing.
            assert!(resolved(&mut workspace, &first, Ok(path("/a")), 2).is_err());
            assert_eq!(root_of(&workspace), "/project");
            if !names {
                resolved(&mut workspace, select, Err(ErrorCode::Stale), 1).unwrap();
                assert_eq!(
                    workspace.projection().root_state,
                    Freshness::Unavailable(ErrorCode::Stale)
                );
                assert!(!reads(&drained(&mut workspace)));
                continue;
            }
            let retain = Operation::RetainRoot {
                owner: owner.clone(),
            };
            let generation = if took {
                resolved(&mut workspace, select, Err(ErrorCode::Stale), 2).unwrap();
                let sent = drained(&mut workspace);
                let [kept, again] = &sent[..] else {
                    panic!("{sent:?}")
                };
                assert_eq!(kept.operation, retain);
                assert_eq!(again.operation, select.operation);
                feed(&mut workspace, kept, Operation::Ack);
                resolved(&mut workspace, again, Ok(path("/c")), 3).unwrap();
                3
            } else {
                selected(&mut workspace, select);
                let sent = drained(&mut workspace);
                assert_eq!(sent[0].operation, retain);
                assert_eq!(sent[0].identity.generation, 2);
                feed(&mut workspace, &sent[0], Operation::Ack);
                2
            };
            assert!(workspace.root_declared(&owner));
            assert_eq!(workspace.identity().generation, generation);
            assert_eq!(root_of(&workspace), "/c");
            assert_eq!(workspace.projection().root_state, Freshness::Current);
            assert!(workspace.take_lost().is_empty());
        }

        // Not answered for ever either: what is kept is not held with it.
        let mut workspace = capable(1);
        let owner = workspace.owning_root();
        selecting(&mut workspace, "/a");
        workspace.retain_root(owner).unwrap();
        workspace.select_root(path("/b")).unwrap();
        workspace.expire(Instant::now() + RPC_BOUND).unwrap();
        drained(&mut workspace);
        workspace.expire(Instant::now() + RPC_TIMEOUT).unwrap();
        assert_eq!(
            workspace.projection().root_state,
            Freshness::Unavailable(ErrorCode::Timeout)
        );
        let last = selecting(&mut workspace, "/d");
        resolved(&mut workspace, &last, Err(ErrorCode::Stale), 2).unwrap();
        let last = drained(&mut workspace).pop().unwrap();
        resolved(&mut workspace, &last, Ok(path("/d")), 3).unwrap();
        assert_eq!(root_of(&workspace), "/d");
    }

    /// A server that says which generation it is at took a root change whose
    /// answer was lost: the root is selected again under it. One that does not
    /// say, as an older one, leaves the tab as it was: unavailable.
    #[test]
    fn a_stale_refusal_that_names_the_generation_selects_the_root_again() {
        let stale = Err(ErrorCode::Stale);
        let mut workspace = capable(1);
        let first = selecting(&mut workspace, "/a");
        resolved(&mut workspace, &first, stale.clone(), 7).unwrap();
        let sent = drained(&mut workspace);
        let [again] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(again.operation, first.operation);
        let there = Ok(path("/a"));
        resolved(&mut workspace, again, there, 8).unwrap();
        assert_eq!(root_of(&workspace), "/a");
        assert_eq!(workspace.identity().generation, 8);
        assert_eq!(workspace.projection().root_state, Freshness::Current);
        drained(&mut workspace);

        // Not for ever, whatever it names.
        let mut request = selecting(&mut workspace, "/b");
        for generation in 9..12 {
            resolved(&mut workspace, &request, stale.clone(), generation).unwrap();
            let mut sent = drained(&mut workspace);
            assert_eq!(sent.len(), 1, "{generation}");
            request = sent.remove(0);
        }
        resolved(&mut workspace, &request, stale.clone(), 12).unwrap();
        assert!(drained(&mut workspace).is_empty());
        assert_eq!(
            workspace.projection().root_state,
            Freshness::Unavailable(ErrorCode::Stale)
        );
        assert!(workspace.root_settled());

        // An older server names nothing.
        let mut workspace = capable(1);
        let first = selecting(&mut workspace, "/a");
        resolved(&mut workspace, &first, stale, 1).unwrap();
        assert!(drained(&mut workspace).is_empty());
        assert_eq!(
            workspace.projection().root_state,
            Freshness::Unavailable(ErrorCode::Stale)
        );
        assert!(workspace.root_settled());
    }

    /// The connection is lost while a root is selected, and back.
    #[test]
    fn a_root_change_lost_with_the_connection_ends_where_it_was_going() {
        let stale = || Err(ErrorCode::Stale);
        let reattached = |workspace: &mut RemoteWorkspace| {
            workspace.disconnect();
            let epoch = workspace.identity().epoch + 1;
            workspace.reattach(epoch).unwrap();
            features(workspace);
            let sent = drained(workspace);
            let [validate] = &sent[..] else {
                panic!("{sent:?}")
            };
            assert!(matches!(validate.operation, Operation::RootValidate { .. }));
            validate.clone()
        };
        // The server took it, and another one was waiting or not; also when
        // the connection is lost again before the root is settled.
        for (waiting, target) in [(None, "/a"), (Some("/b"), "/b")] {
            for losses in 1..4 {
                let mut workspace = capable(1);
                let owner = workspace.owning_root();
                workspace.keep_document_root(Some(owner.clone()));
                selecting(&mut workspace, "/a");
                if let Some(root) = waiting {
                    workspace.select_root(path(root)).unwrap();
                }
                for loss in 1..=losses {
                    let validate = reattached(&mut workspace);
                    resolved(&mut workspace, &validate, stale(), 1 + loss).unwrap();
                }
                let sent = drained(&mut workspace);
                let [retain, select] = &sent[..] else {
                    panic!("{sent:?}")
                };
                // The root the edits are of is declared again, ahead of it.
                assert_eq!(
                    retain.operation,
                    Operation::RetainRoot {
                        owner: owner.clone()
                    }
                );
                assert_eq!(
                    select.operation,
                    Operation::RootSelect { path: path(target) }
                );
                let there = Ok(path(target));
                resolved(&mut workspace, select, there, 2 + losses).unwrap();
                assert_eq!(root_of(&workspace), target);
                assert_eq!(workspace.projection().root_state, Freshness::Current);
                let sent = drained(&mut workspace);
                assert!(reads(&sent));
                assert!(
                    sent.iter()
                        .any(|request| matches!(request.operation, Operation::GrokState)),
                    "it is the resnapshot"
                );
            }
        }
        // It never reached the server: the tab is where it was.
        let mut workspace = capable(1);
        selecting(&mut workspace, "/a");
        let validate = reattached(&mut workspace);
        resolved(&mut workspace, &validate, Ok(path("/project")), 1).unwrap();
        assert_eq!(root_of(&workspace), "/project");
        assert_eq!(workspace.projection().root_state, Freshness::Current);
        assert!(drained(&mut workspace)
            .iter()
            .all(|request| !matches!(request.operation, Operation::RootSelect { .. })));
        // A later loss with none on its way does not bring it back.
        let validate = reattached(&mut workspace);
        resolved(&mut workspace, &validate, stale(), 5).unwrap();
        let sent = drained(&mut workspace);
        assert_eq!(
            sent.last().unwrap().operation,
            Operation::RootSelect {
                path: path("/project")
            }
        );
        // An older server says nothing: unavailable, and nothing is sent.
        let mut workspace = capable(1);
        selecting(&mut workspace, "/a");
        let validate = reattached(&mut workspace);
        resolved(&mut workspace, &validate, stale(), 1).unwrap();
        assert!(drained(&mut workspace).is_empty());
        assert_eq!(
            workspace.projection().root_state,
            Freshness::Unavailable(ErrorCode::Stale)
        );
    }

    /// An answer that cannot be used ends the change: the tab says the root is
    /// unavailable, and another one can be selected.
    #[test]
    fn a_root_answer_that_cannot_be_used_leaves_no_change_under_way() {
        for case in 0..4 {
            let mut workspace = capable(1);
            let request = if case == 3 {
                workspace.disconnect();
                workspace.reattach(2).unwrap();
                next(&mut workspace)
            } else {
                selecting(&mut workspace, "/a")
            };
            if case == 2 {
                // Not an answer to it at all.
                assert!(workspace.accept(reply(&request, Operation::Ack)).is_err());
            } else {
                let (result, generation) = match case {
                    0 => (Ok(path("/elsewhere")), 2),
                    1 => (Ok(path("/a")), 0),
                    _ => (Ok(path("/elsewhere")), 1),
                };
                assert!(resolved(&mut workspace, &request, result, generation).is_err());
            }
            assert_eq!(
                workspace.projection().root_state,
                Freshness::Unavailable(ErrorCode::InvalidRequest),
                "{case}"
            );
            assert!(workspace.root_settled(), "{case}");
            assert_eq!(root_of(&workspace), "/project");
            let again = selecting(&mut workspace, "/b");
            selected(&mut workspace, &again);
            assert_eq!(root_of(&workspace), "/b");
            assert_eq!(workspace.projection().root_state, Freshness::Current);
        }
    }

    /// A helper that predates them is sent neither deletion.
    #[test]
    fn only_a_helper_that_can_is_asked_to_force_or_to_delete_on_a_remote() {
        use made_remote::git_branch::BranchWrite;
        let writes = [
            BranchWrite::ForceDelete { name: "x".into() },
            BranchWrite::DeleteRemote {
                remote: "origin".into(),
                name: "x".into(),
            },
        ];
        for git_branch_delete in [false, true] {
            for write in &writes {
                let mut workspace = model(1);
                workspace.set_features(RemoteFeatures {
                    git_branches: true,
                    git_branch_delete,
                    ..RemoteFeatures::default()
                });
                drained(&mut workspace);
                let asked = workspace.start_branch_write(write.clone());
                if git_branch_delete {
                    assert!(asked.is_ok(), "{asked:?}");
                } else {
                    assert_eq!(asked, Err(ActionError::NeedsUpdatedHelper));
                    assert!(drained(&mut workspace).is_empty());
                }
            }
        }
    }

    /// The shell says its folder once: with no room to ask about it, and
    /// without an answer, it is asked about again.
    #[test]
    fn a_shell_folder_that_could_not_be_checked_is_checked_later() {
        let asked = |workspace: &mut RemoteWorkspace| {
            drained(workspace)
                .into_iter()
                .filter(|request| {
                    request.operation == Operation::RootValidate { path: path("/cd") }
                })
                .count()
        };
        let mut workspace = capable(1);
        while workspace.release_root().is_ok() {}
        let identity = workspace.identity().clone();
        assert!(workspace.report_shell_cwd(&identity, path("/cd")).is_err());
        assert_eq!(asked(&mut workspace), 0);
        // What filled the queue ends, and there is room again.
        workspace
            .expire(Instant::now() + Duration::from_secs(30))
            .unwrap();
        workspace.expire(Instant::now()).unwrap();
        assert_eq!(asked(&mut workspace), 1);
        // No answer within the bound.
        workspace
            .expire(Instant::now() + Duration::from_secs(600))
            .unwrap();
        workspace.expire(Instant::now()).unwrap();
        assert_eq!(asked(&mut workspace), 1);
    }

    /// A folder the shell reports while the root changes is asked about when
    /// the change is over, and the last one reported is followed.
    #[test]
    fn a_burst_of_shell_folders_settles_on_the_last_one() {
        let mut workspace = capable(1);
        let report = |workspace: &mut RemoteWorkspace, folder: &str| {
            let identity = workspace.identity().clone();
            workspace.report_shell_cwd(&identity, path(folder)).unwrap();
        };
        let validate = |workspace: &mut RemoteWorkspace| {
            let mut sent = drained(workspace);
            sent.retain(|request| matches!(request.operation, Operation::RootValidate { .. }));
            assert!(sent.len() <= 1);
            sent.pop()
        };
        report(&mut workspace, "/1");
        let asked = validate(&mut workspace).expect("at once");
        resolved(&mut workspace, &asked, Ok(path("/1")), 1).unwrap();
        let select = next(&mut workspace);
        for folder in ["/2", "/3", "/4"] {
            report(&mut workspace, folder);
            assert!(validate(&mut workspace).is_none(), "it would be refused");
        }
        selected(&mut workspace, &select);
        let asked = validate(&mut workspace).expect("the last one is asked about");
        assert_eq!(
            asked.operation,
            Operation::RootValidate { path: path("/4") }
        );
        assert_eq!(asked.identity.generation, 2);
        resolved(&mut workspace, &asked, Ok(path("/4")), 2).unwrap();
        let select = drained(&mut workspace)
            .into_iter()
            .find(|request| matches!(request.operation, Operation::RootSelect { .. }))
            .unwrap();
        selected(&mut workspace, &select);
        assert_eq!(root_of(&workspace), "/4");
        assert_eq!(workspace.shell_cwd(), Some(&path("/4")));
        assert!(validate(&mut workspace).is_none(), "it was answered");
        // One that was asked about when the root began to change, and one
        // after a change that failed.
        report(&mut workspace, "/5");
        let select = selecting(&mut workspace, "/a");
        selected(&mut workspace, &select);
        let asked = validate(&mut workspace).expect("asked about again");
        assert_eq!(
            asked.operation,
            Operation::RootValidate { path: path("/5") }
        );
        let select = selecting(&mut workspace, "/gone");
        resolved(&mut workspace, &select, Err(ErrorCode::Unavailable), 4).unwrap();
        assert!(validate(&mut workspace).is_some());
        // Refused as stale by a server that is ahead: after the root.
        report(&mut workspace, "/6");
        let asked = validate(&mut workspace).unwrap();
        resolved(&mut workspace, &asked, Err(ErrorCode::Stale), 9).unwrap();
        let select = drained(&mut workspace).pop().unwrap();
        resolved(&mut workspace, &select, Ok(path("/a")), 10).unwrap();
        assert_eq!(
            validate(&mut workspace).unwrap().operation,
            Operation::RootValidate { path: path("/6") }
        );
    }

    #[test]
    fn a_save_during_disconnection_fails_with_the_ssh_09_reason_keeps_the_edits_and_replays_nothing(
    ) {
        let mut workspace = capable(1);
        workspace.disconnect();
        let error = workspace
            .save_document(save_request(b"edited", None))
            .unwrap_err();
        assert_eq!(error, ActionError::ConnectionLost);
        assert_eq!(
            error.reason(),
            "The SSH connection was lost; the remote session state is unknown until it reconnects."
        );
        assert_eq!(
            ActionError::NotAttached.reason(),
            "The SSH session is not attached."
        );
        assert!(
            workspace.next_command().is_none(),
            "nothing was queued to send later"
        );
        // The connection returns: no write is replayed, and a new save works.
        workspace.reattach(2).unwrap();
        features(&mut workspace);
        let mut observed = Vec::new();
        while let Some(request) = workspace.next_command() {
            observed.push(request.operation);
        }
        assert!(
            !observed.iter().any(|operation| matches!(
                operation,
                Operation::SaveBegin { .. }
                    | Operation::SaveChunk { .. }
                    | Operation::SaveCommit { .. }
                    | Operation::FileCreate { .. }
                    | Operation::FileRename { .. }
                    | Operation::FileMove { .. }
                    | Operation::DeletePermanent { .. }
                    | Operation::BranchWriteStart { .. }
            )),
            "nothing a write was replayed: {observed:?}"
        );
        workspace
            .save_document(save_request(b"edited", None))
            .unwrap();
        assert!(matches!(
            next(&mut workspace).operation,
            Operation::SaveBegin { .. }
        ));
        // A save in flight when the connection drops is lost, not resumed.
        workspace
            .save_document(save_request(b"second", None))
            .unwrap();
        workspace.disconnect();
        let lost = workspace.take_lost();
        assert!(
            lost.iter().any(|failure| failure.kind == ActionKind::Save),
            "{lost:?}"
        );
        assert!(workspace.take_lost().is_empty());
        workspace.reattach(3).unwrap();
        features(&mut workspace);
        while let Some(request) = workspace.next_command() {
            assert!(!matches!(
                request.operation,
                Operation::SaveBegin { .. }
                    | Operation::SaveChunk { .. }
                    | Operation::SaveCommit { .. }
            ));
        }
        // Not attached at all: the other transport reason.
        let mut unattached = capable(2);
        unattached.project_unavailable(ErrorCode::Unavailable);
        assert_eq!(
            unattached.create_entry(&path("/project"), "n", false),
            Err(ActionError::NotAttached)
        );
    }

    #[test]
    fn file_operations_report_their_result_and_failures_by_closed_reason() {
        let mut workspace = capable(1);
        workspace
            .create_entry(&path("/project/dir"), "new.txt", false)
            .unwrap();
        let request = next(&mut workspace);
        assert!(matches!(
            &request.operation,
            Operation::FileCreate { name, directory: false, .. } if name == "new.txt"
        ));
        let done = workspace
            .accept(reply(
                &request,
                Operation::FileOpResult {
                    reply: FileOpReply::Done {
                        done: FileOpWire::Created {
                            path: path("/project/dir/new.txt"),
                            directory: false,
                        },
                    },
                },
            ))
            .unwrap();
        assert!(matches!(
            done,
            Some(RemoteResult::FileOp(FileOpReply::Done {
                done: FileOpWire::Created { .. }
            }))
        ));
        // A name is data: a hostile name is sent as the field it is.
        workspace
            .rename_entry(&path("/project/a.txt"), "x; rm -rf /")
            .unwrap();
        let request = next(&mut workspace);
        assert!(matches!(
            &request.operation,
            Operation::FileRename { name, .. } if name == "x; rm -rf /"
        ));
        let refused = workspace
            .accept(reply(
                &request,
                Operation::FileOpResult {
                    reply: FileOpReply::Failed {
                        reason: FileFailure::OutsideRoot,
                    },
                },
            ))
            .unwrap();
        assert!(matches!(
            refused,
            Some(RemoteResult::FileOp(FileOpReply::Failed {
                reason: FileFailure::OutsideRoot
            }))
        ));
        for reason in [
            FileFailure::InvalidName,
            FileFailure::OutsideRoot,
            FileFailure::RootNotOperable,
            FileFailure::SourceMissing,
            FileFailure::NotAFolder,
            FileFailure::NameTaken,
            FileFailure::MoveIntoSelf,
            FileFailure::CrossesFilesystem,
            FileFailure::PermissionDenied,
            FileFailure::ReadOnlyFilesystem,
            FileFailure::Io,
        ] {
            let text = file_failure_reason(reason);
            assert!(!text.is_empty());
            for program in ["OpenCode", "Grok", "Claude"] {
                assert!(!text.contains(program));
            }
        }
        // A reply to a root that has since changed is dropped.
        workspace
            .move_entry(&path("/project/a"), &path("/project/dir"))
            .unwrap();
        let request = next(&mut workspace);
        workspace.disconnect();
        workspace.reattach(2).unwrap();
        assert!(workspace
            .accept(reply(
                &request,
                Operation::FileOpResult {
                    reply: FileOpReply::Done {
                        done: FileOpWire::NoChange
                    }
                }
            ))
            .is_err());
    }

    #[test]
    fn the_delete_confirmation_variant_follows_the_servers_recoverability_and_every_failure_is_not_recoverable(
    ) {
        let target = path("/project/a.txt");
        let checked = |workspace: &mut RemoteWorkspace, recoverable| {
            workspace.begin_delete(target.clone()).unwrap();
            assert_eq!(
                workspace
                    .projection()
                    .delete
                    .as_ref()
                    .map(|flow| flow.stage),
                Some(DeleteStage::Determining),
                "no delete action is offered while the determination runs"
            );
            let request = next(workspace);
            assert!(matches!(request.operation, Operation::DeleteCheck { .. }));
            (request, recoverable)
        };
        // Recoverable: ordinary confirmation.
        let mut workspace = capable(1);
        let (request, recoverable) = checked(&mut workspace, true);
        feed(
            &mut workspace,
            &request,
            Operation::DeleteChecked {
                path: target.clone(),
                recoverable,
            },
        );
        assert_eq!(
            workspace.projection().delete.as_ref().unwrap().stage,
            DeleteStage::Ordinary
        );
        // Confirming repeats the determination on the server before removing.
        workspace.confirm_delete().unwrap();
        let request = next(&mut workspace);
        assert!(matches!(
            request.operation,
            Operation::DeletePermanent { recheck: true, .. }
        ));
        // It is no longer recoverable: nothing was removed, the permanent
        // confirmation is shown instead.
        let outcome = workspace
            .accept(reply(
                &request,
                Operation::DeleteResult {
                    outcome: DeleteWire::NoLongerRecoverable,
                },
            ))
            .unwrap();
        assert!(matches!(
            outcome,
            Some(RemoteResult::Deleted(DeleteWire::NoLongerRecoverable))
        ));
        assert_eq!(
            workspace.projection().delete.as_ref().unwrap().stage,
            DeleteStage::Permanent
        );
        workspace.confirm_delete().unwrap();
        let request = next(&mut workspace);
        assert!(matches!(
            request.operation,
            Operation::DeletePermanent { recheck: false, .. }
        ));
        let done = workspace
            .accept(reply(
                &request,
                Operation::DeleteResult {
                    outcome: DeleteWire::Removed {
                        path: target.clone(),
                        removed: 1,
                    },
                },
            ))
            .unwrap();
        assert!(matches!(
            done,
            Some(RemoteResult::Deleted(DeleteWire::Removed { .. }))
        ));
        assert!(workspace.projection().delete.is_none());

        // Not recoverable, a refusal, a timeout, a stale or malformed reply
        // and a lost connection are all the permanent confirmation.
        let mut workspace = capable(2);
        let (request, recoverable) = checked(&mut workspace, false);
        feed(
            &mut workspace,
            &request,
            Operation::DeleteChecked {
                path: target.clone(),
                recoverable,
            },
        );
        assert_eq!(
            workspace.projection().delete.as_ref().unwrap().stage,
            DeleteStage::Permanent
        );
        let mut workspace = capable(3);
        let (request, _) = checked(&mut workspace, true);
        feed(
            &mut workspace,
            &request,
            Operation::Error {
                code: ErrorCode::Unavailable,
            },
        );
        assert_eq!(
            workspace.projection().delete.as_ref().unwrap().stage,
            DeleteStage::Permanent
        );
        let mut workspace = capable(4);
        let (_request, _) = checked(&mut workspace, true);
        workspace
            .expire(Instant::now() + RPC_BOUND + Duration::from_secs(1))
            .unwrap();
        assert_eq!(
            workspace.projection().delete.as_ref().unwrap().stage,
            DeleteStage::Permanent
        );
        let mut workspace = capable(5);
        let (request, _) = checked(&mut workspace, true);
        // A reply for another path is malformed; it is refused and the dialog
        // is the permanent one, never the ordinary one it would have implied.
        assert!(workspace
            .accept(reply(
                &request,
                Operation::DeleteChecked {
                    path: path("/project/other"),
                    recoverable: true,
                },
            ))
            .is_err());
        assert_eq!(
            workspace.projection().delete.as_ref().unwrap().stage,
            DeleteStage::Permanent
        );
        let mut workspace = capable(6);
        let (request, _) = checked(&mut workspace, true);
        let mut stale = reply(
            &request,
            Operation::DeleteChecked {
                path: target.clone(),
                recoverable: true,
            },
        );
        stale.identity.epoch += 1;
        assert!(workspace.accept(stale).is_err());
        workspace.disconnect();
        assert_eq!(
            workspace.projection().delete.as_ref().unwrap().stage,
            DeleteStage::Permanent
        );
        // Confirming over a lost connection is refused with the transport reason.
        assert_eq!(workspace.confirm_delete(), Err(ActionError::ConnectionLost));
        assert!(workspace.next_command().is_none());
        // Cancelling removes the dialog and sends nothing.
        let mut workspace = capable(7);
        let _ = checked(&mut workspace, true);
        workspace.cancel_delete();
        assert!(workspace.projection().delete.is_none());
    }

    #[test]
    fn media_bytes_are_gathered_only_up_to_the_cap_and_an_over_cap_file_transfers_nothing() {
        let mut workspace = capable(1);
        workspace.read_media(path("/project/p.png")).unwrap();
        let request = next(&mut workspace);
        let frame = |state, size, offset, data: &[u8], done| {
            reply(
                &request,
                Operation::MediaResult {
                    path: path("/project/p.png"),
                    state,
                    size,
                    offset,
                    data: Chunk::new(data.to_vec()).unwrap(),
                    done,
                },
            )
        };
        assert_eq!(
            workspace
                .accept(frame(MediaState::Loaded, 6, 0, b"abc", false))
                .unwrap(),
            None
        );
        let Some(RemoteResult::Media {
            bytes, state, size, ..
        }) = workspace
            .accept(frame(MediaState::Loaded, 6, 3, b"def", true))
            .unwrap()
        else {
            panic!("media result")
        };
        assert_eq!(
            (state, size, bytes.as_slice()),
            (MediaState::Loaded, 6, &b"abcdef"[..])
        );
        workspace.read_media(path("/project/p.png")).unwrap();
        let request = next(&mut workspace);
        let too_large = reply(
            &request,
            Operation::MediaResult {
                path: path("/project/p.png"),
                state: MediaState::TooLarge,
                size: 20 * 1024 * 1024,
                offset: 0,
                data: Chunk::new(vec![]).unwrap(),
                done: true,
            },
        );
        assert!(matches!(
            workspace.accept(too_large).unwrap(),
            Some(RemoteResult::Media { state: MediaState::TooLarge, bytes, .. }) if bytes.is_empty()
        ));
        // A stream that is cut short (ends before its stated size) is refused.
        workspace.read_media(path("/project/p.png")).unwrap();
        let request = next(&mut workspace);
        let short = reply(
            &request,
            Operation::MediaResult {
                path: path("/project/p.png"),
                state: MediaState::Loaded,
                size: 10,
                offset: 0,
                data: Chunk::new(b"abc".to_vec()).unwrap(),
                done: true,
            },
        );
        assert!(short.validate().is_err());
    }

    #[test]
    fn diff_text_reads_back_as_the_same_diff_the_local_read_produces() {
        let mut workspace = capable(1);
        workspace
            .read_diff(DiffSide::WorkingTree, path("/project/a.txt"), None)
            .unwrap();
        let request = next(&mut workspace);
        let text =
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1,2 @@\n one\n+two\n";
        let done = workspace
            .accept(reply(
                &request,
                Operation::DiffResult {
                    state: DiffState::Text,
                    offset: 0,
                    data: Chunk::new(text.as_bytes().to_vec()).unwrap(),
                    done: true,
                },
            ))
            .unwrap();
        let Some(RemoteResult::Diff(diff)) = done else {
            panic!("a diff result")
        };
        let parsed = diff.into_read();
        assert_eq!(
            parsed,
            made_remote::git_diff::GitDiffRead::Ready(made_remote::git_diff::parse_diff(
                text, false
            ))
        );
        // A diff the server marked too large, and a failed read.
        workspace
            .read_diff(DiffSide::Untracked, path("/project/n.txt"), None)
            .unwrap();
        let request = next(&mut workspace);
        let Some(RemoteResult::Diff(diff)) = workspace
            .accept(reply(
                &request,
                Operation::DiffResult {
                    state: DiffState::TooLarge,
                    offset: 0,
                    data: Chunk::new(vec![]).unwrap(),
                    done: true,
                },
            ))
            .unwrap()
        else {
            panic!("a diff result")
        };
        assert_eq!(
            diff.into_read(),
            made_remote::git_diff::GitDiffRead::TooLarge
        );
        workspace
            .read_diff(DiffSide::Staged, path("/project/n.txt"), None)
            .unwrap();
        let request = next(&mut workspace);
        let Some(RemoteResult::Diff(diff)) = workspace
            .accept(reply(
                &request,
                Operation::DiffResult {
                    state: DiffState::Unavailable,
                    offset: 0,
                    data: Chunk::new(b"git is not available".to_vec()).unwrap(),
                    done: true,
                },
            ))
            .unwrap()
        else {
            panic!("a diff result")
        };
        assert!(matches!(
            diff.into_read(),
            made_remote::git_diff::GitDiffRead::Unavailable { reason } if reason == "git is not available"
        ));
    }

    fn list_reply(request: &WireEnvelope, read: &BranchListRead) -> WireEnvelope {
        let bytes = serde_json::to_vec(read).unwrap();
        reply(
            request,
            Operation::BranchListResult {
                offset: 0,
                data: Chunk::new(bytes).unwrap(),
                done: true,
            },
        )
    }

    fn branch_list() -> BranchListRead {
        BranchListRead::Ready(BranchList {
            current: Some("main".into()),
            locals: vec![LocalBranch {
                name: "main".into(),
                upstream: None,
            }],
            remotes: vec![],
        })
    }

    #[test]
    fn a_branch_write_still_running_past_the_rpc_bound_is_running_not_failed_or_unknown() {
        let mut workspace = capable(1);
        let now = Instant::now();
        workspace
            .start_branch_write(BranchWrite::Switch { name: "dev".into() })
            .unwrap();
        assert_eq!(
            workspace.projection().branch_write.as_ref().unwrap().phase,
            BranchWritePhase::Starting
        );
        let start = next(&mut workspace);
        assert!(matches!(
            start.operation,
            Operation::BranchWriteStart { .. }
        ));
        // The acknowledgement arrives within the bound.
        workspace
            .accept(reply(
                &start,
                Operation::BranchWriteStarted {
                    write_id: 7,
                    fresh: true,
                },
            ))
            .unwrap();
        assert_eq!(
            workspace.projection().branch_write.as_ref().unwrap().phase,
            BranchWritePhase::Running { write_id: 7 }
        );
        // A second write is refused while one is running: one write at a time.
        assert_eq!(
            workspace.start_branch_write(BranchWrite::Create { name: "x".into() }),
            Err(ActionError::Busy)
        );
        // Far past the 10 s bound and the 9 s git deadline, with the connection
        // alive: each status read is answered `Running`; the row never turns
        // failed or unknown.
        let mut clock = now;
        for round in 0..20 {
            clock += Duration::from_secs(1);
            workspace.poll_branch_write(clock);
            let status = next(&mut workspace);
            assert!(matches!(
                status.operation,
                Operation::BranchWriteStatus { write_id: 7 }
            ));
            // No second poll while the first is unanswered.
            workspace.poll_branch_write(clock);
            assert!(workspace.next_command().is_none());
            workspace
                .accept(reply(
                    &status,
                    Operation::BranchWriteState {
                        write_id: 7,
                        state: WriteState::Running,
                    },
                ))
                .unwrap();
            let phase = workspace
                .projection()
                .branch_write
                .as_ref()
                .unwrap()
                .phase
                .clone();
            assert_eq!(
                phase,
                BranchWritePhase::Running { write_id: 7 },
                "round {round}"
            );
            let _ = workspace.expire(clock);
            assert!(workspace.take_lost().is_empty());
        }
        assert!(clock - now > RPC_BOUND);
        // Polling is bounded: not faster than the interval.
        workspace.poll_branch_write(clock + WRITE_POLL_INTERVAL / 4);
        assert!(workspace.next_command().is_none());
        // The result arrives with the completion; the list is read again.
        workspace.poll_branch_write(clock + WRITE_POLL_INTERVAL * 2);
        let status = next(&mut workspace);
        let done = workspace
            .accept(reply(
                &status,
                Operation::BranchWriteState {
                    write_id: 7,
                    state: WriteState::Finished {
                        outcome: BranchOutcome::Refused {
                            message: "local changes would be overwritten".into(),
                        },
                    },
                },
            ))
            .unwrap();
        assert!(matches!(
            done,
            Some(RemoteResult::BranchWrite(BranchWritePhase::Finished(
                BranchOutcome::Refused { .. }
            )))
        ));
        let reread = next(&mut workspace);
        assert!(matches!(reread.operation, Operation::BranchRead));
        let Some(RemoteResult::Branches(list)) = workspace
            .accept(list_reply(&reread, &branch_list()))
            .unwrap()
        else {
            panic!("the list is read again")
        };
        assert_eq!(list, branch_list());
        // The next write may start.
        workspace.clear_branch_write();
        assert!(workspace
            .start_branch_write(BranchWrite::Delete { name: "x".into() })
            .is_ok());
    }

    #[test]
    fn a_branch_write_outcome_is_unknown_only_when_the_connection_is_lost_and_is_never_retried() {
        let mut workspace = capable(1);
        workspace
            .start_branch_write(BranchWrite::Create {
                name: "feature".into(),
            })
            .unwrap();
        let start = next(&mut workspace);
        workspace
            .accept(reply(
                &start,
                Operation::BranchWriteStarted {
                    write_id: 3,
                    fresh: true,
                },
            ))
            .unwrap();
        // The connection drops mid-operation.
        workspace.disconnect();
        assert_eq!(
            workspace.projection().branch_write.as_ref().unwrap().phase,
            BranchWritePhase::Unknown
        );
        assert!(workspace
            .take_lost()
            .iter()
            .any(|lost| lost.kind == ActionKind::BranchWrite));
        // After reconnect: nothing retried, and the branch is read again.
        workspace.reattach(2).unwrap();
        features(&mut workspace);
        while let Some(request) = workspace.next_command() {
            assert!(!matches!(
                request.operation,
                Operation::BranchWriteStart { .. } | Operation::BranchWriteStatus { .. }
            ));
        }
        workspace.read_branches().unwrap();
        assert!(matches!(
            next(&mut workspace).operation,
            Operation::BranchRead
        ));
        // A server that no longer knows the write (it restarted) is the same
        // honest unknown, shown after the list is read.
        let mut other = capable(2);
        other
            .start_branch_write(BranchWrite::Switch { name: "x".into() })
            .unwrap();
        let start = next(&mut other);
        feed(
            &mut other,
            &start,
            Operation::BranchWriteStarted {
                write_id: 9,
                fresh: true,
            },
        );
        other.poll_branch_write(Instant::now() + Duration::from_secs(2));
        let status = next(&mut other);
        feed(
            &mut other,
            &status,
            Operation::BranchWriteState {
                write_id: 9,
                state: WriteState::Unknown,
            },
        );
        assert_eq!(
            other.projection().branch_write.as_ref().unwrap().phase,
            BranchWritePhase::Unknown
        );
        // Another write is still running on the server: this start is not
        // started and the running one stays.
        let mut busy = capable(3);
        busy.start_branch_write(BranchWrite::Create { name: "y".into() })
            .unwrap();
        let start = next(&mut busy);
        feed(
            &mut busy,
            &start,
            Operation::BranchWriteStarted {
                write_id: 5,
                fresh: false,
            },
        );
        assert_eq!(
            busy.projection().branch_write.as_ref().unwrap().phase,
            BranchWritePhase::Busy,
            "another operation is running: this request's label is not shown for it"
        );
        busy.clear_branch_write();
        assert!(busy.projection().branch_write.is_none());
    }

    #[test]
    fn a_start_not_acknowledged_within_the_rpc_bound_is_never_left_starting() {
        let mut workspace = capable(1);
        workspace
            .start_branch_write(BranchWrite::Create { name: "f".into() })
            .unwrap();
        let _start = next(&mut workspace);
        assert!(workspace
            .expire(Instant::now() + RPC_BOUND / 2)
            .unwrap()
            .is_empty());
        let _ = workspace.expire(Instant::now() + RPC_BOUND + Duration::from_secs(1));
        assert!(
            matches!(
                workspace.projection().branch_write.as_ref().unwrap().phase,
                BranchWritePhase::Finished(BranchOutcome::Unavailable { .. })
            ),
            "{:?}",
            workspace.projection().branch_write
        );
        // The row can be dismissed and the next write starts.
        workspace.clear_branch_write();
        assert!(workspace
            .start_branch_write(BranchWrite::Create { name: "g".into() })
            .is_ok());
    }

    #[test]
    fn a_root_change_never_leaves_a_branch_write_starting_and_keeps_a_running_one() {
        let mut workspace = capable(1);
        workspace
            .start_branch_write(BranchWrite::Create { name: "f".into() })
            .unwrap();
        let _start = next(&mut workspace);
        workspace.select_root(path("/project/next")).unwrap();
        assert!(
            matches!(
                workspace.projection().branch_write.as_ref().unwrap().phase,
                BranchWritePhase::Finished(BranchOutcome::Unavailable { .. })
            ),
            "{:?}",
            workspace.projection().branch_write
        );
        // A write the server is running stays followed across the change.
        let mut other = capable(2);
        other
            .start_branch_write(BranchWrite::Create { name: "f".into() })
            .unwrap();
        let start = next(&mut other);
        feed(
            &mut other,
            &start,
            Operation::BranchWriteStarted {
                write_id: 4,
                fresh: true,
            },
        );
        other.select_root(path("/project/next")).unwrap();
        assert_eq!(
            other.projection().branch_write.as_ref().unwrap().phase,
            BranchWritePhase::Running { write_id: 4 }
        );
    }

    fn expect_ignored(
        workspace: &mut RemoteWorkspace,
        request: &WireEnvelope,
        operation: Operation,
    ) {
        assert!(
            workspace.accept(reply(request, operation)).is_err(),
            "a forged reply must not be applied"
        );
        let lost = workspace.take_lost();
        assert!(
            lost.iter()
                .any(|failure| matches!(failure.kind, ActionKind::FileOp | ActionKind::Delete)),
            "and it is reported: {lost:?}"
        );
    }

    #[test]
    fn replies_that_name_other_paths_than_the_request_are_ignored_with_a_failure() {
        let created = |p: &str| Operation::FileOpResult {
            reply: FileOpReply::Done {
                done: FileOpWire::Created {
                    path: path(p),
                    directory: false,
                },
            },
        };
        let moved = |from: &str, to: &str| Operation::FileOpResult {
            reply: FileOpReply::Done {
                done: FileOpWire::Moved {
                    from: path(from),
                    to: path(to),
                    directory: false,
                },
            },
        };
        // A creation outside the folder asked for, in another folder, with
        // another name, or outside the root.
        for forged in [
            "/etc/passwd",
            "/project/other/x.txt",
            "/project/dir/y.txt",
            "/project/dir/sub/x.txt",
        ] {
            let mut workspace = capable(1);
            workspace
                .create_entry(&path("/project/dir"), "x.txt", false)
                .unwrap();
            let request = next(&mut workspace);
            expect_ignored(&mut workspace, &request, created(forged));
        }
        // A rename that moved something else, or to another place.
        for (from, to) in [
            ("/project/zzz", "/project/b.txt"),
            ("/project/a.txt", "/project/dir/b.txt"),
            ("/project/a.txt", "/etc/b.txt"),
        ] {
            let mut workspace = capable(1);
            workspace
                .rename_entry(&path("/project/a.txt"), "b.txt")
                .unwrap();
            let request = next(&mut workspace);
            expect_ignored(&mut workspace, &request, moved(from, to));
        }
        // A move that lands elsewhere than inside the destination.
        for (from, to) in [
            ("/project/a.txt", "/project/a.txt"),
            ("/project/a.txt", "/project/other/a.txt"),
            ("/project/a.txt", "/etc/a.txt"),
        ] {
            let mut workspace = capable(1);
            workspace
                .move_entry(&path("/project/a.txt"), &path("/project/dir"))
                .unwrap();
            let request = next(&mut workspace);
            expect_ignored(&mut workspace, &request, moved(from, to));
        }
        // The genuine replies still apply.
        let mut workspace = capable(1);
        workspace
            .create_entry(&path("/project/dir"), "x.txt", false)
            .unwrap();
        let request = next(&mut workspace);
        assert!(workspace
            .accept(reply(&request, created("/project/dir/x.txt")))
            .is_ok());
        workspace
            .move_entry(&path("/project/a.txt"), &path("/project/dir"))
            .unwrap();
        let request = next(&mut workspace);
        assert!(workspace
            .accept(reply(
                &request,
                moved("/project/a.txt", "/project/dir/a.txt")
            ))
            .is_ok());
        // A deletion that says it removed something else.
        let mut workspace = capable(1);
        workspace.begin_delete(path("/project/a.txt")).unwrap();
        let check = next(&mut workspace);
        feed(
            &mut workspace,
            &check,
            Operation::DeleteChecked {
                path: path("/project/a.txt"),
                recoverable: false,
            },
        );
        workspace.confirm_delete().unwrap();
        let delete = next(&mut workspace);
        expect_ignored(
            &mut workspace,
            &delete,
            Operation::DeleteResult {
                outcome: DeleteWire::Removed {
                    path: path("/project/b.txt"),
                    removed: 1,
                },
            },
        );
    }

    // ── Sync operations of the git sync strip over the remote workspace (explorer-git-sync 4.2) ──

    mod sync {
        use super::*;
        use made_remote::git::SyncInfo;
        use made_remote::git_sync::{SyncFailureKind, SyncOp, SyncOutcome};
        use made_remote::protocol::{GitRead, SyncState};

        fn syncing(authority: u8) -> RemoteWorkspace {
            let mut workspace = model(authority);
            workspace.set_features(RemoteFeatures {
                git_branches: true,
                git_discard: true,
                sync: true,
                ..RemoteFeatures::default()
            });
            workspace
        }

        fn started(workspace: &mut RemoteWorkspace, sync_id: u64) -> WireEnvelope {
            let start = next(workspace);
            feed(
                workspace,
                &start,
                Operation::SyncStarted {
                    sync_id,
                    fresh: true,
                },
            );
            start
        }

        fn phase(workspace: &RemoteWorkspace) -> SyncPhase {
            workspace
                .projection()
                .sync_write
                .as_ref()
                .unwrap()
                .phase
                .clone()
        }

        fn counts_json() -> Vec<u8> {
            serde_json::to_vec(&SyncInfo {
                branch: Some("main".into()),
                upstream: Some("origin/main".into()),
                upstream_present: true,
                foreign_upstream: None,
                ahead: 1,
                behind: 2,
                sync_remote: Some("origin".into()),
                remote_count: 1,
            })
            .unwrap()
        }

        /// Answer every queued Git read; `counts` is what the server puts in
        /// front of the status as the counts (nothing when `None`), `common`
        /// what it says of the git common directory.
        fn serve_reads(
            workspace: &mut RemoteWorkspace,
            counts: Option<&[u8]>,
            common: &[u8],
        ) -> usize {
            let mut served = 0;
            while let Some(request) = workspace.next_command() {
                let Operation::GitRead { command } = request.operation else {
                    continue;
                };
                served += 1;
                let status = [
                    counts.map_or(Vec::new(), |counts| {
                        [&b"!! made-sync:"[..], counts, b"\0"].concat()
                    }),
                    b" M a.txt\0".to_vec(),
                ]
                .concat();
                let data: &[u8] = match command {
                    GitRead::ShowToplevel => b"/project\n",
                    GitRead::Branch => b"main\n",
                    GitRead::GitDir => b"/project/.git\n",
                    GitRead::CommonDir => common,
                    GitRead::WorktreeList => b"",
                    GitRead::CommitId => b"12345678\n",
                    GitRead::CommitSubject => b"Subject\n",
                    GitRead::Status => &status,
                };
                feed(
                    workspace,
                    &request,
                    Operation::GitResult {
                        command,
                        offset: 0,
                        data: Chunk::new(data.to_vec()).unwrap(),
                        done: true,
                    },
                );
            }
            served
        }

        #[test]
        fn a_manual_operation_is_started_polled_and_delivered_and_an_automatic_fetch_carries_its_bound(
        ) {
            let mut workspace = syncing(1);
            let now = Instant::now();
            workspace.start_sync(SyncOp::Pull, None).unwrap();
            assert_eq!(phase(&workspace), SyncPhase::Starting);
            let start = next(&mut workspace);
            assert_eq!(
                start.operation,
                Operation::SyncStart {
                    op: SyncOp::Pull,
                    automatic_bound_secs: None
                },
                "a manual operation has no bound"
            );
            feed(
                &mut workspace,
                &start,
                Operation::SyncStarted {
                    sync_id: 7,
                    fresh: true,
                },
            );
            assert_eq!(phase(&workspace), SyncPhase::Running { sync_id: 7 });
            // One write at a time in a tab: no sync, branch write or discard.
            assert_eq!(
                workspace.start_sync(SyncOp::Push, None),
                Err(ActionError::Busy)
            );
            assert_eq!(
                workspace.start_branch_write(BranchWrite::Create { name: "x".into() }),
                Err(ActionError::Busy)
            );
            // Far past the RPC bound with the connection alive it is running,
            // never failed or unknown; each poll is answered `Running`.
            let mut clock = now;
            for round in 0..20 {
                clock += Duration::from_secs(1);
                workspace.poll_sync(clock);
                let status = next(&mut workspace);
                assert_eq!(status.operation, Operation::SyncStatus { sync_id: 7 });
                workspace.poll_sync(clock);
                assert!(workspace.next_command().is_none(), "one poll at a time");
                feed(
                    &mut workspace,
                    &status,
                    Operation::SyncProgress {
                        sync_id: 7,
                        state: SyncState::Running,
                    },
                );
                assert_eq!(
                    phase(&workspace),
                    SyncPhase::Running { sync_id: 7 },
                    "round {round}"
                );
                let _ = workspace.expire(clock);
                assert!(workspace.take_lost().is_empty());
            }
            assert!(clock - now > RPC_BOUND);
            workspace.poll_sync(clock + WRITE_POLL_INTERVAL / 4);
            assert!(workspace.next_command().is_none(), "bounded polling");
            // The result comes when git ends; the counts are read again.
            workspace.poll_sync(clock + WRITE_POLL_INTERVAL * 2);
            let status = next(&mut workspace);
            let done = workspace
                .accept(reply(
                    &status,
                    Operation::SyncProgress {
                        sync_id: 7,
                        state: SyncState::Finished {
                            outcome: SyncOutcome::Done,
                            quiet: false,
                        },
                    },
                ))
                .unwrap();
            assert!(matches!(
                done,
                Some(RemoteResult::SyncWrite(SyncPhase::Finished {
                    outcome: SyncOutcome::Done,
                    ..
                }))
            ));
            workspace.clear_sync();
            assert!(workspace.projection().sync_write.is_none());
            // The next one may start; an automatic fetch carries its bound.
            workspace.start_sync(SyncOp::Fetch, Some(120)).unwrap();
            let start = next(&mut workspace);
            assert_eq!(
                start.operation,
                Operation::SyncStart {
                    op: SyncOp::Fetch,
                    automatic_bound_secs: Some(120)
                }
            );
            assert!(
                workspace
                    .projection()
                    .sync_write
                    .as_ref()
                    .unwrap()
                    .automatic
            );
        }

        #[test]
        fn an_older_helper_is_sent_no_sync_operation_and_no_counts_read() {
            let mut workspace = model(1);
            workspace.set_features(RemoteFeatures {
                git_branches: true,
                ..RemoteFeatures::default()
            });
            assert_eq!(
                workspace.start_sync(SyncOp::Fetch, None),
                Err(ActionError::NeedsUpdatedHelper)
            );
            assert!(workspace.next_command().is_none(), "nothing was queued");
            workspace.refresh_git().unwrap();
            let mut reads = Vec::new();
            while let Some(request) = workspace.next_command() {
                if let Operation::GitRead { command } = request.operation {
                    reads.push(command);
                }
            }
            assert_eq!(reads.len(), 8);
            // A helper that counts sends them with the status: the same eight
            // reads, none of them for the counts alone.
            let mut counting = syncing(2);
            counting.refresh_git().unwrap();
            let mut reads = Vec::new();
            while let Some(request) = counting.next_command() {
                if let Operation::GitRead { command } = request.operation {
                    reads.push(command);
                }
            }
            assert_eq!(reads.len(), 8);
            // A helper that does not say it syncs shows no counts, even when
            // a stale one sent them.
            let mut stale = model(3);
            stale.set_features(RemoteFeatures {
                git_branches: true,
                ..RemoteFeatures::default()
            });
            stale.refresh_git().unwrap();
            serve_reads(&mut stale, Some(&counts_json()), b".git\n");
            let view = stale.projection().git_view.clone().unwrap();
            assert_eq!(view.sync, None);
            assert!(view.has_status);
        }

        #[test]
        fn a_sync_lost_with_the_connection_is_unknown_never_retried_and_the_counts_are_read_after_it(
        ) {
            let mut workspace = syncing(1);
            workspace.start_sync(SyncOp::Push, None).unwrap();
            started(&mut workspace, 3);
            workspace.disconnect();
            assert_eq!(phase(&workspace), SyncPhase::Unknown);
            assert!(workspace
                .take_lost()
                .iter()
                .any(|lost| lost.kind == ActionKind::SyncWrite));
            assert!(!workspace.sync_writing(), "it no longer holds the tab");
            workspace.reattach(2).unwrap();
            workspace.set_features(RemoteFeatures {
                git_branches: true,
                sync: true,
                ..RemoteFeatures::default()
            });
            workspace.refresh_git().unwrap();
            let mut sent = Vec::new();
            while let Some(request) = workspace.next_command() {
                sent.push(request.operation.clone());
            }
            assert!(
                !sent.iter().any(|operation| matches!(
                    operation,
                    Operation::SyncStart { .. } | Operation::SyncStatus { .. }
                )),
                "nothing is retried: {sent:?}"
            );
            let status = sent.iter().any(|operation| {
                matches!(
                    operation,
                    Operation::GitRead {
                        command: GitRead::Status
                    }
                )
            });
            assert!(status, "the counts come from the server, with the status");
        }

        #[test]
        fn a_server_that_lost_the_record_and_a_start_nobody_acknowledged_are_unknown() {
            let mut workspace = syncing(1);
            workspace.start_sync(SyncOp::Pull, None).unwrap();
            started(&mut workspace, 9);
            workspace.poll_sync(Instant::now() + Duration::from_secs(2));
            let status = next(&mut workspace);
            feed(
                &mut workspace,
                &status,
                Operation::SyncProgress {
                    sync_id: 9,
                    state: SyncState::Unknown,
                },
            );
            assert_eq!(phase(&workspace), SyncPhase::Unknown);
            // A start the server never acknowledged may have run.
            let mut silent = syncing(2);
            silent.start_sync(SyncOp::Fetch, Some(120)).unwrap();
            let _start = next(&mut silent);
            let _ = silent.expire(Instant::now() + RPC_BOUND * 2);
            assert_eq!(phase(&silent), SyncPhase::Unknown);
            assert!(!silent.sync_writing());
            // Another write holds the server: nothing was started.
            let mut busy = syncing(3);
            busy.start_sync(SyncOp::Push, None).unwrap();
            let start = next(&mut busy);
            feed(
                &mut busy,
                &start,
                Operation::SyncStarted {
                    sync_id: 5,
                    fresh: false,
                },
            );
            assert_eq!(phase(&busy), SyncPhase::Busy);
        }

        #[test]
        fn the_counts_and_the_common_directory_come_from_the_server_and_hostile_ones_are_dropped() {
            let mut workspace = syncing(1);
            workspace.refresh_git().unwrap();
            assert_eq!(
                serve_reads(&mut workspace, Some(&counts_json()), b".git\n"),
                8
            );
            let view = workspace.projection().git_view.clone().unwrap();
            let sync = view.sync.expect("the counts of the server");
            assert_eq!((sync.ahead, sync.behind), (1, 2));
            assert_eq!(
                view.common_dir,
                Some(path("/project/.git")),
                "a relative directory is made absolute from the root"
            );
            // A directory above the root, as a linked worktree's is.
            workspace.refresh_git().unwrap();
            serve_reads(&mut workspace, Some(&counts_json()), b"../main/.git\n");
            assert_eq!(
                workspace.projection().git_view.as_ref().unwrap().common_dir,
                Some(path("/main/.git"))
            );
            // Names with control characters, and what is not counts, show none.
            let hostile = serde_json::to_vec(&SyncInfo {
                branch: Some("ma\u{1b}in".into()),
                ..serde_json::from_slice(&counts_json()).unwrap()
            })
            .unwrap();
            for bad in [hostile, b"not json".to_vec(), Vec::new()] {
                workspace.refresh_git().unwrap();
                serve_reads(&mut workspace, Some(&bad), b"/project/.git\n");
                let view = workspace.projection().git_view.clone().unwrap();
                assert_eq!(view.sync, None);
                assert!(view.has_status, "the git view itself still works");
            }
            // A status that carries none shows none, and is still the status.
            workspace.refresh_git().unwrap();
            serve_reads(&mut workspace, None, b"/project/.git\n");
            let view = workspace.projection().git_view.clone().unwrap();
            assert!(view.has_status);
            assert_eq!(view.sync, None);
        }

        /// How much the projection changes when a fetch ends.
        fn revision_change_after(quiet: bool) -> u64 {
            let mut workspace = syncing(1);
            workspace.start_sync(SyncOp::Fetch, Some(120)).unwrap();
            started(&mut workspace, 4);
            workspace.poll_sync(Instant::now() + Duration::from_secs(2));
            let status = next(&mut workspace);
            let before = workspace.projection().revision;
            feed(
                &mut workspace,
                &status,
                Operation::SyncProgress {
                    sync_id: 4,
                    state: SyncState::Finished {
                        outcome: SyncOutcome::Done,
                        quiet,
                    },
                },
            );
            workspace.projection().revision.wrapping_sub(before)
        }

        #[test]
        fn a_fetch_that_changed_nothing_reads_nothing_again_and_one_that_did_does() {
            if crate::isolated_home::isolated(
                "editing::sync::a_fetch_that_changed_nothing_reads_nothing_again_and_one_that_did_does",
            ) {
                return;
            }
            let changed = revision_change_after(false);
            let quiet = revision_change_after(true);
            assert!(
                quiet < changed,
                "a quiet end marks nothing to read again: {quiet} against {changed}"
            );
        }

        #[test]
        fn a_failure_the_server_reports_is_shown_as_git_said_it_without_control_characters() {
            let mut workspace = syncing(1);
            workspace.start_sync(SyncOp::Push, None).unwrap();
            started(&mut workspace, 2);
            workspace.poll_sync(Instant::now() + Duration::from_secs(2));
            let status = next(&mut workspace);
            feed(
                &mut workspace,
                &status,
                Operation::SyncProgress {
                    sync_id: 2,
                    state: SyncState::Finished {
                        outcome: SyncOutcome::Failed {
                            kind: SyncFailureKind::Rejected,
                            message: "rejected\u{1b}[31m (fetch first)".into(),
                        },
                        quiet: false,
                    },
                },
            );
            let SyncPhase::Finished {
                outcome: SyncOutcome::Failed { message, .. },
                ..
            } = phase(&workspace)
            else {
                panic!("finished")
            };
            assert!(!message.contains('\u{1b}'), "{message:?}");
        }
    }
}

// ── Images and links of a rendered document (git-discard-and-rich-preview, G3 and G5) ──

mod document_requests {
    use super::*;
    use made_remote::protocol::{
        Capabilities, LinkAnswer, LinkBytes, MediaState, OwningRoot, ProtocolError, RemoteTarget,
        MAX_PATH_BYTES, RPC_BOUND,
    };
    use std::time::Instant;

    fn capable() -> RemoteWorkspace {
        let mut workspace = model(1);
        workspace.set_features(RemoteFeatures {
            editing: true,
            document_image: true,
            link_resolve: true,
            ..RemoteFeatures::default()
        });
        workspace
    }

    /// The next request that is no cancel.
    fn next(workspace: &mut RemoteWorkspace) -> WireEnvelope {
        std::iter::from_fn(|| workspace.next_command())
            .find(|request| !matches!(request.operation, Operation::Cancel { .. }))
            .expect("a request was queued")
    }

    fn old_root() -> OwningRoot {
        OwningRoot {
            generation: 1,
            path: path("/old"),
        }
    }

    /// Follow a link of `/project/docs/guide.md`.
    fn follow(workspace: &mut RemoteWorkspace, target: &str) -> Result<(), ActionError> {
        workspace.follow_link(link(target, None))
    }

    /// Read an image of the same document, or of a retained one.
    fn image(
        workspace: &mut RemoteWorkspace,
        target: &str,
        owner: Option<OwningRoot>,
    ) -> Result<u64, ActionError> {
        let LinkRequest {
            document,
            target,
            owner,
            ..
        } = link(target, owner);
        workspace.read_document_image(document, target, owner)
    }

    fn link(target: &str, owner: Option<OwningRoot>) -> LinkRequest {
        LinkRequest {
            document: path(if owner.is_some() {
                "/old/guide.md"
            } else {
                "/project/docs/guide.md"
            }),
            target: LinkBytes::new(target).unwrap(),
            owner,
            fragment: Some("top".to_owned()),
        }
    }

    /// The answer to `request`, which repeats what it asked.
    fn resolved(request: &WireEnvelope, answer: LinkAnswer) -> WireEnvelope {
        let Operation::LinkResolve {
            document, target, ..
        } = &request.operation
        else {
            panic!("LinkResolve")
        };
        reply(
            request,
            Operation::LinkResolved {
                document: document.clone(),
                target: target.clone(),
                answer,
            },
        )
    }

    fn file(at: &str) -> LinkAnswer {
        LinkAnswer::File { path: path(at) }
    }

    fn target(request: &WireEnvelope) -> &[u8] {
        let Operation::LinkResolve { target, .. } = &request.operation else {
            panic!("LinkResolve")
        };
        target.as_bytes()
    }

    fn lost(workspace: &mut RemoteWorkspace) -> Vec<(ActionKind, ErrorCode)> {
        workspace
            .take_lost()
            .into_iter()
            .map(|failure| (failure.kind, failure.code))
            .collect()
    }

    /// The flags of the capability reply reach the features, and nothing else
    /// sets them.
    #[test]
    fn the_flags_of_the_helper_gate_each_request() {
        let mut capabilities = Capabilities::new(RemoteTarget::LinuxX64, "1");
        assert_eq!(
            RemoteFeatures::from_capabilities(&capabilities),
            RemoteFeatures::default()
        );
        capabilities.document_image = true;
        assert!(RemoteFeatures::from_capabilities(&capabilities).document_image);
        assert!(!RemoteFeatures::from_capabilities(&capabilities).link_resolve);
        capabilities.document_image = false;
        capabilities.link_resolve = true;
        assert!(!RemoteFeatures::from_capabilities(&capabilities).document_image);
        assert!(RemoteFeatures::from_capabilities(&capabilities).link_resolve);
        // A helper with everything before them, and one that has said nothing.
        let older = RemoteFeatures {
            editing: true,
            media: true,
            file_ops: true,
            git_diff: true,
            git_branches: true,
            git_discard: true,
            ..RemoteFeatures::default()
        };
        for features in [None, Some(older)] {
            let mut workspace = model(1);
            if let Some(features) = features {
                workspace.set_features(features);
            }
            assert_eq!(
                image(&mut workspace, "a.png", None),
                Err(ActionError::NeedsUpdatedHelper)
            );
            assert_eq!(
                follow(&mut workspace, "a.md"),
                Err(ActionError::NeedsUpdatedHelper)
            );
            assert!(workspace.next_command().is_none());
            assert!(!workspace.link_pending());
        }
    }

    #[test]
    fn an_image_is_asked_for_only_inside_its_root_and_its_answer_only_for_its_request() {
        let mut workspace = capable();
        for (at, owner) in [
            ("/etc/a.md", None),
            ("/projects/a.md", None),
            ("/project/a.md", Some(old_root())),
        ] {
            assert_eq!(
                workspace.read_document_image(path(at), LinkBytes::new("a.png").unwrap(), owner),
                Err(ActionError::Rejected(ProtocolError::Path)),
                "{at}"
            );
        }
        assert!(workspace.next_command().is_none());
        let id = image(&mut workspace, "a.png", Some(old_root())).unwrap();
        let request = next(&mut workspace);
        assert_eq!(
            request.operation,
            Operation::DocumentImageRead {
                document: path("/old/guide.md"),
                target: LinkBytes::new("a.png").unwrap(),
                owner: Some(old_root()),
                grant: None,
            }
        );
        assert!(workspace.is_pending(id));
        let part =
            |at: &str, target: &str, offset, data: &[u8], done| Operation::DocumentImageResult {
                document: path(at),
                target: LinkBytes::new(target).unwrap(),
                state: MediaState::Loaded,
                size: 6,
                offset,
                data: Chunk::new(data.to_vec()).unwrap(),
                done,
            };
        // Of another request, epoch or generation.
        let good = reply(&request, part("/old/guide.md", "a.png", 0, b"abc", false));
        let mut other = good.clone();
        other.request_id += 1;
        assert!(workspace.accept(other).is_err());
        let mut other = good.clone();
        other.identity.epoch += 1;
        assert!(workspace.accept(other).is_err());
        let mut other = good.clone();
        other.identity.generation += 1;
        assert!(workspace.accept(other).is_err());
        assert!(lost(&mut workspace).is_empty());
        assert_eq!(workspace.accept(good).unwrap(), None);
        let Some(RemoteResult::DocumentImage {
            request_id,
            state: MediaState::Loaded,
            bytes,
        }) = workspace
            .accept(reply(
                &request,
                part("/old/guide.md", "a.png", 3, b"def", true),
            ))
            .unwrap()
        else {
            panic!("the image")
        };
        assert_eq!((request_id, bytes.as_slice()), (id, &b"abcdef"[..]));
        assert!(!workspace.is_pending(id));
        // An answer about another file is not the image.
        let id = image(&mut workspace, "a.png", None).unwrap();
        workspace.cancel_request(id).unwrap();
        for (document, target) in [
            ("/project/docs/other.md", "a.png"),
            ("/project/docs/guide.md", "b.png"),
        ] {
            while workspace.next_command().is_some() {}
            let id = image(&mut workspace, "a.png", None).unwrap();
            let request = next(&mut workspace);
            assert!(workspace
                .accept(reply(&request, part(document, target, 0, b"abc", false)))
                .is_err());
            assert!(!workspace.is_pending(id));
            assert_eq!(
                lost(&mut workspace),
                [(ActionKind::DocumentImage, ErrorCode::Unavailable)]
            );
        }
    }

    #[test]
    fn an_image_that_is_not_answered_ends_within_the_rpc_bound() {
        let mut workspace = capable();
        let id = image(&mut workspace, "a.png", None).unwrap();
        let sent = Instant::now();
        workspace.expire(sent).unwrap();
        assert!(workspace.is_pending(id));
        workspace.expire(sent + RPC_BOUND).unwrap();
        assert!(!workspace.is_pending(id));
        assert_eq!(
            lost(&mut workspace),
            [(ActionKind::DocumentImage, ErrorCode::Timeout)]
        );
        // One that is in flight when the connection drops is lost, not sent
        // again.
        image(&mut workspace, "a.png", None).unwrap();
        workspace.disconnect();
        assert_eq!(
            lost(&mut workspace),
            [(ActionKind::DocumentImage, ErrorCode::SessionLost)]
        );
        assert_eq!(
            image(&mut workspace, "a.png", None),
            Err(ActionError::ConnectionLost)
        );
        workspace.reattach(2).unwrap();
        while let Some(request) = workspace.next_command() {
            assert!(!matches!(
                request.operation,
                Operation::DocumentImageRead { .. }
            ));
        }
    }

    #[test]
    fn a_link_is_followed_only_to_the_answer_of_its_own_request_inside_its_root() {
        let mut workspace = capable();
        follow(&mut workspace, "../README.md").unwrap();
        let request = next(&mut workspace);
        assert_eq!(
            request.operation,
            Operation::LinkResolve {
                document: path("/project/docs/guide.md"),
                target: LinkBytes::new("../README.md").unwrap(),
                owner: None,
                grant: None,
            }
        );
        assert!(workspace.link_pending());
        // An answer of another request, epoch or generation changes nothing.
        let good = resolved(&request, file("/project/README.md"));
        let mut other = good.clone();
        other.request_id += 1;
        assert!(workspace.accept(other).is_err());
        let mut other = good.clone();
        other.identity.epoch += 1;
        assert!(workspace.accept(other).is_err());
        let mut other = good.clone();
        other.identity.generation += 1;
        assert!(workspace.accept(other).is_err());
        assert!(workspace.link_pending() && lost(&mut workspace).is_empty());
        assert_eq!(
            workspace.accept(good.clone()).unwrap(),
            Some(RemoteResult::Link {
                document: path("/project/docs/guide.md"),
                target: LinkBytes::new(b"../README.md").unwrap(),
                answer: file("/project/README.md"),
                fragment: Some("top".to_owned()),
            })
        );
        // Once.
        assert!(!workspace.link_pending());
        assert!(workspace.accept(good).is_err());
        // What is refused is told, with nothing to open.
        for answer in [
            LinkAnswer::OutsideRoot,
            LinkAnswer::Missing,
            LinkAnswer::Unsupported,
            LinkAnswer::Folder {
                path: path("/project"),
            },
        ] {
            follow(&mut workspace, "x").unwrap();
            let request = next(&mut workspace);
            assert!(matches!(
                workspace.accept(resolved(&request, answer.clone())).unwrap(),
                Some(RemoteResult::Link { answer: got, .. }) if got == answer
            ));
        }
    }

    /// Scenario `Remote links that cannot be followed`: an answer for another
    /// request, and one that names a path outside the owning root.
    #[test]
    fn an_answer_for_another_request_or_outside_the_owning_root_is_refused() {
        type Forge = fn(&WireEnvelope) -> Operation;
        let forged: [(Option<OwningRoot>, Forge); 9] = [
            (None, |request| {
                resolved(request, file("/etc/passwd")).operation
            }),
            (None, |request| {
                resolved(request, file("/projects/a.md")).operation
            }),
            (None, |request| {
                resolved(request, LinkAnswer::Folder { path: path("/") }).operation
            }),
            (Some(old_root()), |request| {
                // The current root is not the retained document's.
                resolved(request, file("/project/README.md")).operation
            }),
            (Some(old_root()), |request| {
                resolved(
                    request,
                    LinkAnswer::Folder {
                        path: path("/older"),
                    },
                )
                .operation
            }),
            (None, |_| Operation::LinkResolved {
                document: path("/project/other.md"),
                target: LinkBytes::new("a.md").unwrap(),
                answer: file("/project/docs/a.md"),
            }),
            (None, |_| Operation::LinkResolved {
                document: path("/project/docs/guide.md"),
                target: LinkBytes::new("b.md").unwrap(),
                answer: file("/project/docs/b.md"),
            }),
            (None, |_| Operation::LinkResolved {
                document: path("/project/docs/guide.md"),
                target: LinkBytes::new("b.md").unwrap(),
                answer: LinkAnswer::Missing,
            }),
            (None, |_| Operation::Changed {
                path: path("/project/docs"),
            }),
        ];
        for (index, (owner, forge)) in forged.into_iter().enumerate() {
            let mut workspace = capable();
            workspace.follow_link(link("a.md", owner)).unwrap();
            let request = next(&mut workspace);
            assert!(
                workspace.accept(reply(&request, forge(&request))).is_err(),
                "{index}"
            );
            assert!(!workspace.link_pending());
            assert_eq!(workspace.pending_count(), 0);
            let lost = lost(&mut workspace);
            assert_eq!(lost.len(), 1, "{index}");
            assert_eq!(lost[0].0, ActionKind::Link);
            assert_ne!(lost[0].1, ErrorCode::SessionLost, "said as what it is");
        }
        // Inside it.
        let mut workspace = capable();
        workspace
            .follow_link(link("a.md", Some(old_root())))
            .unwrap();
        let request = next(&mut workspace);
        assert!(matches!(
            workspace.accept(resolved(&request, file("/old/a.md"))),
            Ok(Some(RemoteResult::Link { .. }))
        ));
        // A document is asked about only inside its own root.
        let mut outside = link("a.md", Some(old_root()));
        outside.document = path("/project/docs/guide.md");
        assert_eq!(
            workspace.follow_link(outside),
            Err(ActionError::Rejected(ProtocolError::Path))
        );
        assert!(!workspace.link_pending() && workspace.next_command().is_none());
    }

    /// Scenario `Latest remote link wins`.
    #[test]
    fn only_the_latest_of_several_links_is_followed() {
        let mut workspace = capable();
        follow(&mut workspace, "first.md").unwrap();
        let first = next(&mut workspace);
        assert_eq!(target(&first), b"first.md");
        // However many follow, one request is on the way at a time.
        for at in 0..100 {
            follow(&mut workspace, &format!("{at}.md")).unwrap();
        }
        follow(&mut workspace, "last.md").unwrap();
        assert!(workspace.next_command().is_none());
        assert_eq!(workspace.pending_count(), 1);
        // The first answer is dropped, and only the last one asked for.
        assert_eq!(
            workspace
                .accept(resolved(&first, file("/project/docs/first.md")))
                .unwrap(),
            None
        );
        let last = next(&mut workspace);
        assert_eq!(target(&last), b"last.md");
        assert!(workspace.next_command().is_none());
        assert!(matches!(
            workspace
                .accept(resolved(&last, file("/project/docs/last.md")))
                .unwrap(),
            Some(RemoteResult::Link { answer, .. }) if answer == file("/project/docs/last.md")
        ));
        // A first answer that is forged, refused or an error is dropped too.
        for answer in [
            Some(LinkAnswer::OutsideRoot),
            Some(file("/etc/passwd")),
            None,
        ] {
            follow(&mut workspace, "first.md").unwrap();
            let first = next(&mut workspace);
            follow(&mut workspace, "last.md").unwrap();
            let answered = workspace.accept(match answer {
                Some(answer) => resolved(&first, answer),
                None => reply(
                    &first,
                    Operation::Error {
                        code: ErrorCode::Unauthorized,
                    },
                ),
            });
            assert_eq!(answered.unwrap_or(None), None);
            assert!(lost(&mut workspace).is_empty());
            let last = next(&mut workspace);
            assert_eq!(target(&last), b"last.md");
            assert!(matches!(
                workspace.accept(resolved(&last, LinkAnswer::Missing)),
                Ok(Some(RemoteResult::Link { .. }))
            ));
        }
        // The latest one counts also when it cannot be asked.
        follow(&mut workspace, "first.md").unwrap();
        let first = next(&mut workspace);
        workspace.set_features(RemoteFeatures::default());
        assert_eq!(
            follow(&mut workspace, "last.md"),
            Err(ActionError::NeedsUpdatedHelper)
        );
        assert_eq!(
            workspace
                .accept(resolved(&first, file("/project/docs/first.md")))
                .unwrap(),
            None
        );
    }

    #[test]
    fn a_link_that_is_not_answered_or_whose_connection_drops_is_not_followed_later() {
        // Not attached, and lost.
        let mut workspace = capable();
        workspace.project_unavailable(ErrorCode::Unavailable);
        assert_eq!(
            follow(&mut workspace, "a.md"),
            Err(ActionError::NotAttached)
        );
        assert_eq!(ActionError::NotAttached.reason(), REASON_NOT_ATTACHED);
        let mut workspace = capable();
        workspace.disconnect();
        assert_eq!(
            follow(&mut workspace, "a.md"),
            Err(ActionError::ConnectionLost)
        );
        workspace.reattach(2).unwrap();
        while let Some(request) = workspace.next_command() {
            assert!(!matches!(request.operation, Operation::LinkResolve { .. }));
        }
        // Lost while it waits, sent or not.
        let mut workspace = capable();
        follow(&mut workspace, "a.md").unwrap();
        let request = next(&mut workspace);
        follow(&mut workspace, "b.md").unwrap();
        workspace.disconnect();
        assert!(!workspace.link_pending());
        assert_eq!(
            lost(&mut workspace),
            [(ActionKind::Link, ErrorCode::SessionLost)]
        );
        workspace.reattach(2).unwrap();
        let mut sent = 0;
        while let Some(request) = workspace.next_command() {
            assert!(!matches!(request.operation, Operation::LinkResolve { .. }));
            sent += 1;
        }
        assert!(sent > 0);
        let mut late = resolved(&request, file("/project/docs/a.md"));
        assert!(workspace.accept(late.clone()).is_err(), "an old epoch");
        late.identity.epoch = 2;
        assert!(workspace.accept(late).is_err(), "nothing asked");
        assert!(lost(&mut workspace).is_empty());
        // Never answered.
        let mut workspace = capable();
        follow(&mut workspace, "a.md").unwrap();
        let request = next(&mut workspace);
        let now = Instant::now();
        workspace.expire(now).unwrap();
        assert!(workspace.link_pending());
        workspace.expire(now + RPC_BOUND).unwrap();
        assert!(!workspace.link_pending());
        assert_eq!(
            lost(&mut workspace),
            [(ActionKind::Link, ErrorCode::Timeout)]
        );
        assert!(workspace
            .accept(resolved(&request, file("/project/docs/a.md")))
            .is_err());
        // Each activation has its own bound: one that waited behind another
        // that is not answered is asked for after it.
        let mut workspace = capable();
        follow(&mut workspace, "a.md").unwrap();
        let sent = Instant::now();
        let _ = next(&mut workspace);
        std::thread::sleep(std::time::Duration::from_millis(20));
        follow(&mut workspace, "b.md").unwrap();
        workspace.expire(sent + RPC_BOUND).unwrap();
        assert!(lost(&mut workspace).is_empty(), "the first is superseded");
        let second = next(&mut workspace);
        assert_eq!(target(&second), b"b.md");
        workspace.expire(Instant::now() + RPC_BOUND).unwrap();
        assert_eq!(
            lost(&mut workspace),
            [(ActionKind::Link, ErrorCode::Timeout)]
        );
        assert_eq!(workspace.pending_count(), 0);
    }

    #[test]
    fn a_root_change_or_another_file_drops_a_pending_link_and_image() {
        let mut workspace = capable();
        follow(&mut workspace, "a.md").unwrap();
        let link = next(&mut workspace);
        let read = image(&mut workspace, "a.png", None).unwrap();
        workspace.select_root(path("/next")).unwrap();
        assert!(!workspace.link_pending() && !workspace.is_pending(read));
        assert!(workspace
            .accept(resolved(&link, file("/project/docs/a.md")))
            .is_err());
        for close in [
            |workspace: &mut RemoteWorkspace| {
                workspace.open_file(path("/project/b.md")).unwrap();
            },
            |workspace: &mut RemoteWorkspace| workspace.close_preview().unwrap(),
        ] {
            let mut workspace = capable();
            workspace.open_file(path("/project/docs/guide.md")).unwrap();
            while workspace.next_command().is_some() {}
            follow(&mut workspace, "a.md").unwrap();
            let link = next(&mut workspace);
            let read = image(&mut workspace, "a.png", None).unwrap();
            close(&mut workspace);
            assert!(!workspace.link_pending() && !workspace.is_pending(read));
            assert!(workspace
                .accept(resolved(&link, file("/project/docs/a.md")))
                .is_err());
            assert!(lost(&mut workspace).is_empty());
            // What was not sent yet is not sent, and what was is cancelled.
            let mut cancelled = Vec::new();
            while let Some(request) = workspace.next_command() {
                match request.operation {
                    Operation::DocumentImageRead { .. } | Operation::LinkResolve { .. } => {
                        panic!("dropped")
                    }
                    Operation::Cancel { request_id } => cancelled.push(request_id),
                    _ => {}
                }
            }
            assert!(cancelled.contains(&link.request_id) && cancelled.contains(&read));
            // And another link can be followed at once.
            follow(&mut workspace, "c.md").unwrap();
            assert_eq!(target(&next(&mut workspace)), b"c.md");
        }
    }

    /// While the root is not there nothing of it is asked for; the root of a
    /// retained document is another one.
    #[test]
    fn nothing_is_asked_for_in_a_root_that_is_not_available() {
        let mut workspace = capable();
        workspace.select_root(path("/next")).unwrap();
        let select = std::iter::from_fn(|| workspace.next_command())
            .find(|request| matches!(request.operation, Operation::RootSelect { .. }))
            .unwrap();
        let _ = workspace.accept(reply(
            &select,
            Operation::Error {
                code: ErrorCode::Unavailable,
            },
        ));
        assert!(matches!(
            workspace.projection().root_state,
            Freshness::Unavailable(_)
        ));
        while workspace.next_command().is_some() {}
        assert_eq!(
            image(&mut workspace, "a.png", None),
            Err(ActionError::Rejected(ProtocolError::Identity))
        );
        assert_eq!(
            follow(&mut workspace, "a.md"),
            Err(ActionError::Rejected(ProtocolError::Identity))
        );
        assert!(!workspace.link_pending() && workspace.next_command().is_none());
        image(&mut workspace, "a.png", Some(old_root())).unwrap();
        workspace
            .follow_link(link("a.md", Some(old_root())))
            .unwrap();
    }

    /// A link is a path of the server: bytes that are no text and a backslash
    /// reach it as they are.
    #[test]
    fn a_link_target_reaches_the_server_unchanged() {
        let mut workspace = capable();
        for bytes in [&b"caf\xe9.md"[..], b"a\\b.md", &[b'a'; MAX_PATH_BYTES]] {
            let mut asked = link("x", None);
            asked.target = LinkBytes::new(bytes).unwrap();
            workspace.follow_link(asked).unwrap();
            let request = next(&mut workspace);
            assert_eq!(target(&request), bytes);
            workspace
                .accept(resolved(&request, LinkAnswer::Missing))
                .unwrap();
        }
    }

    #[test]
    fn revealing_a_folder_selects_it_and_opens_what_is_above_it() {
        let mut workspace = capable();
        workspace.set_mode(ExplorerMode::Git);
        assert!(workspace.reveal(&path("/project/a/b/c")).is_ok());
        assert_eq!(workspace.projection().mode, ExplorerMode::Files);
        assert_eq!(
            workspace.projection().selected,
            Some(path("/project/a/b/c"))
        );
        let expanded = &workspace.projection().expanded;
        assert!(expanded.contains(&path("/project/a")));
        assert!(expanded.contains(&path("/project/a/b")));
        assert_eq!(expanded.len(), 2, "the folder itself stays as it is");
        workspace.reconcile().unwrap();
        let mut listed = Vec::new();
        while let Some(request) = workspace.next_command() {
            if let Operation::List { path } = request.operation {
                listed.push(path);
            }
        }
        listed.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        assert_eq!(listed, [path("/project/a"), path("/project/a/b")]);
        // Nothing outside the root, nor deeper than the tree.
        let deep = format!("/project{}", "/d".repeat(65));
        workspace.set_mode(ExplorerMode::Git);
        for outside in ["/other", "/projects", deep.as_str()] {
            assert!(workspace.reveal(&path(outside)).is_err(), "{outside}");
            assert_eq!(workspace.projection().mode, ExplorerMode::Git);
            assert_eq!(workspace.projection().expanded.len(), 2);
            assert_eq!(
                workspace.projection().selected,
                Some(path("/project/a/b/c"))
            );
        }
        assert!(workspace.reveal(&path("/project")).is_ok());
    }
}

// ── Fonts and SVGs the server sent (git-discard-and-rich-preview, G6) ────────

mod drawn_media {
    use super::*;
    use eframe::egui;
    use made_app::isolated_render::set_program;
    use made_app::remote_file_view::RemoteFileView;
    use made_remote::protocol::{MediaState, MAX_CHUNK_BYTES};
    use std::time::{Duration, Instant};

    /// Reads `name` with `bytes` from the server and shows it, painted until it
    /// is drawn or refused. Returns the texts of the last frame and the title
    /// of a font.
    fn shown(
        workspace: &mut RemoteWorkspace,
        name: &str,
        bytes: &[u8],
    ) -> (Vec<String>, Option<String>) {
        let path = path(name);
        workspace.read_media(path.clone()).unwrap();
        let request = workspace.next_command().expect("a request was queued");
        let size = bytes.len() as u64;
        let mut result = None;
        let chunks: Vec<&[u8]> = bytes.chunks(MAX_CHUNK_BYTES).collect();
        for (at, chunk) in chunks.iter().enumerate() {
            result = workspace
                .accept(reply(
                    &request,
                    Operation::MediaResult {
                        path: path.clone(),
                        state: MediaState::Loaded,
                        size,
                        offset: (at * MAX_CHUNK_BYTES) as u64,
                        data: Chunk::new(chunk.to_vec()).unwrap(),
                        done: at + 1 == chunks.len(),
                    },
                ))
                .unwrap();
        }
        let Some(RemoteResult::Media {
            state, size, bytes, ..
        }) = result
        else {
            panic!("media result")
        };
        let mut file = RemoteFileView::new(path);
        file.apply_media(state, size, bytes);
        let ctx = egui::Context::default();
        let started = Instant::now();
        loop {
            file.poll();
            let (_, media) = file.parts();
            let media = media.expect("a media view");
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                media.ui(ui);
            });
            output.textures_delta.clear();
            let mut texts: Vec<String> = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            // The file view paints an SVG's facts in its one thin row.
            if media.svg().is_some() {
                texts.extend(media.info_line());
            }
            let waits = |text: &String| text.contains("Loading") || text.contains("Rendering");
            if !texts.is_empty() && !texts.iter().any(waits) {
                return (texts, media.font().map(|font| font.title()));
            }
            assert!(started.elapsed() < Duration::from_secs(20), "{texts:?}");
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    fn fixture(name: &str) -> Vec<u8> {
        let media = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../made-explorer/tests/fixtures/media");
        std::fs::read(media.join(name)).unwrap()
    }

    #[test]
    fn fonts_and_svgs_of_a_server_are_drawn_by_a_process_and_hostile_ones_only_fail() {
        if in_child::in_child(
            "drawn_media::fonts_and_svgs_of_a_server_are_drawn_by_a_process_and_hostile_ones_only_fail",
        ) {
            return;
        }
        set_program(env!("CARGO_BIN_EXE_made-app").into());
        let mut workspace = model(1);
        workspace.set_features(RemoteFeatures {
            media: true,
            ..RemoteFeatures::default()
        });
        let (_, title) = shown(&mut workspace, "/project/a.woff2", &fixture("sample.woff2"));
        assert_eq!(title.as_deref(), Some("Made Sample Regular"));
        let (texts, _) = shown(&mut workspace, "/project/a.svg", &fixture("sample.svg"));
        assert!(
            texts.iter().any(|text| text.contains("64\u{d7}48")),
            "{texts:?}"
        );

        // A font cut short, and an SVG that nests without end.
        let font = fixture("sample.ttf");
        let cut = &font[..font.len() / 2];
        let (texts, _) = shown(&mut workspace, "/project/b.ttf", cut);
        let size = cut.len().to_string();
        assert!(texts.iter().any(|text| text.contains(&size)), "{texts:?}");
        let deep = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"9\" height=\"9\">{}{}</svg>",
            "<g>".repeat(100_000),
            "</g>".repeat(100_000)
        );
        let (texts, _) = shown(&mut workspace, "/project/b.svg", deep.as_bytes());
        assert!(
            texts
                .iter()
                .any(|text| text.contains("could not be rendered")),
            "{texts:?}"
        );
        // The workspace goes on.
        let (_, title) = shown(&mut workspace, "/project/c.otf", &fixture("sample.otf"));
        assert_eq!(title.as_deref(), Some("Made Sample Regular"));
        assert!(workspace.load_directory(path("/project")).is_ok());
        assert!(workspace.next_command().is_some());
    }
}

// ── Undo over SSH, the client (D2.1) ─────────────────────────────────────────

mod discard {
    use super::*;
    use made_app::discard_support::RemoteDiscards;
    use made_app::git_discard_view::{RowView, Section, BUSY_MESSAGE, CANNOT_UNDO};
    use made_app::remote_discard::{DiscardPlace, LOST_BEFORE_START, LOST_UNKNOWN, OTHER_PLACE};
    use made_app::worktree::{RecordedState, DISCARD_FILE_FILTERS_MESSAGE};
    use made_remote::git::COPY_LETTER;
    use made_remote::git_branch::BranchWrite;
    use made_remote::protocol::{
        discard_part, discard_parts, DeletedWire, DiscardAnswer, DiscardItem, DiscardItems,
        DiscardJobState, DiscardProgress, DiscardRecord, DiscardRefusal, DiscardVerb, FileFailure,
        GitPath, OutcomeWire, PathAnswer, RunningWrite, SkipWire, WriteKind, DISCARD_PART_BYTES,
        MAX_DISCARD_BYTES, RPC_BOUND,
    };
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    fn git_path(bytes: &[u8]) -> GitPath {
        GitPath::new(bytes).unwrap()
    }

    /// A record of `path`, distinct for each path.
    fn record_of(path: &GitPath) -> DiscardRecord {
        let hash = path.as_bytes().iter().fold(7_u64, |hash, byte| {
            hash.wrapping_mul(1_099_511_628_211)
                .wrapping_add(u64::from(*byte))
        });
        let seal = git_path(format!("{hash:016x}").as_bytes());
        serde_json::from_value(serde_json::json!({
            "s": RecordedState::unreadable(),
            "k": String::from(seal),
        }))
        .unwrap()
    }

    fn answers<T: Clone>(items: &DiscardItems, result: T) -> Vec<PathAnswer<T>> {
        items
            .0
            .iter()
            .map(|item| PathAnswer {
                path: item.path.clone(),
                result: result.clone(),
            })
            .collect()
    }

    /// What a server answers when everything is done as asked.
    fn done(verb: DiscardVerb, items: &DiscardItems) -> DiscardAnswer {
        match verb {
            DiscardVerb::Check => DiscardAnswer::Allowed,
            DiscardVerb::Submodules => DiscardAnswer::Submodules { paths: vec![] },
            DiscardVerb::Record => DiscardAnswer::Recorded {
                records: items.0.iter().map(|item| record_of(&item.path)).collect(),
            },
            DiscardVerb::Restore | DiscardVerb::Unstage => DiscardAnswer::Written {
                results: answers(items, OutcomeWire::Done),
                message: None,
            },
            DiscardVerb::Delete => DiscardAnswer::Deleted {
                results: answers(items, DeletedWire::Deleted),
            },
        }
    }

    type Transfer = (u64, DiscardVerb, u32, DiscardProgress);
    type Answer = dyn FnMut(DiscardVerb, &DiscardItems) -> DiscardAnswer;
    /// `Some(None)` leaves an operation unanswered.
    type Meddle = dyn FnMut(&Operation) -> Option<Option<Operation>>;

    /// The server's side of the discard protocol, as strict as the real one:
    /// one request and one answer at a time, numbered parts, one write.
    struct Server {
        toplevel: RemotePath,
        status: Vec<u8>,
        transfer: Option<Transfer>,
        jobs: BTreeMap<u64, (DiscardVerb, DiscardItems, Option<Vec<u8>>)>,
        reading: Option<(u64, u32)>,
        next_job: u64,
        /// A write that no job of this client is.
        running: Option<RunningWrite>,
        /// Jobs of these verbs do not end.
        held: Vec<DiscardVerb>,
        answer: Box<Answer>,
        /// Refuse an operation, or leave it unanswered.
        meddle: Box<Meddle>,
        /// Everything that was asked of a job, and each whole request.
        log: Vec<Operation>,
        requests: Vec<(DiscardVerb, DiscardItems)>,
    }

    impl Server {
        fn new(status: &[u8]) -> Self {
            Self {
                toplevel: path("/project"),
                status: status.to_vec(),
                transfer: None,
                jobs: BTreeMap::new(),
                reading: None,
                next_job: 100,
                running: None,
                held: Vec::new(),
                answer: Box::new(done),
                meddle: Box::new(|_| None),
                log: Vec::new(),
                requests: Vec::new(),
            }
        }

        /// What the connection or the root takes with it.
        fn leave(&mut self) {
            self.transfer = None;
            self.reading = None;
            self.jobs.retain(|_, (verb, _, _)| verb.write().is_some());
        }

        fn finish(&mut self) {
            self.held.clear();
            for (verb, items, answer) in self.jobs.values_mut() {
                if answer.is_none() {
                    *answer = Some((self.answer)(*verb, items).encode().unwrap());
                }
            }
        }

        fn writing(&self) -> Option<RunningWrite> {
            self.running.or_else(|| {
                self.jobs
                    .iter()
                    .find(|(_, (verb, _, answer))| verb.write().is_some() && answer.is_none())
                    .map(|(id, (verb, _, _))| RunningWrite {
                        write_id: *id,
                        kind: verb.write().unwrap(),
                    })
            })
        }

        fn refuse(code: ErrorCode) -> Operation {
            Operation::Error { code }
        }

        fn handle(&mut self, request: &Operation, root: &RemotePath) -> Option<Operation> {
            if let Some(reply) = (self.meddle)(request) {
                return reply;
            }
            Some(match request {
                Operation::DiscardBegin {
                    transfer_id,
                    verb,
                    root: at,
                    paths,
                    parts,
                    total,
                    ..
                } => {
                    assert_eq!(at, root, "a discard is asked for the tab's root only");
                    if self.transfer.is_some() {
                        return Some(Self::refuse(ErrorCode::Limit));
                    }
                    let progress = DiscardProgress::new(*parts, *total, MAX_DISCARD_BYTES).unwrap();
                    self.transfer = Some((*transfer_id, *verb, *paths, progress));
                    Operation::Ack
                }
                Operation::DiscardChunk {
                    transfer_id,
                    part,
                    data,
                } => match self.transfer.as_mut() {
                    Some((id, _, _, progress)) if id == transfer_id => {
                        progress.append(*part, data).unwrap();
                        Operation::Ack
                    }
                    _ => Self::refuse(ErrorCode::InvalidRequest),
                },
                Operation::DiscardAbort { transfer_id } => {
                    self.transfer.take_if(|(id, ..)| id == transfer_id);
                    Operation::Ack
                }
                Operation::DiscardStart { transfer_id } => {
                    let Some((_, verb, paths, progress)) =
                        self.transfer.take_if(|(id, ..)| id == transfer_id)
                    else {
                        return Some(Self::refuse(ErrorCode::InvalidRequest));
                    };
                    let items = DiscardItems::decode(verb, paths, &progress.finish().unwrap())
                        .expect("a request the server understands");
                    if verb.write().is_some() {
                        if let Some(running) = self.writing() {
                            return Some(Operation::DiscardStarted {
                                job_id: running.write_id,
                                fresh: false,
                            });
                        }
                    }
                    self.next_job += 1;
                    let answer = (!self.held.contains(&verb))
                        .then(|| (self.answer)(verb, &items).encode().unwrap());
                    self.requests.push((verb, items.clone()));
                    self.jobs.insert(self.next_job, (verb, items, answer));
                    Operation::DiscardStarted {
                        job_id: self.next_job,
                        fresh: true,
                    }
                }
                Operation::DiscardStatus { job_id } => Operation::DiscardState {
                    job_id: *job_id,
                    state: match self.jobs.get(job_id) {
                        Some((_, _, Some(answer))) => DiscardJobState::Finished {
                            parts: discard_parts(answer.len() as u64),
                            total: answer.len() as u64,
                        },
                        Some((_, _, None)) => DiscardJobState::Running,
                        None => DiscardJobState::Unknown,
                    },
                },
                Operation::DiscardRead { job_id, part } => {
                    if self.reading.is_some_and(|(job, _)| job != *job_id) {
                        return Some(Self::refuse(ErrorCode::Limit));
                    }
                    let next = self.reading.take().map_or(0, |(_, next)| next);
                    let Some((_, _, Some(answer))) = self.jobs.get(job_id) else {
                        return Some(Self::refuse(ErrorCode::InvalidRequest));
                    };
                    assert_eq!(*part, next, "parts are read in order");
                    let data = discard_part(answer, *part).unwrap();
                    if part + 1 == discard_parts(answer.len() as u64) {
                        self.jobs.remove(job_id);
                    } else {
                        self.reading = Some((*job_id, part + 1));
                    }
                    Operation::DiscardPart {
                        job_id: *job_id,
                        part: *part,
                        data,
                    }
                }
                Operation::DiscardCancel { job_id } => {
                    if self
                        .jobs
                        .get(job_id)
                        .is_some_and(|(verb, _, _)| verb.write().is_some())
                    {
                        return Some(Self::refuse(ErrorCode::InvalidRequest));
                    }
                    self.jobs.remove(job_id);
                    self.reading.take_if(|(job, _)| job == job_id);
                    Operation::Ack
                }
                Operation::WriteQuery => Operation::WriteRunning {
                    running: self.writing(),
                },
                other => panic!("not a discard operation: {other:?}"),
            })
        }
    }

    /// One SSH tab with the server it talks to.
    struct Tab {
        ws: RemoteWorkspace,
        undo: RemoteDiscards,
        server: Server,
        now: Instant,
        unsaved: Option<RemotePath>,
        /// Requests of a discard that went out, with the root generation.
        sent: Vec<WireEnvelope>,
    }

    fn all(git_discard: bool) -> RemoteFeatures {
        RemoteFeatures {
            editing: true,
            media: true,
            file_ops: true,
            git_diff: true,
            git_branches: true,
            git_discard,
            ..RemoteFeatures::default()
        }
    }

    impl Tab {
        fn attached(status: &[u8], git_discard: bool) -> Self {
            let mut ws = model(1);
            ws.set_features(all(git_discard));
            ws.begin_resnapshot().unwrap();
            let mut tab = Self {
                ws,
                undo: RemoteDiscards::default(),
                server: Server::new(status),
                now: Instant::now(),
                unsaved: None,
                sent: Vec::new(),
            };
            tab.settle();
            assert!(!tab.ws.resnapshot_pending());
            tab
        }

        fn new(status: &[u8]) -> Self {
            Self::attached(status, true)
        }

        fn is_discard(operation: &Operation) -> bool {
            matches!(
                operation,
                Operation::DiscardBegin { .. }
                    | Operation::DiscardChunk { .. }
                    | Operation::DiscardStart { .. }
                    | Operation::DiscardAbort { .. }
                    | Operation::DiscardStatus { .. }
                    | Operation::DiscardRead { .. }
                    | Operation::DiscardCancel { .. }
                    | Operation::WriteQuery
            )
        }

        /// The reply to `request`, or `None` when the server says nothing.
        fn answer(&mut self, request: &WireEnvelope) -> Option<Operation> {
            if Self::is_discard(&request.operation) {
                self.server.log.push(request.operation.clone());
                let root = self.ws.root().clone();
                return self.server.handle(&request.operation, &root);
            }
            Some(match &request.operation {
                Operation::RootValidate { path } => Operation::RootResult {
                    requested: path.clone(),
                    path: path.clone(),
                    generation: request.identity.generation,
                },
                Operation::RootSelect { path } => {
                    self.server.leave();
                    Operation::RootResult {
                        requested: path.clone(),
                        path: path.clone(),
                        generation: request.identity.generation + 1,
                    }
                }
                Operation::List { path } => Operation::Listed {
                    path: path.clone(),
                    entries: vec![],
                    truncated: false,
                    done: true,
                },
                Operation::Watch { path } => Operation::Changed { path: path.clone() },
                Operation::SessionState | Operation::GrokState => Operation::Error {
                    code: ErrorCode::Unavailable,
                },
                Operation::BranchWriteStart { .. } => Operation::BranchWriteStarted {
                    write_id: 9,
                    fresh: true,
                },
                Operation::Cancel { .. } => return None,
                other => panic!("unexpected {other:?}"),
            })
        }

        /// One tick of the tab, in which the server answers everything.
        fn turn(&mut self) {
            self.undo
                .sync(&mut self.ws, self.unsaved.as_ref(), self.now);
            while let Some(request) = self.ws.next_command() {
                let operation = request.operation.clone();
                if let Operation::GitRead { command } = &operation {
                    self.serve_git(&request, *command);
                    continue;
                }
                if Self::is_discard(&operation) {
                    self.sent.push(request.clone());
                }
                if let Some(answer) = self.answer(&request) {
                    let _ = self.ws.accept(reply(&request, answer));
                }
            }
            self.now += Duration::from_millis(100);
        }

        fn serve_git(&mut self, request: &WireEnvelope, command: GitRead) {
            let toplevel = [self.server.toplevel.as_bytes(), b"\n"].concat();
            let data: &[u8] = match command {
                GitRead::ShowToplevel => &toplevel,
                GitRead::Branch => b"main\n",
                GitRead::GitDir | GitRead::CommonDir => b"/project/.git\n",
                GitRead::WorktreeList => b"",
                GitRead::CommitId => b"12345678\n",
                GitRead::CommitSubject => b"Subject\n",
                GitRead::Status => &self.server.status,
            };
            let mut parts: Vec<&[u8]> = data.chunks(DISCARD_PART_BYTES).collect();
            if parts.is_empty() {
                parts.push(b"");
            }
            let mut offset = 0;
            let last = parts.len() - 1;
            for (at, part) in parts.into_iter().enumerate() {
                self.ws
                    .accept(reply(
                        request,
                        Operation::GitResult {
                            command,
                            offset,
                            data: Chunk::new(part.to_vec()).unwrap(),
                            done: at == last,
                        },
                    ))
                    .unwrap();
                offset += part.len() as u64;
            }
        }

        fn turns(&mut self, count: usize) {
            for _ in 0..count {
                self.turn();
            }
        }

        /// Until nothing more happens by itself.
        fn settle(&mut self) {
            self.turns(30);
        }

        fn row(&self, section: Section, name: &[u8]) -> RowView {
            let at = RemotePath::new([b"/project/", name].concat()).unwrap();
            self.undo
                .rows()
                .iter()
                .find(|row| row.is_server_row(section.title(), &at))
                .unwrap_or_else(|| panic!("no {section:?} row {name:?}"))
                .clone()
        }

        fn ask(&mut self, section: Section, name: &[u8]) {
            let row = self.row(section, name);
            assert!(self.undo.model_mut().ask(&row), "not asked: {name:?}");
        }

        /// Undo one row: ask, wait for the recording, confirm.
        fn undo(&mut self, section: Section, name: &[u8]) {
            self.ask(section, name);
            self.settle();
            assert!(self.undo.model_mut().confirm(), "not confirmed: {name:?}");
            self.settle();
        }

        fn open_all(&mut self) {
            let rows = self.undo.rows().to_vec();
            assert!(self.undo.model_mut().open_undo_all(&rows));
        }

        fn undo_all(&mut self) {
            self.open_all();
            self.settle();
            assert!(
                self.undo.model_mut().confirm_undo_all(),
                "{:?}",
                self.undo.model().dialog()
            );
        }

        fn lines(&self) -> String {
            self.undo
                .model()
                .result()
                .map(|result| result.lines().join("\n"))
                .unwrap_or_default()
        }

        fn writes(&self) -> Vec<(DiscardVerb, Vec<Vec<u8>>)> {
            self.server
                .requests
                .iter()
                .filter(|(verb, _)| verb.write().is_some())
                .map(|(verb, items)| {
                    let named = items
                        .0
                        .iter()
                        .map(|item| item.path.as_bytes().to_vec())
                        .collect();
                    (*verb, named)
                })
                .collect()
        }

        fn drop_connection(&mut self) {
            self.ws.disconnect();
            self.server.leave();
        }

        fn reconnect(&mut self) {
            let epoch = self.ws.identity().epoch + 1;
            self.ws.reattach(epoch).unwrap();
            self.ws.set_features(all(true));
        }

        fn select(&mut self, root: &str) {
            self.ws.select_root(path(root)).unwrap();
        }

        /// Run until a job of `verb` is at work on the server.
        fn until_running(&mut self, verb: DiscardVerb) {
            for _ in 0..100 {
                if self
                    .server
                    .jobs
                    .values()
                    .any(|(of, _, answer)| *of == verb && answer.is_none())
                {
                    return;
                }
                self.turn();
            }
            panic!("{verb:?} never started");
        }
    }

    const MIXED: &[u8] = b"M  staged\0MM both\0 M changed\0?? new\0UU merge\0";

    /// Scenario `Remote discard` (client half): each section is asked, recorded,
    /// confirmed and written on the server with the record sent back unchanged.
    #[test]
    fn each_row_is_recorded_when_asked_and_written_with_what_was_recorded() {
        let mut tab = Tab::new(MIXED);
        tab.ask(Section::Changes, b"changed");
        assert!(!tab.undo.model().inline().unwrap().can_confirm);
        assert!(!tab.undo.model_mut().confirm(), "before the recording");
        tab.settle();
        assert!(tab.undo.model().inline().unwrap().can_confirm);
        assert!(tab
            .undo
            .model()
            .inline()
            .unwrap()
            .confirm_tooltip
            .contains(CANNOT_UNDO));
        assert!(tab.writes().is_empty(), "nothing is written unconfirmed");
        tab.settle();
        assert!(tab.undo.model_mut().confirm());
        tab.settle();
        let (verb, items) = tab.server.requests.last().unwrap().clone();
        assert_eq!(verb, DiscardVerb::Restore);
        assert_eq!(
            items.0,
            [DiscardItem {
                path: git_path(b"changed"),
                original: None,
                letter: Some('M'),
                record: Some(record_of(&git_path(b"changed"))),
            }]
        );
        assert!(!tab.undo.model().is_busy());
        assert!(tab.undo.model().result().unwrap().is_complete());
        assert_eq!(
            tab.ws.projection().git_view.as_ref().unwrap().freshness,
            Freshness::Stale,
            "what was written is read again"
        );

        tab.undo(Section::Staged, b"both");
        let (verb, items) = tab.server.requests.last().unwrap().clone();
        assert_eq!(verb, DiscardVerb::Unstage);
        assert_eq!(items.0[0].record, None, "an unstage records nothing");
        assert_eq!(items.0[0].letter, Some('M'));

        tab.ask(Section::Untracked, b"new");
        assert_eq!(
            tab.undo.model().inline().unwrap().question.text(),
            "Delete new permanently?"
        );
        tab.settle();
        assert!(tab.undo.model_mut().confirm());
        tab.settle();
        let (verb, items) = tab.server.requests.last().unwrap().clone();
        assert_eq!(verb, DiscardVerb::Delete);
        assert_eq!(items.0[0].record, Some(record_of(&git_path(b"new"))));
        assert_eq!(tab.writes().len(), 3, "each confirmed write once");
        for request in &tab.sent {
            assert_eq!(request.identity.generation, tab.ws.identity().generation);
        }
    }

    /// A question that closes, or is asked again, drops what was recorded for it.
    #[test]
    fn a_closed_question_drops_its_recording_and_a_late_answer_changes_nothing() {
        let mut tab = Tab::new(b" M a\0 M b\0");
        tab.server.held = vec![DiscardVerb::Record];
        tab.ask(Section::Changes, b"a");
        tab.until_running(DiscardVerb::Record);
        tab.undo.model_mut().cancel();
        tab.ask(Section::Changes, b"b");
        tab.turns(5);
        assert!(
            tab.server
                .log
                .iter()
                .any(|operation| matches!(operation, Operation::DiscardCancel { .. })),
            "the server drops the first recording"
        );
        let recording: Vec<_> = tab
            .server
            .jobs
            .values()
            .map(|(_, items, _)| items.0[0].path.clone())
            .collect();
        assert_eq!(recording, [git_path(b"b")]);
        assert!(!tab.undo.model().inline().unwrap().can_confirm);
        tab.server.finish();
        tab.settle();
        assert!(tab.undo.model().inline().unwrap().can_confirm);
        assert!(tab.undo.model_mut().confirm());
        tab.settle();
        assert_eq!(tab.writes(), [(DiscardVerb::Restore, vec![b"b".to_vec()])]);

        // Closed while its request is still being sent.
        let mut tab = Tab::new(b" M a\0");
        tab.server.meddle = Box::new(|operation| {
            matches!(operation, Operation::DiscardChunk { .. }).then_some(None)
        });
        tab.ask(Section::Changes, b"a");
        tab.turn();
        tab.undo.model_mut().cancel();
        tab.server.meddle = Box::new(|_| None);
        tab.settle();
        assert!(tab.server.transfer.is_none(), "it was aborted");
        tab.undo(Section::Changes, b"a");
        assert_eq!(tab.writes().len(), 1);

        // Closed while its start is not acknowledged: cancelled once it is.
        let mut tab = Tab::new(b" M a\0");
        tab.server.held = vec![DiscardVerb::Record];
        tab.ask(Section::Changes, b"a");
        let mut start = None;
        for _ in 0..10 {
            tab.undo.sync(&mut tab.ws, None, tab.now);
            while let Some(request) = tab.ws.next_command() {
                if matches!(request.operation, Operation::DiscardStart { .. }) {
                    start = Some(request);
                    break;
                }
                let answer = tab.answer(&request).unwrap();
                tab.ws.accept(reply(&request, answer)).unwrap();
            }
            if start.is_some() {
                break;
            }
        }
        let start = start.expect("a start");
        tab.undo.model_mut().cancel();
        tab.turn();
        let answer = tab.answer(&start).unwrap();
        tab.ws.accept(reply(&start, answer)).unwrap();
        tab.settle();
        assert!(tab.server.jobs.is_empty(), "nothing is left recording");
    }

    /// A write past the RPC bound is still running, never failed or unknown.
    #[test]
    fn a_write_past_the_rpc_bound_is_shown_as_still_running_and_its_result_is_delivered() {
        let mut tab = Tab::new(MIXED);
        tab.server.held = vec![DiscardVerb::Restore];
        tab.ask(Section::Changes, b"changed");
        tab.settle();
        assert!(tab.undo.model_mut().confirm());
        tab.until_running(DiscardVerb::Restore);
        let began = tab.now;
        while tab.now < began + RPC_BOUND * 3 {
            tab.turn();
            let _ = tab.ws.expire(tab.now);
        }
        assert!(tab.undo.model().is_busy());
        assert!(tab.undo.model().is_still_running());
        assert!(tab.undo.model().result().is_none());
        assert_eq!(tab.ws.connection(), ConnectionState::Connected);
        let asked = tab
            .server
            .log
            .iter()
            .filter(|operation| matches!(operation, Operation::DiscardStatus { .. }))
            .count();
        assert!(asked < 45, "asked at most once a second: {asked}");

        // A status that nobody answered is asked again.
        let silent = tab.now + RPC_BOUND * 2;
        tab.server.meddle = Box::new(|operation| {
            matches!(operation, Operation::DiscardStatus { .. }).then_some(None)
        });
        while tab.now < silent {
            tab.turn();
            let _ = tab.ws.expire(tab.now);
        }
        assert!(tab.undo.model().is_busy());
        tab.server.meddle = Box::new(|_| None);
        tab.server.finish();
        let ended = tab.now + RPC_BOUND * 2;
        while tab.now < ended && tab.undo.model().is_busy() {
            tab.turn();
            let _ = tab.ws.expire(tab.now);
        }
        assert!(tab.undo.model().result().unwrap().is_complete());
        assert_eq!(tab.writes().len(), 1);
    }

    /// Scenario `Connection lost during a discard`.
    #[test]
    fn a_lost_connection_leaves_unfinished_steps_unknown_and_nothing_is_retried() {
        let mut tab = Tab::new(MIXED);
        tab.server.held = vec![DiscardVerb::Unstage];
        tab.undo_all();
        tab.until_running(DiscardVerb::Unstage);
        tab.drop_connection();
        tab.turns(3);
        assert!(!tab.undo.model().is_busy());
        let lines = tab.lines();
        for expected in [
            "Changes: 2 done",
            "Staged Changes: 2 unknown",
            "Untracked: 1 unknown",
            LOST_UNKNOWN,
        ] {
            assert!(lines.contains(expected), "{expected}: {lines}");
        }
        assert!(tab.undo.rows().is_empty(), "nothing is offered meanwhile");
        let written = tab.writes();
        assert_eq!(written.len(), 2);

        // The write outlived the connection: the controls stay disabled until
        // it ends, and then the changes are read again.
        tab.reconnect();
        tab.settle();
        assert_eq!(tab.writes(), written, "nothing was sent again");
        assert!(tab.lines().contains(LOST_UNKNOWN), "the result stays");
        assert!(!tab.undo.rows().is_empty());
        assert!(tab.ws.writes_elsewhere());
        let row = tab.row(Section::Staged, b"staged");
        assert!(!tab.undo.model_mut().ask(&row));
        let rows = tab.undo.rows().to_vec();
        assert!(!tab.undo.model_mut().open_undo_all(&rows));
        assert_eq!(
            tab.ws
                .start_branch_write(BranchWrite::Create { name: "x".into() }),
            Err(ActionError::Busy)
        );
        tab.server.status = b" M staged\0".to_vec();
        tab.server.finish();
        tab.settle();
        let _ = tab.ws.reconcile();
        tab.settle();
        assert!(!tab.ws.writes_elsewhere());
        assert_eq!(
            tab.undo.rows().len(),
            1,
            "the view shows what the server read"
        );
        let row = tab.row(Section::Changes, b"staged");
        assert!(tab.undo.model_mut().ask(&row), "enabled again");
        assert_eq!(tab.writes(), written);
    }

    /// Scenario `Remote transfer limits` (the second case): a transfer that was
    /// cut off is reported as not done.
    #[test]
    fn a_connection_lost_before_the_start_is_reported_as_not_done() {
        let mut tab = Tab::new(MIXED);
        tab.undo_all();
        tab.server.meddle = Box::new(|operation| {
            matches!(operation, Operation::DiscardChunk { .. }).then_some(None)
        });
        tab.turns(3);
        assert!(tab.undo.model().is_busy());
        tab.drop_connection();
        tab.turn();
        let lines = tab.lines();
        assert!(lines.contains(LOST_BEFORE_START), "{lines}");
        assert!(lines.contains("Changes: not attempted"), "{lines}");
        assert!(lines.contains("Untracked: not attempted"), "{lines}");
        assert!(!lines.contains("unknown"), "{lines}");
        tab.server.meddle = Box::new(|_| None);
        tab.reconnect();
        tab.settle();
        assert!(tab.writes().is_empty(), "nothing was written or retried");
        assert!(!tab.ws.writes_elsewhere());
    }

    /// Scenario: a lost connection while recording offers no write.
    #[test]
    fn a_connection_lost_while_recording_offers_no_write() {
        let mut tab = Tab::new(MIXED);
        tab.server.held = vec![DiscardVerb::Record];
        tab.ask(Section::Untracked, b"new");
        tab.until_running(DiscardVerb::Record);
        tab.drop_connection();
        tab.turn();
        assert!(tab.undo.model().inline().is_none());
        assert!(!tab.undo.model_mut().confirm());

        let mut tab = Tab::new(MIXED);
        tab.server.held = vec![DiscardVerb::Record];
        tab.open_all();
        tab.until_running(DiscardVerb::Record);
        tab.drop_connection();
        tab.turn();
        assert!(!tab.undo.model().dialog_open());
        assert!(!tab.undo.model_mut().confirm_undo_all());
        tab.reconnect();
        tab.settle();
        assert!(tab.writes().is_empty());
    }

    /// A recording the server refuses is told, and offers no write.
    #[test]
    fn a_recording_the_server_refuses_is_told_and_offers_no_write() {
        let mut tab = Tab::new(MIXED);
        tab.server.answer = Box::new(|verb, items| match verb {
            DiscardVerb::Record => DiscardAnswer::Refused(DiscardRefusal::Unavailable {
                reason: "no git".into(),
            }),
            _ => done(verb, items),
        });
        tab.ask(Section::Untracked, b"new");
        tab.settle();
        assert!(tab.undo.model().inline().is_none());
        assert!(tab.lines().contains("no git"), "{}", tab.lines());
        tab.open_all();
        tab.settle();
        let dialog = tab.undo.model().dialog().unwrap();
        assert_eq!(dialog.refusal.as_deref(), Some("no git"));
        assert!(dialog.cancel_only);
        assert!(!tab.undo.model_mut().confirm_undo_all());
        assert!(tab.writes().is_empty());
    }

    /// A start nobody acknowledged may have started: unknown, never repeated,
    /// and the gate is kept until the server says that nothing runs.
    #[test]
    fn a_start_that_is_not_acknowledged_is_unknown_and_never_repeated() {
        let mut tab = Tab::new(MIXED);
        tab.ask(Section::Untracked, b"new");
        tab.settle();
        assert!(tab.undo.model_mut().confirm());
        tab.server.meddle = Box::new(|operation| {
            matches!(operation, Operation::DiscardStart { .. }).then_some(None)
        });
        tab.turns(3);
        tab.server.running = Some(RunningWrite {
            write_id: 7,
            kind: WriteKind::Delete,
        });
        let until = tab.now + RPC_BOUND + Duration::from_secs(1);
        while tab.now < until {
            tab.turn();
            let _ = tab.ws.expire(tab.now);
        }
        assert!(
            tab.lines().contains("Untracked: 1 unknown"),
            "{}",
            tab.lines()
        );
        assert!(tab.ws.writes_elsewhere());
        tab.server.meddle = Box::new(|_| None);
        tab.settle();
        assert!(tab.ws.writes_elsewhere(), "the server says it runs");
        tab.server.running = None;
        tab.settle();
        assert!(!tab.ws.writes_elsewhere());
        let starts = tab
            .sent
            .iter()
            .filter(|request| matches!(request.operation, Operation::DiscardStart { .. }))
            .count();
        // The submodule lookup, the recording and the one write.
        assert_eq!(starts, 3);
    }

    impl Tab {
        /// One confirmed deletion whose start the server leaves unanswered.
        fn start_unanswered(&mut self) {
            self.ask(Section::Untracked, b"new");
            self.settle();
            assert!(self.undo.model_mut().confirm());
            self.server.meddle = Box::new(|operation| {
                matches!(
                    operation,
                    Operation::DiscardStart { .. } | Operation::WriteQuery
                )
                .then_some(None)
            });
            self.turns(3);
            assert!(self.undo.model().is_busy());
        }

        /// Read what is stale and let `time` pass, with its time limits.
        fn pass(&mut self, time: Duration) {
            let until = self.now + time;
            while self.now < until {
                self.turn();
                let _ = self.ws.expire(self.now);
                let _ = self.ws.reconcile();
            }
        }
    }

    /// A start that is on its way when the connection goes may have started.
    #[test]
    fn a_connection_lost_before_the_start_is_acknowledged_is_unknown() {
        let mut tab = Tab::new(MIXED);
        tab.start_unanswered();
        tab.drop_connection();
        tab.turn();
        let lines = tab.lines();
        assert!(lines.contains("Untracked: 1 unknown"), "{lines}");
        assert!(lines.contains(LOST_UNKNOWN), "{lines}");
        assert!(!lines.contains(LOST_BEFORE_START), "{lines}");
        tab.server.meddle = Box::new(|_| None);
        tab.reconnect();
        assert!(tab.ws.writes_elsewhere(), "until the server said otherwise");
        tab.settle();
        assert!(!tab.ws.writes_elsewhere());
        assert!(tab.writes().is_empty(), "nothing was sent again");

        // Nor does another place drop it as one that was not started.
        let mut tab = Tab::new(MIXED);
        tab.start_unanswered();
        tab.server.toplevel = path("/");
        tab.ws.refresh_git().unwrap();
        tab.turns(2);
        assert!(tab.undo.model().is_busy());
        tab.select("/project/sub");
        assert!(tab.ws.writes_elsewhere());
    }

    /// Only the server's own refusal says that nothing was started: an answer
    /// that it was too slow, or lost something, does not.
    #[test]
    fn a_start_answered_with_a_time_limit_or_a_loss_is_unknown() {
        for code in [
            ErrorCode::Timeout,
            ErrorCode::SessionLost,
            ErrorCode::Cancelled,
        ] {
            let mut tab = Tab::new(MIXED);
            tab.ask(Section::Untracked, b"new");
            tab.settle();
            assert!(tab.undo.model_mut().confirm());
            tab.server.meddle = Box::new(move |operation| match operation {
                Operation::DiscardStart { .. } => Some(Some(Operation::Error { code })),
                Operation::WriteQuery => Some(None),
                _ => None,
            });
            tab.turns(5);
            let lines = tab.lines();
            assert!(lines.contains("Untracked: 1 unknown"), "{code:?}: {lines}");
            assert!(tab.ws.writes_elsewhere(), "{code:?}");
        }
    }

    /// A write that ended before it was first asked about changed something:
    /// what is shown is read again then too.
    #[test]
    fn a_write_that_ends_before_it_is_asked_about_is_read_again() {
        // After a start nobody acknowledged.
        let mut tab = Tab::new(MIXED);
        tab.start_unanswered();
        tab.pass(RPC_BOUND + Duration::from_secs(1));
        assert!(tab.lines().contains("unknown"), "{}", tab.lines());
        assert!(tab.ws.writes_elsewhere());
        assert_eq!(
            tab.ws.projection().git_view.as_ref().unwrap().freshness,
            Freshness::Current,
            "read before the write ended"
        );
        let shown = tab.undo.rows().len();
        tab.server.status = b"M  staged\0".to_vec();
        tab.server.meddle = Box::new(|_| None);
        tab.pass(RPC_BOUND * 2);
        assert!(!tab.ws.writes_elsewhere());
        assert_ne!(shown, 1);
        assert_eq!(tab.undo.rows().len(), 1, "after a start");

        // After a reconnect.
        let mut tab = Tab::new(MIXED);
        tab.start_unanswered();
        tab.drop_connection();
        tab.reconnect();
        tab.settle();
        let _ = tab.ws.reconcile();
        tab.settle();
        assert!(tab.ws.writes_elsewhere());
        assert_eq!(tab.undo.rows().len(), shown, "read before it ended");
        tab.server.status = b"M  staged\0".to_vec();
        tab.server.meddle = Box::new(|_| None);
        tab.pass(RPC_BOUND * 2);
        assert!(!tab.ws.writes_elsewhere());
        assert_eq!(tab.undo.rows().len(), 1, "after a reconnect");
    }

    /// `start_discard` checks for itself, whatever the git view offers.
    #[test]
    fn a_discard_for_a_root_that_is_being_left_is_not_started() {
        let mut tab = Tab::new(MIXED);
        let place = tab.ws.discard_place().unwrap();
        tab.select("/project/sub");
        assert_eq!(tab.ws.root(), &place.root, "still the root");
        assert!(matches!(
            tab.ws
                .start_discard(DiscardVerb::Check, DiscardItems::default(), place),
            Err(ActionError::Rejected(_))
        ));
    }

    fn unstage(name: &[u8]) -> DiscardItems {
        DiscardItems(vec![DiscardItem {
            letter: Some('M'),
            ..DiscardItem::path(git_path(name))
        }])
    }

    #[test]
    fn a_second_discard_beside_one_of_this_client_is_not_started() {
        let mut tab = Tab::new(MIXED);
        let place = tab.ws.discard_place().unwrap();
        tab.server.held = vec![DiscardVerb::Unstage];
        tab.ws
            .start_discard(DiscardVerb::Unstage, unstage(b"staged"), place.clone())
            .unwrap();
        for _ in 0..2 {
            assert_eq!(
                tab.ws
                    .start_discard(DiscardVerb::Unstage, unstage(b"both"), place.clone()),
                Err(ActionError::Busy)
            );
            tab.until_running(DiscardVerb::Unstage);
        }
        assert!(
            tab.ws
                .start_discard(DiscardVerb::Check, DiscardItems::default(), place)
                .is_ok(),
            "what writes nothing is asked beside it"
        );
    }

    #[test]
    fn a_discard_beside_a_write_elsewhere_is_not_started() {
        let mut tab = Tab::new(MIXED);
        tab.drop_connection();
        tab.server.running = Some(RunningWrite {
            write_id: 3,
            kind: WriteKind::Branch,
        });
        tab.reconnect();
        tab.settle();
        assert!(!tab.ws.branch_writing());
        let place = tab.ws.discard_place().unwrap();
        assert_eq!(
            tab.ws
                .start_discard(DiscardVerb::Unstage, unstage(b"staged"), place),
            Err(ActionError::Busy)
        );
    }

    /// A folder that was asked for and not taken leaves what the discard that
    /// ran has to say, also once the tab is back at its own folder.
    #[test]
    fn a_refused_root_keeps_the_result_of_the_discard_that_ran() {
        let mut tab = Tab::new(MIXED);
        tab.server.held = vec![DiscardVerb::Restore];
        tab.undo_all();
        tab.until_running(DiscardVerb::Restore);
        tab.ws.select_root(path("/project/sub")).unwrap();
        tab.turn_refusing_roots();
        assert!(!tab.undo.model().is_busy());
        let lines = tab.lines();
        assert!(lines.contains("Changes: 2 unknown"), "{lines}");
        assert!(tab.ws.writes_elsewhere(), "the write still runs");
        assert!(!tab.undo.model().dialog_open());

        tab.select("/project");
        tab.settle();
        assert_eq!(tab.ws.root(), &path("/project"));
        assert!(!tab.undo.rows().is_empty());
        assert_eq!(tab.lines(), lines, "it is that folder's");
        assert!(tab.undo.model().surface(&|_| false).notice.is_some());
        tab.server.finish();
        tab.settle();
        assert!(!tab.ws.writes_elsewhere());
        assert_eq!(tab.writes().len(), 1, "no later step was started");

        // Another folder drops it.
        tab.select("/project/sub");
        tab.settle();
        assert!(tab.undo.model().result().is_none());
    }

    /// The same folder selected anew closes what was asked before, also when it
    /// was never seen without it.
    #[test]
    fn a_question_does_not_outlive_a_root_that_is_selected_anew() {
        let mut tab = Tab::new(MIXED);
        tab.ask(Section::Untracked, b"new");
        tab.settle();
        assert!(tab.undo.model().inline().unwrap().can_confirm);
        tab.select("/project");
        while let Some(request) = tab.ws.next_command() {
            if let Operation::GitRead { command } = request.operation {
                tab.serve_git(&request, command);
            } else if let Some(answer) = tab.answer(&request) {
                let _ = tab.ws.accept(reply(&request, answer));
            }
        }
        assert!(tab.ws.discard_place().is_some(), "the view is back");
        tab.turn();
        assert!(tab.undo.model().inline().is_none());
        assert!(!tab.undo.model_mut().confirm());
    }

    impl Tab {
        /// A tick in which the server takes no new root.
        fn turn_refusing_roots(&mut self) {
            self.undo.sync(&mut self.ws, None, self.now);
            while let Some(request) = self.ws.next_command() {
                if matches!(request.operation, Operation::RootSelect { .. }) {
                    let refusal = Operation::Error {
                        code: ErrorCode::Unavailable,
                    };
                    self.ws.accept(reply(&request, refusal)).unwrap();
                }
            }
            self.undo.sync(&mut self.ws, None, self.now);
        }
    }

    /// What the server refused to start was not started.
    #[test]
    fn a_start_the_server_refuses_is_not_done() {
        for (code, reason) in [
            (ErrorCode::Stale, OTHER_PLACE),
            (ErrorCode::InvalidRequest, "nothing of it was done"),
            // A write is never sent again, whatever the reason.
            (ErrorCode::Limit, "nothing of it was done"),
        ] {
            let mut tab = Tab::new(MIXED);
            tab.ask(Section::Untracked, b"new");
            tab.settle();
            assert!(tab.undo.model_mut().confirm());
            tab.server.meddle = Box::new(move |operation| {
                matches!(operation, Operation::DiscardStart { .. })
                    .then_some(Some(Operation::Error { code }))
            });
            tab.settle();
            let lines = tab.lines();
            assert!(lines.contains(reason), "{code:?}: {lines}");
            assert!(lines.contains("not attempted"), "{code:?}: {lines}");
            assert!(!tab.ws.writes_elsewhere());
        }
    }

    /// A write is never cancelled, and a reconnect asks anew what writes.
    #[test]
    fn a_write_cannot_be_cancelled_and_every_connection_is_asked_what_writes() {
        let mut tab = Tab::new(MIXED);
        let place = tab.ws.discard_place().unwrap();
        tab.server.held = vec![DiscardVerb::Unstage];
        let items = DiscardItems(vec![DiscardItem {
            letter: Some('M'),
            ..DiscardItem::path(git_path(b"staged"))
        }]);
        let job = tab
            .ws
            .start_discard(DiscardVerb::Unstage, items, place)
            .unwrap();
        tab.ws.cancel_discard(job);
        tab.until_running(DiscardVerb::Unstage);
        tab.ws.cancel_discard(job);
        tab.turns(3);
        assert!(!tab
            .server
            .log
            .iter()
            .any(|operation| matches!(operation, Operation::DiscardCancel { .. })));

        let mut tab = Tab::new(MIXED);
        tab.drop_connection();
        tab.server.running = Some(RunningWrite {
            write_id: 3,
            kind: WriteKind::Restore,
        });
        tab.reconnect();
        tab.settle();
        assert!(tab.ws.writes_elsewhere(), "not started by this client");
        tab.server.running = None;
        tab.settle();
        assert!(!tab.ws.writes_elsewhere());
    }

    /// A part nobody acknowledged: the rest is not sent, the server drops what it
    /// has, and nothing was done.
    #[test]
    fn a_part_that_is_not_acknowledged_ends_the_transfer_with_nothing_done() {
        let mut tab = Tab::new(MIXED);
        tab.ask(Section::Untracked, b"new");
        tab.settle();
        assert!(tab.undo.model_mut().confirm());
        tab.server.meddle = Box::new(|operation| {
            matches!(operation, Operation::DiscardChunk { .. }).then_some(None)
        });
        tab.turns(2);
        let _ = tab.ws.expire(Instant::now() + RPC_BOUND * 2);
        tab.server.meddle = Box::new(|_| None);
        tab.settle();
        assert!(tab
            .server
            .log
            .iter()
            .any(|operation| matches!(operation, Operation::DiscardAbort { .. })));
        assert!(tab.server.transfer.is_none());
        assert!(tab.lines().contains("not attempted"), "{}", tab.lines());
        assert!(tab.writes().is_empty());
        assert!(!tab.ws.writes_elsewhere());
        tab.undo(Section::Untracked, b"new");
        assert_eq!(tab.writes().len(), 1, "asked again, it is done");
    }

    /// The tab's own write is never taken for another one.
    #[test]
    fn the_query_is_not_asked_while_this_client_writes() {
        let mut tab = Tab::new(MIXED);
        tab.drop_connection();
        // The query of this connection is lost: it is due while the write runs.
        tab.server.meddle =
            Box::new(|operation| matches!(operation, Operation::WriteQuery).then_some(None));
        tab.reconnect();
        tab.settle();
        tab.server.held = vec![DiscardVerb::Restore];
        tab.undo_all();
        tab.until_running(DiscardVerb::Restore);
        tab.server.meddle = Box::new(|_| None);
        let until = tab.now + RPC_BOUND * 2;
        while tab.now < until {
            tab.turn();
            let _ = tab.ws.expire(tab.now);
        }
        assert!(!tab.ws.writes_elsewhere());
        tab.server.finish();
        tab.settle();
        assert!(
            tab.undo.model().result().unwrap().is_complete(),
            "{}",
            tab.lines()
        );
        assert_eq!(tab.writes().len(), 3);
    }

    /// The server had no room: what writes nothing is asked for again.
    #[test]
    fn a_recording_without_room_is_asked_for_again() {
        let mut tab = Tab::new(MIXED);
        let mut refusals = 2;
        tab.server.meddle = Box::new(move |operation| {
            if matches!(operation, Operation::DiscardStart { .. }) && refusals > 0 {
                refusals -= 1;
                return Some(Some(Operation::Error {
                    code: ErrorCode::Limit,
                }));
            }
            None
        });
        // The real server has used the transfer up by then.
        tab.ask(Section::Changes, b"changed");
        for _ in 0..40 {
            if tab.server.transfer.is_some()
                && tab.sent.last().is_some_and(|request| {
                    matches!(request.operation, Operation::DiscardStart { .. })
                })
            {
                tab.server.transfer = None;
            }
            tab.turn();
        }
        assert!(tab.undo.model().inline().unwrap().can_confirm);
    }

    /// Scenario `Server write still running after a reconnect`, the query: only
    /// after the resnapshot, and only where the helper knows it.
    #[test]
    fn what_writes_is_asked_after_the_resnapshot_and_only_of_a_helper_that_knows() {
        let mut ws = model(1);
        ws.set_features(all(true));
        ws.begin_resnapshot().unwrap();
        let mut now = Instant::now();
        let mut queried_at = None;
        let mut undo = RemoteDiscards::default();
        let mut answered = 0;
        for _ in 0..40 {
            undo.sync(&mut ws, None, now);
            now += Duration::from_millis(100);
            let Some(request) = ws.next_command() else {
                continue;
            };
            let answer = match &request.operation {
                Operation::WriteQuery => {
                    assert!(!ws.resnapshot_pending(), "asked before the resnapshot");
                    queried_at.get_or_insert(answered);
                    Operation::WriteRunning { running: None }
                }
                Operation::RootValidate { path } => Operation::RootResult {
                    requested: path.clone(),
                    path: path.clone(),
                    generation: request.identity.generation,
                },
                Operation::List { path } => Operation::Listed {
                    path: path.clone(),
                    entries: vec![],
                    truncated: false,
                    done: true,
                },
                Operation::Watch { path } => Operation::Changed { path: path.clone() },
                _ => Operation::Error {
                    code: ErrorCode::Unavailable,
                },
            };
            ws.accept(reply(&request, answer)).unwrap();
            answered += 1;
        }
        assert!(queried_at.is_some_and(|at| at > 8), "{queried_at:?}");

        let mut tab = Tab::attached(MIXED, false);
        tab.reconnect_old();
        tab.settle();
        assert!(tab.sent.is_empty(), "{:?}", tab.server.log);
    }

    impl Tab {
        fn reconnect_old(&mut self) {
            self.drop_connection();
            let epoch = self.ws.identity().epoch + 1;
            self.ws.reattach(epoch).unwrap();
            self.ws.set_features(all(false));
        }
    }

    /// Scenario `Older companion without branch support`.
    #[test]
    fn an_older_helper_is_asked_nothing_and_undo_says_why_it_cannot_be_used() {
        let mut tab = Tab::attached(MIXED, false);
        assert!(!tab.undo.rows().is_empty(), "the git view still works");
        assert!(!tab.undo.model().is_available());
        assert!(tab.undo.model().undo_all_shown(), "Undo is shown");
        let row = tab.row(Section::Changes, b"changed");
        assert!(row.offers_undo());
        assert!(!tab.undo.model_mut().ask(&row));
        let rows = tab.undo.rows().to_vec();
        assert!(!tab.undo.model_mut().open_undo_all(&rows));
        tab.settle();
        assert!(tab.sent.is_empty());
        let place = DiscardPlace {
            root: path("/project"),
            toplevel: path("/project"),
        };
        assert_eq!(
            tab.ws
                .start_discard(DiscardVerb::Check, DiscardItems::default(), place),
            Err(ActionError::NeedsUpdatedHelper)
        );
        // Until the helper said what it can do, nothing is shown.
        let mut ws = model(1);
        ws.refresh_git().unwrap();
        accept_git(&mut ws, Ok(b" M a\0"));
        let mut undo = RemoteDiscards::default();
        undo.sync(&mut ws, None, Instant::now());
        assert!(undo.rows().is_empty());
        assert!(ws.next_command().is_none());
    }

    /// A copy is listed with its own letter, never as a rename or a conflict.
    #[test]
    fn a_copy_of_the_server_is_listed_with_the_copy_letter() {
        let mut tab = Tab::new(b"C  copy\0from\0R  new\0old\0UU both\0R  in\0../out\0");
        let view = tab.ws.projection().git_view.clone().unwrap();
        let letter = |name: &str| {
            view.groups
                .iter()
                .flat_map(|group| &group.rows)
                .find(|row| row.path.as_bytes().ends_with(name.as_bytes()))
                .map(|row| (row.letter, row.kind))
                .unwrap()
        };
        use made_remote::git::ChangeKind::{Conflict, Renamed};
        assert_eq!(letter("/copy"), (COPY_LETTER, Renamed));
        assert_eq!(letter("/new"), ('R', Renamed));
        assert_eq!(letter("/both"), ('C', Conflict));
        tab.undo(Section::Staged, b"copy");
        let (verb, items) = tab.server.requests.last().unwrap().clone();
        assert_eq!(verb, DiscardVerb::Unstage);
        assert_eq!(items.0[0].letter, Some(COPY_LETTER));
        assert_eq!(items.0[0].original, Some(git_path(b"from")));
        let outside = tab.row(Section::Staged, b"in");
        assert!(!outside.offers_undo(), "its previous path is outside");
    }

    /// Scenario `Undo all on an SSH workspace states permanence`.
    #[test]
    fn the_dialog_states_what_is_deleted_on_the_server_and_cancel_changes_nothing() {
        let mut tab = Tab::new(b" M a\0?? n\0?? o\0");
        tab.open_all();
        tab.settle();
        let dialog = tab.undo.model().dialog().unwrap().clone();
        assert!(dialog.can_confirm);
        assert!(dialog
            .lines
            .contains(&"Untracked: 2 files deleted permanently on the server".to_owned()));
        assert!(dialog
            .warnings
            .contains(&"Discarded changes cannot be recovered.".to_owned()));
        tab.undo.model_mut().cancel_undo_all();
        tab.settle();
        assert!(tab.writes().is_empty());

        tab.undo_all();
        tab.settle();
        assert_eq!(
            tab.writes(),
            [
                (DiscardVerb::Restore, vec![b"a".to_vec()]),
                (DiscardVerb::Delete, vec![b"n".to_vec(), b"o".to_vec()]),
            ]
        );
        assert!(tab.undo.model().result().unwrap().is_complete());
    }

    /// Requests and answers of any size go in numbered parts, one request at a
    /// time; nothing in between waits for more than one of them.
    #[test]
    fn a_large_undo_all_goes_in_parts_one_at_a_time() {
        let mut status = Vec::new();
        for at in 0..10_000 {
            status.extend_from_slice(format!(" M dir/file-{at:05}.txt\0").as_bytes());
            if at % 10 == 0 {
                status.extend_from_slice(format!("?? new/file-{at:05}.txt\0").as_bytes());
            }
        }
        let mut tab = Tab::new(&status);
        for _ in 0..20 {
            tab.settle();
        }
        assert_eq!(tab.undo.rows().len(), 11_000);
        tab.open_all();
        let mut most = 0;
        for _ in 0..4000 {
            tab.undo.sync(&mut tab.ws, None, tab.now);
            let mut frames = Vec::new();
            while let Some(request) = tab.ws.next_command() {
                frames.push(request);
            }
            most = most.max(tab.ws.pending_count());
            let data: usize = frames
                .iter()
                .filter_map(|request| match &request.operation {
                    Operation::DiscardChunk { data, .. } => Some(data.as_bytes().len()),
                    _ => None,
                })
                .sum();
            assert!(data <= DISCARD_PART_BYTES, "more than one part at a time");
            for request in frames {
                let answer = tab.answer(&request).unwrap();
                tab.ws.accept(reply(&request, answer)).unwrap();
            }
            tab.now += Duration::from_millis(100);
            if tab
                .undo
                .model()
                .dialog()
                .is_some_and(|dialog| dialog.can_confirm)
            {
                break;
            }
        }
        assert!(most <= 4, "requests in flight at once: {most}");
        assert!(tab.undo.model_mut().confirm_undo_all());
        for _ in 0..4000 {
            tab.turn();
            if !tab.undo.model().is_busy() {
                break;
            }
        }
        assert!(tab.undo.model().result().unwrap().is_complete());
        let written = tab.writes();
        assert_eq!(written[0].1.len(), 10_000);
        assert_eq!(written[1].1.len(), 1_000);
        for request in &tab.sent {
            if let Operation::DiscardChunk { data, .. } = &request.operation {
                assert!(data.as_bytes().len() <= DISCARD_PART_BYTES);
            }
        }
    }

    /// Scenario `A large remote Undo all does not delay the terminal`, the
    /// dialog: an Undo all of 40,000 rows is asked, recorded, sent and answered
    /// with the same work per frame as a small one, except for the few frames
    /// that make a request or take an answer. Work is counted in allocations of
    /// this thread, which a list built or cut again takes one by one.
    #[test]
    fn the_frames_of_a_large_undo_all_do_the_work_of_a_small_one() {
        use eframe::egui;
        use made_app::git_discard_view::DiscardIds;

        /// Allocations of a frame that looks at no list: far more than any
        /// takes, far fewer than rows.
        const LIGHT: usize = 1_000;
        const ROWS: usize = 40_000;

        struct Frames {
            syncs: Vec<usize>,
            answers: Vec<usize>,
            paints: Vec<usize>,
            shapes: Vec<usize>,
        }

        fn run(rows: usize) -> Frames {
            let mut status = Vec::new();
            for at in 0..rows {
                let letters = if at % 10 == 0 { "??" } else { " M" };
                status.extend_from_slice(format!("{letters} d/{at:05}\0").as_bytes());
            }
            let mut tab = Tab::new(&status);
            for _ in 0..40 {
                tab.settle();
                if !tab.undo.rows().is_empty() && tab.undo.rows()[0].offers_undo() {
                    break;
                }
            }
            assert_eq!(tab.undo.rows().len(), rows);
            tab.open_all();
            let ctx = egui::Context::default();
            made_app::theme::install(&ctx);
            let layout = made_app::theme::Layout::for_window(900.0, 600.0);
            let ids = DiscardIds::new(egui::Id::unique("git"));
            let size = egui::vec2(900.0, 600.0);
            let mut frames = Frames {
                syncs: Vec::new(),
                answers: Vec::new(),
                paints: Vec::new(),
                shapes: Vec::new(),
            };
            let mut time = 1.0;
            for _ in 0..8_000 {
                let (_, work) = allocations(|| {
                    tab.undo.sync(&mut tab.ws, None, tab.now);
                });
                frames.syncs.push(work);
                // One exchange per frame: the server is not this thread.
                let requests: Vec<_> = std::iter::from_fn(|| tab.ws.next_command()).collect();
                for request in requests {
                    if let Operation::GitRead { command } = request.operation {
                        tab.serve_git(&request, command);
                        continue;
                    }
                    let Some(answer) = tab.answer(&request) else {
                        continue;
                    };
                    let answer = reply(&request, answer);
                    let (_, work) = allocations(|| {
                        let _ = tab.ws.accept(answer);
                    });
                    frames.answers.push(work);
                }
                tab.now += Duration::from_millis(100);
                time += 0.1;
                let open = tab.undo.model().dialog_open();
                if open {
                    let raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                        time: Some(time),
                        ..Default::default()
                    };
                    let (mut output, work) = allocations(|| {
                        ctx.run_ui(raw, |ui| {
                            let body = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                            tab.undo.model_mut().dialog_ui(ui, body, &layout, &ids);
                        })
                    });
                    output.textures_delta.clear();
                    frames.paints.push(work);
                    frames.shapes.push(output.shapes.len());
                    if tab.undo.model().is_armed() {
                        assert!(tab.undo.model_mut().confirm_undo_all());
                    }
                } else if !tab.undo.model().is_busy() {
                    break;
                }
            }
            assert!(tab.undo.model().result().unwrap().is_complete());
            let written: usize = tab.writes().iter().map(|(_, names)| names.len()).sum();
            assert_eq!(written, rows);
            frames
        }

        let small = run(40);
        let large = run(ROWS);
        let heavy = |frames: &[usize]| frames.iter().filter(|work| **work > LIGHT).count();
        assert!(
            large.syncs.len() > 200,
            "the transfer took {} frames: nothing is proven",
            large.syncs.len()
        );
        // One for each request that is made or answer that is taken: the
        // recording, the check, and the restore and the deletion.
        assert!(heavy(&large.syncs) <= 6, "{:?}", heavy(&large.syncs));
        assert!(heavy(&large.answers) <= 4, "{:?}", heavy(&large.answers));
        assert!(large.answers.len() > 200);
        // The dialog is the same whatever it is about, but for its numbers.
        let most = |frames: &[usize]| frames.iter().copied().max().unwrap();
        assert!(large.paints.len() >= small.paints.len());
        assert!(
            most(&large.paints[2..]) <= most(&small.paints[2..]) + 100,
            "{} against {}",
            most(&large.paints[2..]),
            most(&small.paints[2..])
        );
        assert_eq!(most(&large.shapes), most(&small.shapes));
    }

    /// A part that is late, repeated, of another job or out of order is not
    /// taken, and its write is unknown, never done.
    #[test]
    fn foreign_late_and_disordered_parts_are_dropped() {
        let parts_of = |meddle: fn(u64, u32, Vec<u8>) -> Operation| {
            let mut tab = Tab::new(MIXED);
            tab.ask(Section::Untracked, b"new");
            tab.settle();
            assert!(tab.undo.model_mut().confirm());
            let mut bent = false;
            for _ in 0..60 {
                tab.undo.sync(&mut tab.ws, None, tab.now);
                while let Some(request) = tab.ws.next_command() {
                    if let Operation::GitRead { command } = request.operation {
                        tab.serve_git(&request, command);
                        continue;
                    }
                    let answer = match tab.answer(&request).unwrap() {
                        Operation::DiscardPart { job_id, part, data } => {
                            bent = true;
                            meddle(job_id, part, data.as_bytes().to_vec())
                        }
                        other => other,
                    };
                    let _ = tab.ws.accept(reply(&request, answer));
                }
                tab.now += Duration::from_millis(200);
            }
            assert!(bent);
            let reads = tab
                .server
                .log
                .iter()
                .rev()
                .take_while(|operation| !matches!(operation, Operation::DiscardStart { .. }))
                .filter(|operation| matches!(operation, Operation::DiscardRead { .. }))
                .count();
            assert_eq!(reads, 1, "a part that cannot be used ends the reading");
            tab.lines()
        };
        let unknown = [
            parts_of(|job_id, part, data| Operation::DiscardPart {
                job_id: job_id + 1,
                part,
                data: Chunk::new(data).unwrap(),
            }),
            parts_of(|job_id, part, data| Operation::DiscardPart {
                job_id,
                part: part + 1,
                data: Chunk::new(data).unwrap(),
            }),
            parts_of(|job_id, part, mut data| {
                data.pop();
                Operation::DiscardPart {
                    job_id,
                    part,
                    data: Chunk::new(data).unwrap(),
                }
            }),
            parts_of(|job_id, part, data| Operation::DiscardPart {
                job_id,
                part,
                data: Chunk::new(vec![b' '; data.len()]).unwrap(),
            }),
            parts_of(|_, _, _| Operation::Ack),
        ];
        for lines in unknown {
            assert!(lines.contains("Untracked: 1 unknown"), "{lines}");
        }
    }

    /// An answer that names other paths than were asked is none.
    #[test]
    fn an_answer_of_another_request_is_not_applied() {
        let mut tab = Tab::new(b"?? a\0?? b\0");
        tab.server.answer = Box::new(|verb, items| {
            if verb == DiscardVerb::Delete {
                let mut other = items.clone();
                other.0[0].path = git_path(b"b");
                return done(verb, &other);
            }
            done(verb, items)
        });
        tab.undo(Section::Untracked, b"a");
        assert!(tab.lines().contains("unknown"), "{}", tab.lines());
        assert!(!tab.undo.model().result().unwrap().is_complete());
    }

    /// Nothing that answers an earlier root, connection or tab is applied.
    #[test]
    fn a_reply_of_another_root_epoch_or_tab_is_never_applied() {
        let mut tab = Tab::new(b"?? a\0");
        let mut other = Tab::new(b"?? a\0");
        tab.server.held = vec![DiscardVerb::Delete];
        tab.ask(Section::Untracked, b"a");
        tab.settle();
        assert!(tab.undo.model_mut().confirm());
        tab.until_running(DiscardVerb::Delete);
        // Hold the next status and answer it late.
        let mut status = None;
        for _ in 0..40 {
            tab.undo.sync(&mut tab.ws, None, tab.now);
            while let Some(request) = tab.ws.next_command() {
                if matches!(request.operation, Operation::DiscardStatus { .. }) {
                    status = Some(request);
                }
            }
            tab.now += Duration::from_millis(200);
            if status.is_some() {
                break;
            }
        }
        let status = status.expect("a status");
        let Operation::DiscardStatus { job_id } = status.operation else {
            unreachable!()
        };
        let finished = Operation::DiscardState {
            job_id,
            state: DiscardJobState::Finished { parts: 1, total: 2 },
        };
        assert!(
            other.ws.accept(reply(&status, finished.clone())).is_err(),
            "another tab"
        );
        tab.drop_connection();
        tab.reconnect();
        assert!(
            tab.ws.accept(reply(&status, finished.clone())).is_err(),
            "another connection"
        );
        let mut disguised = reply(&status, finished);
        disguised.identity.epoch = tab.ws.identity().epoch;
        let _ = tab.ws.accept(disguised);
        tab.turns(3);
        assert!(tab.lines().contains("unknown"), "{}", tab.lines());
        assert!(!tab.undo.model().is_busy());
        other.settle();
        assert!(other.writes().is_empty());
    }

    /// Scenario `Write gate after a root change` over SSH.
    #[test]
    fn a_write_that_outlives_a_root_change_keeps_the_gate_and_is_not_applied() {
        let mut tab = Tab::new(MIXED);
        tab.server.held = vec![DiscardVerb::Restore];
        tab.undo_all();
        tab.until_running(DiscardVerb::Restore);
        tab.select("/project/sub");
        tab.server.status = b" M sub/x\0?? sub/y\0".to_vec();
        tab.settle();
        assert_eq!(tab.ws.root(), &path("/project/sub"));
        assert!(
            !tab.undo.model().is_busy(),
            "the old run is not this root's"
        );
        assert!(tab.undo.model().result().is_none());
        assert!(tab.ws.writes_elsewhere(), "the write still runs");
        let row = tab
            .undo
            .rows()
            .iter()
            .find(|row| row.section == Section::Untracked)
            .unwrap()
            .clone();
        assert!(!tab.undo.model_mut().ask(&row));
        assert_eq!(
            tab.ws
                .start_branch_write(BranchWrite::Create { name: "x".into() }),
            Err(ActionError::Busy)
        );
        assert_eq!(tab.writes().len(), 1, "no later step was started");
        tab.server.finish();
        tab.settle();
        assert!(!tab.ws.writes_elsewhere());
        assert!(tab.undo.model().result().is_none());
        assert!(tab.undo.model_mut().ask(&row));
        tab.settle();
        assert_eq!(tab.writes().len(), 1, "the old run is over for good");
    }

    /// Scenario `Held confirmed step of another repository` over SSH: the step
    /// waits behind another request, and the tab shows another root, or another
    /// repository, by the time it could be sent.
    #[test]
    fn a_held_confirmed_step_is_dropped_when_the_tab_shows_another_place() {
        for other_root in [true, false] {
            let mut tab = Tab::new(b"M  a\0 M b\0");
            tab.ask(Section::Staged, b"a");
            tab.settle();
            // A lookup is being sent: the write waits for it.
            tab.server.status = b"M  a\0 M b\0 M c\0".to_vec();
            tab.ws.refresh_git().unwrap();
            tab.server.meddle = Box::new(|operation| {
                matches!(operation, Operation::DiscardChunk { .. }).then_some(None)
            });
            tab.turns(2);
            assert!(tab.undo.model_mut().confirm());
            tab.turn();
            assert!(tab.undo.model().is_busy());
            if other_root {
                tab.select("/project/sub");
            } else {
                tab.server.toplevel = path("/");
                tab.ws.refresh_git().unwrap();
            }
            tab.server.meddle = Box::new(|_| None);
            tab.settle();
            let _ = tab.ws.expire(tab.now + RPC_BOUND * 2);
            tab.settle();
            assert!(tab.writes().is_empty(), "written in another place");
            assert!(!tab.undo.model().is_busy());
            if !other_root {
                assert!(tab.lines().contains(OTHER_PLACE), "{}", tab.lines());
            }
        }

        // A later step of an Undo all, taken after the repository changed.
        let mut tab = Tab::new(b"M  a\0 M b\0");
        tab.server.held = vec![DiscardVerb::Restore];
        tab.undo_all();
        tab.until_running(DiscardVerb::Restore);
        tab.server.toplevel = path("/");
        tab.server.status = b"M  project/a\0".to_vec();
        tab.ws.refresh_git().unwrap();
        tab.turns(3);
        tab.server.finish();
        tab.settle();
        let lines = tab.lines();
        assert!(lines.contains(OTHER_PLACE), "{lines}");
        assert!(lines.contains("Staged Changes: not attempted"), "{lines}");
        assert_eq!(tab.writes().len(), 1);
    }

    /// Scenario `Held confirmed step of another repository` over SSH, with a
    /// branch write: it starts on the server between two steps of an Undo all,
    /// the root moves while the next step waits, and the branch write ends.
    #[test]
    fn a_step_behind_a_branch_write_is_dropped_when_the_root_moves() {
        // The next step was refused for the branch write, or is still on its
        // way when the root moves.
        for refused in [true, false] {
            let mut tab = Tab::new(MIXED);
            tab.server.held = vec![DiscardVerb::Restore];
            tab.undo_all();
            tab.until_running(DiscardVerb::Restore);
            if !refused {
                tab.server.meddle = Box::new(|operation| {
                    matches!(operation, Operation::DiscardChunk { .. }).then_some(None)
                });
            }
            tab.server.finish();
            tab.server.running = Some(RunningWrite {
                write_id: 9,
                kind: WriteKind::Branch,
            });
            let begun = |tab: &Tab| {
                tab.server.log.iter().any(|operation| {
                    matches!(
                        operation,
                        Operation::DiscardBegin {
                            verb: DiscardVerb::Unstage,
                            ..
                        }
                    )
                })
            };
            for _ in 0..50 {
                if begun(&tab) && (!refused || !tab.undo.model().is_busy()) {
                    break;
                }
                tab.turn();
            }
            assert!(begun(&tab), "the next step was not on its way");
            assert_eq!(tab.undo.model().is_busy(), !refused, "control");
            let sent = tab.sent.len();
            tab.select("/project/sub");
            tab.server.status = b"M  sub/x\0?? sub/y\0".to_vec();
            tab.server.meddle = Box::new(|_| None);
            tab.settle();
            assert_eq!(tab.ws.root(), &path("/project/sub"));
            assert!(!tab.undo.model().is_busy());
            let at = RemotePath::new("/project/sub/y").unwrap();
            let row = tab
                .undo
                .rows()
                .iter()
                .find(|row| row.is_server_row(Section::Untracked.title(), &at))
                .unwrap()
                .clone();
            if refused {
                assert!(tab.ws.writes_elsewhere(), "the branch write still runs");
                assert!(!tab.undo.model_mut().ask(&row));
            }
            tab.server.running = None;
            tab.settle();
            assert!(!tab.ws.writes_elsewhere());
            assert_eq!(
                tab.writes().len(),
                1,
                "only the restore of the old root was written"
            );
            assert!(
                !tab.sent[sent..].iter().any(|request| matches!(
                    &request.operation,
                    Operation::DiscardBegin { verb, .. } if verb.write().is_some()
                )),
                "the dropped step was sent again"
            );
            assert!(tab.undo.model_mut().ask(&row), "the controls are back");
            assert!(tab
                .ws
                .start_branch_write(BranchWrite::Create { name: "x".into() })
                .is_ok());
        }
    }

    /// A branch write and a discard exclude each other, as locally.
    #[test]
    fn a_branch_write_and_a_discard_exclude_each_other() {
        let mut tab = Tab::new(MIXED);
        tab.ws
            .start_branch_write(BranchWrite::Create { name: "x".into() })
            .unwrap();
        tab.turns(2);
        let row = tab.row(Section::Staged, b"staged");
        assert!(!tab.undo.model_mut().ask(&row));
        let place = tab.ws.discard_place().unwrap();
        let items = DiscardItems(vec![DiscardItem {
            letter: Some('M'),
            ..DiscardItem::path(git_path(b"staged"))
        }]);
        assert_eq!(
            tab.ws.start_discard(DiscardVerb::Unstage, items, place),
            Err(ActionError::Busy)
        );

        let mut tab = Tab::new(MIXED);
        tab.server.held = vec![DiscardVerb::Unstage];
        tab.ask(Section::Staged, b"staged");
        tab.settle();
        assert!(tab.undo.model_mut().confirm());
        // Already while its request is on its way.
        tab.turn();
        assert_eq!(
            tab.ws
                .start_branch_write(BranchWrite::Create { name: "x".into() }),
            Err(ActionError::Busy)
        );
        tab.until_running(DiscardVerb::Unstage);
        assert_eq!(
            tab.ws
                .start_branch_write(BranchWrite::Create { name: "x".into() }),
            Err(ActionError::Busy)
        );
        tab.server.finish();
        tab.settle();
        assert!(tab
            .ws
            .start_branch_write(BranchWrite::Create { name: "x".into() })
            .is_ok());

        // A branch write whose connection is lost may still run after it.
        let mut tab = Tab::new(MIXED);
        tab.ws
            .start_branch_write(BranchWrite::Create { name: "x".into() })
            .unwrap();
        tab.turn();
        tab.drop_connection();
        tab.ws.clear_branch_write();
        tab.server.running = Some(RunningWrite {
            write_id: 9,
            kind: WriteKind::Branch,
        });
        tab.reconnect();
        assert!(tab.ws.writes_elsewhere(), "until the server said otherwise");
        tab.settle();
        let row = tab.row(Section::Staged, b"staged");
        assert!(!tab.undo.model_mut().ask(&row));
        tab.server.running = None;
        tab.settle();
        assert!(tab.undo.model_mut().ask(&row));
    }

    /// Another write of the server was first: nothing was started, and the gate
    /// is kept until it ends.
    #[test]
    fn a_write_the_server_has_no_slot_for_is_not_started_and_keeps_the_gate() {
        let mut tab = Tab::new(MIXED);
        tab.ask(Section::Staged, b"staged");
        tab.settle();
        tab.server.running = Some(RunningWrite {
            write_id: 9,
            kind: WriteKind::Branch,
        });
        assert!(tab.undo.model_mut().confirm());
        tab.settle();
        let lines = tab.lines();
        assert!(lines.contains(BUSY_MESSAGE), "{lines}");
        assert!(lines.contains("not attempted"), "{lines}");
        assert!(tab.writes().is_empty());
        assert!(tab.ws.writes_elsewhere());
        tab.server.running = None;
        tab.settle();
        assert!(!tab.ws.writes_elsewhere());
    }

    /// The restore refusal and the submodules are shown as locally.
    #[test]
    fn the_refusal_and_the_submodules_of_the_server_are_shown_as_locally() {
        let mut tab = Tab::new(b" M sub\0 M a\0M  sub\0");
        tab.server.answer = Box::new(|verb, items| match verb {
            DiscardVerb::Check => DiscardAnswer::Refused(DiscardRefusal::FileFilters),
            DiscardVerb::Submodules => DiscardAnswer::Submodules {
                paths: vec![git_path(b"sub")],
            },
            _ => done(verb, items),
        });
        // As for a tab that opens now.
        tab.drop_connection();
        tab.reconnect();
        tab.server.held = vec![DiscardVerb::Submodules];
        tab.until_running(DiscardVerb::Submodules);
        assert!(
            !tab.row(Section::Changes, b"a").offers_undo(),
            "any may be a submodule until the server said which are"
        );
        let rows = tab.undo.rows().to_vec();
        assert!(
            !tab.undo.model_mut().open_undo_all(&rows),
            "an Undo all now would leave them out"
        );
        assert!(tab.row(Section::Staged, b"sub").offers_undo());
        tab.server.finish();
        tab.settle();
        assert!(tab.row(Section::Changes, b"a").offers_undo());
        assert!(!tab.row(Section::Changes, b"sub").offers_undo());
        assert!(tab.row(Section::Staged, b"sub").offers_undo());
        let asked = |tab: &Tab| {
            tab.server
                .requests
                .iter()
                .filter(|(verb, _)| *verb == DiscardVerb::Submodules)
                .map(|(_, items)| items.0.len())
                .collect::<Vec<_>>()
        };
        let before = asked(&tab).len();
        // The same changes again: only what may have changed is asked about.
        tab.server.status = b" M sub\0 M a\0 M b\0M  sub\0".to_vec();
        tab.ws.refresh_git().unwrap();
        tab.settle();
        assert_eq!(asked(&tab)[before..], [2], "the submodule and the new row");
        assert!(tab.row(Section::Changes, b"b").offers_undo());

        tab.open_all();
        tab.settle();
        let dialog = tab.undo.model().dialog().unwrap();
        assert_eq!(
            dialog.refusal.as_deref(),
            Some(DISCARD_FILE_FILTERS_MESSAGE)
        );
        assert!(dialog.cancel_only && !dialog.can_confirm);
        assert!(!tab.undo.model_mut().confirm_undo_all());
        tab.undo.model_mut().cancel_undo_all();

        // A lookup that fails says nothing: nothing is offered.
        let mut tab = Tab::attached(b" M a\0", false);
        tab.server.answer = Box::new(|verb, items| match verb {
            DiscardVerb::Submodules => DiscardAnswer::Refused(DiscardRefusal::Refused {
                message: "no".into(),
            }),
            _ => done(verb, items),
        });
        tab.ws.set_features(all(true));
        tab.ws.refresh_git().unwrap();
        tab.settle();
        assert!(!tab.row(Section::Changes, b"a").offers_undo());
        // Until it can say.
        tab.server.answer = Box::new(done);
        tab.settle();
        assert!(tab.row(Section::Changes, b"a").offers_undo());
    }

    /// Scenario `Skipped restore keeps its staged change` on an SSH host.
    #[test]
    fn a_path_whose_restore_was_skipped_keeps_its_staged_change() {
        let mut tab = Tab::new(b"MM a\0MM b\0RM new\0old\0");
        tab.server.answer = Box::new(|verb, items| {
            if verb != DiscardVerb::Restore {
                return done(verb, items);
            }
            DiscardAnswer::Written {
                results: items
                    .0
                    .iter()
                    .map(|item| PathAnswer {
                        path: item.path.clone(),
                        result: if item.path.as_bytes() == b"b" {
                            OutcomeWire::Done
                        } else {
                            OutcomeWire::Skipped(SkipWire::MissingContent)
                        },
                    })
                    .collect(),
                message: None,
            }
        });
        tab.undo_all();
        tab.settle();
        assert_eq!(tab.writes()[1], (DiscardVerb::Unstage, vec![b"b".to_vec()]));
        let lines = tab.lines();
        assert!(lines.contains("Changes: 1 done, 2 skipped"), "{lines}");
        assert!(
            lines.contains("Staged Changes: 1 done, 2 skipped"),
            "{lines}"
        );
        assert!(
            lines.contains("Its unstage was skipped because its restore was skipped."),
            "{lines}"
        );
    }

    /// What a write answers is told per row and per section, as locally.
    #[test]
    fn the_outcomes_of_the_server_are_told_as_locally() {
        let refuse = |refusal: DiscardRefusal, verb: DiscardVerb| {
            let mut tab = Tab::new(MIXED);
            tab.server.answer = Box::new(move |of, items| {
                if of == verb {
                    DiscardAnswer::Refused(refusal.clone())
                } else {
                    done(of, items)
                }
            });
            tab.undo_all();
            tab.settle();
            assert!(!tab.undo.model().is_busy());
            (tab.lines(), tab.writes().len())
        };
        let (lines, writes) = refuse(DiscardRefusal::FileFilters, DiscardVerb::Restore);
        assert!(lines.contains(DISCARD_FILE_FILTERS_MESSAGE), "{lines}");
        assert!(lines.contains("Changes: 2 not done"), "{lines}");
        assert!(lines.contains("Untracked: not attempted"), "{lines}");
        assert_eq!(writes, 1);
        let (lines, _) = refuse(
            DiscardRefusal::Invalid {
                reason: "another repository".into(),
            },
            DiscardVerb::Delete,
        );
        assert!(lines.contains("Untracked: 1 not done"), "{lines}");
        assert!(lines.contains("another repository"), "{lines}");
        let (lines, _) = refuse(
            DiscardRefusal::Unknown {
                reason: "it failed".into(),
            },
            DiscardVerb::Delete,
        );
        assert!(lines.contains("Untracked: 1 unknown"), "{lines}");

        let mut tab = Tab::new(b"?? a\0?? b\0?? c\0?? d\0");
        tab.server.answer = Box::new(|verb, items| {
            if verb != DiscardVerb::Delete {
                return done(verb, items);
            }
            let outcomes = [
                DeletedWire::Deleted,
                DeletedWire::Skipped(SkipWire::ChangedSinceAsked),
                DeletedWire::Failed(FileFailure::PermissionDenied),
                DeletedWire::NotAttempted,
            ];
            DiscardAnswer::Deleted {
                results: items
                    .0
                    .iter()
                    .zip(outcomes)
                    .map(|(item, result)| PathAnswer {
                        path: item.path.clone(),
                        result,
                    })
                    .collect(),
            }
        });
        tab.undo_all();
        tab.settle();
        let lines = tab.lines();
        assert!(
            lines.contains("Untracked: 1 done, 1 skipped, 1 not done, 1 not attempted"),
            "{lines}"
        );
        assert!(lines.contains("Not deleted:"), "{lines}");
    }

    /// A git message of a hostile server is bounded and free of controls.
    #[test]
    fn the_message_of_the_server_is_shown_sanitized() {
        let mut tab = Tab::new(MIXED);
        tab.server.answer = Box::new(|verb, items| match done(verb, items) {
            DiscardAnswer::Written { results, .. } => DiscardAnswer::Written {
                results,
                message: Some(format!("war\u{1b}[2Jning\u{202e} {}", "x".repeat(3000))),
            },
            other => other,
        });
        tab.undo(Section::Changes, b"changed");
        let shown = tab.undo.model().surface(&|_| true);
        let text = &shown.rows[0].1;
        assert!(text.contains("ning"), "{text}");
        assert!(!text.contains('\u{1b}') && !text.contains('\u{202e}'));
        assert!(text.chars().count() < 700, "{}", text.len());
    }

    /// Rows of a server are told apart by their exact bytes through the whole
    /// client, whatever this machine makes of a backslash or of other bytes.
    #[test]
    fn names_are_carried_byte_for_byte_from_the_status_to_the_write_and_back() {
        let mut tab = Tab::new(b" M a/b\0 M a\\b\0?? n\xfe\0?? n\xff\0?? N\xff\0");
        assert_eq!(tab.undo.rows().len(), 5);
        for (section, name) in [
            (Section::Changes, &b"a\\b"[..]),
            (Section::Changes, b"a/b"),
            (Section::Untracked, b"n\xff"),
            (Section::Untracked, b"n\xfe"),
            (Section::Untracked, b"N\xff"),
        ] {
            tab.ask(section, name);
            tab.settle();
            let (verb, items) = tab.server.requests.last().unwrap().clone();
            assert_eq!(verb, DiscardVerb::Record);
            assert_eq!(items.0.len(), 1);
            assert_eq!(items.0[0].path, git_path(name));
            assert!(tab.undo.model_mut().confirm());
            tab.settle();
            let (_, items) = tab.server.requests.last().unwrap().clone();
            assert_eq!(items.0[0].path, git_path(name));
            assert_eq!(items.0[0].record, Some(record_of(&git_path(name))));
        }
        tab.undo_all();
        tab.settle();
        let written = tab.writes();
        assert_eq!(
            written[written.len() - 2].1,
            [b"a/b".to_vec(), b"a\\b".to_vec()]
        );
        assert_eq!(
            written[written.len() - 1].1,
            [b"N\xff".to_vec(), b"n\xfe".to_vec(), b"n\xff".to_vec()]
        );
        // The file open with unsaved edits is the one with those bytes.
        for (open, marked) in [(&b"/project/a\\b"[..], true), (b"/project/a/b", false)] {
            tab.unsaved = Some(RemotePath::new(open).unwrap());
            tab.turn();
            tab.ask(Section::Changes, b"a\\b");
            assert_eq!(tab.undo.model().inline().unwrap().unsaved, marked);
            tab.undo.model_mut().cancel();
        }
    }

    /// A tab that shows a folder of the repository names paths by the top
    /// level, and one at the root of the filesystem too.
    #[test]
    fn paths_are_relative_to_the_top_level_the_server_reports() {
        let mut tab = Tab::new(b" M inside\0");
        tab.server.toplevel = path("/");
        tab.server.status = b" M project/inside\0 M other\0".to_vec();
        tab.ws.refresh_git().unwrap();
        tab.settle();
        assert_eq!(tab.undo.rows().len(), 1, "only what lies in the root");
        tab.undo(Section::Changes, b"inside");
        assert_eq!(
            tab.writes(),
            [(DiscardVerb::Restore, vec![b"project/inside".to_vec()])]
        );
        let begin = tab
            .server
            .log
            .iter()
            .rev()
            .find_map(|operation| match operation {
                Operation::DiscardBegin { root, toplevel, .. } => Some((root, toplevel)),
                _ => None,
            })
            .unwrap();
        assert_eq!(begin, (&path("/project"), &path("/")));
    }

    /// A request beyond a bound is refused before anything is sent.
    #[test]
    fn a_request_beyond_a_bound_is_not_sent() {
        let mut tab = Tab::new(MIXED);
        tab.settle();
        let sent = tab.sent.len();
        let place = tab.ws.discard_place().unwrap();
        let many = DiscardItems(
            (0..=made_remote::protocol::MAX_DISCARD_PATHS)
                .map(|at| DiscardItem::path(git_path(format!("f{at}").as_bytes())))
                .collect(),
        );
        assert!(matches!(
            tab.ws.start_discard(DiscardVerb::Record, many, place),
            Err(ActionError::Rejected(_))
        ));
        tab.settle();
        assert_eq!(tab.sent.len(), sent);
        // Nor is one for another root than the tab's.
        let elsewhere = DiscardPlace {
            root: path("/project/sub"),
            toplevel: path("/project"),
        };
        assert!(tab
            .ws
            .start_discard(DiscardVerb::Check, DiscardItems::default(), elsewhere)
            .is_err());
    }

    /// Closing the tab starts no later step.
    #[test]
    fn a_closing_tab_starts_no_later_step() {
        let mut tab = Tab::new(MIXED);
        tab.server.held = vec![DiscardVerb::Restore];
        tab.undo_all();
        tab.until_running(DiscardVerb::Restore);
        tab.ws.begin_close().unwrap();
        tab.server.finish();
        tab.undo.sync(&mut tab.ws, None, tab.now);
        let mut closes = 0;
        while let Some(request) = tab.ws.next_command() {
            assert!(
                matches!(
                    request.operation,
                    Operation::Close | Operation::Cancel { .. }
                ),
                "{:?}",
                request.operation
            );
            closes += usize::from(matches!(request.operation, Operation::Close));
        }
        assert_eq!(closes, 1);
        assert_eq!(tab.writes().len(), 1);
    }

    /// Undo is painted for the row it belongs to, or not at all: a view that
    /// changed since Undo last saw it never gives a row the Undo of another.
    #[test]
    fn a_row_that_changed_places_never_gets_the_undo_of_another() {
        use eframe::egui;
        use made_app::explorer_view::{
            remote_explorer_ui_with, RemoteExplorerCache, RemoteExplorerExtras,
            RemoteExplorerOptions,
        };
        use made_app::git_discard_view::DiscardIds;
        let mut tab = Tab::new(b" M a\0 M b\0");
        tab.ws.set_mode(ExplorerMode::Git);
        let scope = egui::Id::unique("git");
        let ids = DiscardIds::new(scope);
        let refs = [b"a", b"b"].map(|name| tab.row(Section::Changes, name).row_ref());
        let ctx = egui::Context::default();
        made_app::theme::install(&ctx);
        let layout = made_app::theme::Layout::for_window(900.0, 600.0);
        let mut cache = RemoteExplorerCache::default();
        let mut time = 1.0;
        let mut paint = |tab: &mut Tab, events: Vec<egui::Event>| {
            time += 0.1;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420.0, 600.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                remote_explorer_ui_with(
                    ui,
                    &path("/project"),
                    tab.ws.projection(),
                    &layout,
                    RemoteExplorerOptions {
                        scope,
                        native_backdrop: false,
                        allow_root_retry: true,
                    },
                    &mut cache,
                    RemoteExplorerExtras {
                        discards: Some(&mut tab.undo),
                        ..Default::default()
                    },
                );
            });
            output.textures_delta.clear();
        };
        let first_row = || {
            ctx.read_response(scope.with((Section::Changes.title(), 0_usize)))
                .unwrap()
                .rect
                .center()
        };
        paint(&mut tab, vec![]);
        let at = first_row();
        paint(&mut tab, vec![egui::Event::PointerMoved(at)]);
        paint(&mut tab, vec![]);
        assert!(ctx.read_response(ids.undo(&refs[0])).is_some(), "control");

        // The view lists only `b` now, in the place of `a`.
        tab.server.status = b" M b\0".to_vec();
        tab.ws.refresh_git().unwrap();
        while let Some(request) = tab.ws.next_command() {
            if let Operation::GitRead { command } = request.operation {
                tab.serve_git(&request, command);
            }
        }
        paint(&mut tab, vec![]);
        paint(&mut tab, vec![egui::Event::PointerMoved(at)]);
        paint(&mut tab, vec![]);
        for row in &refs {
            assert!(
                ctx.read_response(ids.undo(row)).is_none(),
                "Undo of a row that is not there, or not known"
            );
        }
        tab.settle();
        paint(&mut tab, vec![]);
        paint(&mut tab, vec![]);
        assert!(
            ctx.read_response(ids.undo(&refs[1])).is_some(),
            "of its own"
        );
        assert!(ctx.read_response(ids.undo(&refs[0])).is_none());
    }

    /// Nothing of this machine can be touched by the client of a remote Undo:
    /// it has no files, no processes, no paths and no trash to ask.
    #[test]
    fn the_client_of_a_remote_undo_has_no_host_access() {
        let source = include_str!("../src/remote_discard.rs");
        for forbidden in ["std::fs", "std::process", "std::path", "GitRunner", "trash"] {
            assert!(!source.contains(forbidden), "{forbidden}");
        }
        let support = include_str!("../src/discard_support.rs");
        let remote = support
            .split_once("// --- an SSH tab ---")
            .expect("the part of an SSH tab")
            .1;
        for forbidden in [
            "std::fs",
            "GitRunner",
            "SupportOps",
            "Remover",
            "TrashProbe",
            "PathBuf",
            "Path::new",
            "thread::",
        ] {
            assert!(!remote.contains(forbidden), "{forbidden}");
        }
        // And a question about a server's row asks nothing local.
        let mut tab = Tab::new(MIXED);
        tab.ask(Section::Untracked, b"new");
        assert!(tab.undo.model_mut().take_effect().is_none());
        tab.undo.model_mut().cancel();
        tab.open_all();
        assert!(tab.undo.model_mut().take_effect().is_none());
        tab.settle();
        assert!(tab.undo.model_mut().confirm_undo_all());
        assert!(tab.undo.model_mut().next_step().is_none());
        assert!(tab.undo.model_mut().take_effect().is_none());
    }
}

// ── Undo over SSH against the real server side ───────────────────────────────

/// The client of a remote Undo driven against a real supervisor, its real git
/// and a real working tree, over a loopback socket in place of SSH.
#[cfg(unix)]
mod discard_on_a_server {
    use super::*;
    use made_app::discard_support::RemoteDiscards;
    use made_app::git_discard_view::Section;
    use made_app::remote_discard::{LOST_UNKNOWN, OTHER_PLACE};
    use made_remote::git::{GitLimits, GitRunner};
    use made_remote::git_branch::BranchWrite;
    use made_remote::protocol::LaunchTarget;
    use made_remote::supervisor::{
        capability_bytes, read_envelope, write_envelope, ChildLaunch, Endpoint, Supervisor,
    };
    use std::ffi::OsString;
    use std::fs;
    use std::io::Write;
    use std::net::{Shutdown, TcpStream};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::mpsc::{self, Receiver};
    use std::thread;
    use std::time::{Duration, Instant};

    /// Request ids of the workspace start above those of the attachment.
    const OFFSET: u64 = 1000;

    fn run(directory: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args([
                "-c",
                "user.name=Made Test",
                "-c",
                "user.email=made@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn status(directory: &Path) -> Vec<String> {
        let mut lines: Vec<String> = run(
            directory,
            &["status", "--porcelain", "-z", "--untracked-files=all"],
        )
        .split_terminator('\0')
        .map(str::to_owned)
        .collect();
        lines.sort();
        lines
    }

    pub(super) fn write(directory: &Path, file: &str, content: &str) {
        let path = directory.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn read(directory: &Path, file: &str) -> String {
        fs::read_to_string(directory.join(file)).unwrap()
    }

    pub(super) fn wire(path: &Path) -> RemotePath {
        RemotePath::new(path.as_os_str().as_encoded_bytes()).unwrap()
    }

    /// A repository with `files` committed, whose hooks leave a marker behind.
    fn repository(directory: &Path, files: &[&str]) -> PathBuf {
        fs::create_dir_all(directory).unwrap();
        run(directory, &["init", "-q", "-b", "main"]);
        for file in files {
            write(directory, file, &format!("{file}\n"));
        }
        run(directory, &["add", "-A"]);
        run(directory, &["commit", "-q", "--allow-empty", "-m", "first"]);
        let marker = directory.parent().unwrap().join("hook-ran");
        for hook in ["post-checkout", "post-index-change", "pre-commit"] {
            let file = directory.join(".git/hooks").join(hook);
            fs::write(&file, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        marker
    }

    pub(super) struct Tab {
        pub(super) ws: RemoteWorkspace,
        undo: RemoteDiscards,
        stream: TcpStream,
        frames: Receiver<WireEnvelope>,
        endpoint: Endpoint,
        identity: Identity,
        pub(super) root: PathBuf,
        /// What the server answered, until a test takes it.
        pub(super) results: Vec<RemoteResult>,
        /// Every request that went out.
        pub(super) sent: Vec<Operation>,
        /// The server said that something writes.
        told_running: bool,
        /// Anything the client asked to be written, in order.
        verbs: Vec<made_remote::protocol::DiscardVerb>,
        supervisor: Option<thread::JoinHandle<Result<(), ErrorCode>>>,
        _temp: tempfile::TempDir,
    }

    fn connect(
        endpoint: &Endpoint,
        identity: &Identity,
        first: Operation,
    ) -> (TcpStream, Receiver<WireEnvelope>) {
        let mut stream = TcpStream::connect(endpoint.addr).unwrap();
        stream.set_nodelay(true).unwrap();
        stream
            .write_all(&capability_bytes(identity).unwrap())
            .unwrap();
        stream.write_all(&identity.authority.0).unwrap();
        stream.write_all(&identity.epoch.to_be_bytes()).unwrap();
        write_envelope(&mut stream, &WireEnvelope::new(identity.clone(), 1, first)).unwrap();
        let mut reader = stream.try_clone().unwrap();
        let (sender, frames) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(frame) = read_envelope(&mut reader) {
                if sender.send(frame).is_err() {
                    break;
                }
            }
        });
        (stream, frames)
    }

    impl Tab {
        fn open(
            prepare: impl FnOnce(&Path),
            tune: impl FnOnce(&Path, Supervisor) -> Supervisor,
        ) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let base = fs::canonicalize(temp.path()).unwrap();
            let root = base.join("work");
            fs::create_dir_all(&root).unwrap();
            prepare(&root);
            let runtime = base.join("remote/runtime/sha256-0123456789abcdef");
            made_platform::ensure_private_directory(&runtime).unwrap();
            let identity = Identity {
                authority: AuthorityId([1; 16]),
                tab: TabCapability::random().unwrap(),
                epoch: 1,
                generation: 1,
            };
            let open = Operation::Open {
                resume: None,
                directory: wire(&root),
                target: LaunchTarget::Shell,
                rows: 24,
                cols: 80,
                chat: false,
            };
            let supervisor = Supervisor::create(
                &WireEnvelope::new(identity.clone(), 1, open.clone()),
                runtime.clone(),
                &base,
                &std::env::current_exe().unwrap(),
                ChildLaunch {
                    program: "/bin/sh".into(),
                    args: vec![],
                    cwd: root.clone(),
                    env: [
                        ("HOME", base.as_os_str()),
                        ("PATH", "/usr/bin:/bin".as_ref()),
                    ]
                    .map(|(name, value)| (OsString::from(name), value.to_owned()))
                    .to_vec(),
                },
                None,
            )
            .unwrap();
            let supervisor = tune(&base, supervisor);
            let supervisor = thread::spawn(move || supervisor.run());
            let limit = Instant::now() + Duration::from_secs(15);
            let endpoint: Endpoint = loop {
                assert!(Instant::now() < limit, "no endpoint");
                if let Ok(bytes) = fs::read(runtime.join("endpoint.json")) {
                    break serde_json::from_slice(&bytes).unwrap();
                }
                thread::sleep(Duration::from_millis(20));
            };
            let (stream, frames) = connect(&endpoint, &identity, open);
            let ws = RemoteWorkspace::new(identity.clone(), wire(&root)).unwrap();
            let mut tab = Self {
                ws,
                undo: RemoteDiscards::default(),
                stream,
                frames,
                endpoint,
                identity,
                root,
                results: Vec::new(),
                sent: Vec::new(),
                told_running: false,
                verbs: Vec::new(),
                supervisor: Some(supervisor),
                _temp: temp,
            };
            tab.attached();
            tab
        }

        pub(super) fn plain(prepare: impl FnOnce(&Path)) -> Self {
            Self::open(prepare, |_, supervisor| supervisor)
        }

        fn attached(&mut self) {
            let limit = Instant::now() + Duration::from_secs(15);
            loop {
                let frame = self
                    .frames
                    .recv_timeout(limit.saturating_duration_since(Instant::now()))
                    .expect("attached");
                if matches!(frame.operation, Operation::Attached) {
                    break;
                }
            }
            self.ws.set_features(RemoteFeatures {
                editing: true,
                media: true,
                file_ops: true,
                git_diff: true,
                git_branches: true,
                git_branch_delete: true,
                git_discard: true,
                git_history: true,
                document_image: true,
                link_resolve: true,
                outside_read: true,
                sync: false,
                git_worktrees: true,
            });
            if !self.ws.resnapshot_pending() {
                self.ws.begin_resnapshot().unwrap();
            }
            self.until("the resnapshot", |tab| {
                !tab.ws.resnapshot_pending() && tab.ws.projection().git_view.is_some()
            });
        }

        /// One tick: what the tab sends goes out, what came is applied.
        pub(super) fn turn(&mut self) {
            let now = Instant::now();
            while let Ok(frame) = self.frames.try_recv() {
                if frame.request_id <= OFFSET {
                    continue;
                }
                let mut frame = frame;
                frame.request_id -= OFFSET;
                let told = matches!(
                    frame.operation,
                    Operation::WriteRunning { running: Some(_) }
                );
                let accepted = self.ws.accept(frame);
                self.told_running |= accepted.is_ok() && told;
                self.results.extend(accepted.ok().flatten());
            }
            self.undo.sync(&mut self.ws, None, now);
            while let Some(request) = self.ws.next_command() {
                if let Operation::DiscardBegin { verb, .. } = &request.operation {
                    if verb.write().is_some() {
                        self.verbs.push(*verb);
                    }
                }
                self.sent.push(request.operation.clone());
                let mut request = request;
                request.request_id += OFFSET;
                write_envelope(&mut self.stream, &request).unwrap();
            }
            let _ = self.ws.expire(now);
            self.ws.poll_branch_write(now);
            let _ = self.ws.reconcile();
            thread::sleep(Duration::from_millis(5));
        }

        pub(super) fn until(&mut self, what: &str, mut condition: impl FnMut(&mut Self) -> bool) {
            let limit = Instant::now() + Duration::from_secs(120);
            while !condition(self) {
                assert!(
                    Instant::now() < limit,
                    "timed out: {what}: {:?}",
                    self.undo.model().result().map(|result| result.lines())
                );
                self.turn();
            }
        }

        /// Until the git view shows these rows, read from the server again.
        fn shows(&mut self, expected: &[(Section, &[u8])]) {
            self.until("the rows", |tab| {
                let _ = tab.ws.refresh_git_if_idle();
                let rows = tab.undo.rows();
                rows.len() == expected.len()
                    && expected.iter().all(|(section, name)| {
                        let at = [tab.root.as_os_str().as_encoded_bytes(), b"/", name].concat();
                        let at = RemotePath::new(at).unwrap();
                        rows.iter()
                            .any(|row| row.is_server_row(section.title(), &at))
                    })
            });
        }

        fn undo(&mut self, section: Section, name: &[u8]) {
            self.ask(section, name);
            assert!(self.undo.model_mut().confirm());
            self.finished();
        }

        fn ask(&mut self, section: Section, name: &[u8]) {
            let at = [self.root.as_os_str().as_encoded_bytes(), b"/", name].concat();
            let at = RemotePath::new(at).unwrap();
            self.until("the row", |tab| {
                tab.undo
                    .rows()
                    .iter()
                    .any(|row| row.is_server_row(section.title(), &at) && row.offers_undo())
            });
            let row = self
                .undo
                .rows()
                .iter()
                .find(|row| row.is_server_row(section.title(), &at))
                .unwrap()
                .clone();
            self.until("the recording", |tab| match tab.undo.model().inline() {
                Some(inline) => inline.can_confirm,
                None => {
                    let _ = tab.undo.model_mut().ask(&row);
                    false
                }
            });
        }

        fn open_all(&mut self) {
            self.until("Undo all", |tab| {
                let rows = tab.undo.rows().to_vec();
                tab.undo.model_mut().open_undo_all(&rows)
            });
            self.until("the dialog", |tab| {
                tab.undo
                    .model()
                    .dialog()
                    .is_some_and(|dialog| !dialog.pending)
            });
        }

        fn undo_all(&mut self) {
            self.open_all();
            assert!(
                self.undo.model_mut().confirm_undo_all(),
                "{:?}",
                self.undo.model().dialog()
            );
        }

        fn finished(&mut self) {
            self.until("the end of the discard", |tab| !tab.undo.model().is_busy());
        }

        fn lines(&self) -> String {
            self.undo
                .model()
                .result()
                .map(|result| result.lines().join("\n"))
                .unwrap_or_default()
        }

        pub(super) fn drop_connection(&mut self) {
            let _ = self.stream.shutdown(Shutdown::Both);
            self.ws.disconnect();
            self.undo.sync(&mut self.ws, None, Instant::now());
        }

        pub(super) fn reconnect(&mut self) {
            let epoch = self.ws.identity().epoch + 1;
            let identity = Identity {
                epoch,
                generation: self.ws.identity().generation,
                ..self.identity.clone()
            };
            let (stream, frames) = connect(
                &self.endpoint,
                &identity,
                Operation::Attach { rows: 24, cols: 80 },
            );
            self.stream = stream;
            self.frames = frames;
            self.ws.reattach(epoch).unwrap();
            self.attached();
        }

        pub(super) fn close(mut self) {
            self.ws.begin_close().unwrap();
            self.until("the close", |tab| {
                tab.ws.close_state() != CloseState::Waiting
            });
            let supervisor = self.supervisor.take().unwrap();
            assert_eq!(supervisor.join().unwrap(), Ok(()));
        }
    }

    /// A git whose writes that match `pattern` leave `started` behind and wait
    /// for `release`.
    fn slow(base: &Path, pattern: &str) -> GitRunner {
        let script = base.join("slow-git.sh");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$*\" in {pattern}) touch '{}'; n=0; while [ ! -e '{}' ] && [ $n -lt 400 ]; do sleep 0.1; n=$((n+1)); done ;; esac\nexec git \"$@\"\n",
                base.join("started").display(),
                base.join("release").display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        GitRunner::with_limits(script, GitLimits::BOUNDED)
    }

    /// Scenario `Remote discard`.
    #[test]
    fn every_section_is_undone_on_the_server_and_no_hook_runs() {
        if isolated_home::isolated(
            "discard_on_a_server::every_section_is_undone_on_the_server_and_no_hook_runs",
        ) {
            return;
        }
        let mut marker = PathBuf::new();
        let mut tab = Tab::plain(|root| {
            marker = repository(root, &["changed", "both", "old", "gone", "keep"]);
            write(root, "changed", "edited\n");
            write(root, "both", "staged\n");
            run(root, &["add", "both"]);
            write(root, "both", "edited\n");
            run(root, &["mv", "old", "new"]);
            fs::remove_file(root.join("gone")).unwrap();
            write(root, "dir/untracked", "x\n");
        });
        let root = tab.root.clone();
        tab.undo(Section::Changes, b"changed");
        assert_eq!(read(&root, "changed"), "changed\n");
        tab.undo(Section::Changes, b"gone");
        assert_eq!(read(&root, "gone"), "gone\n");
        tab.undo(Section::Changes, b"both");
        assert_eq!(read(&root, "both"), "staged\n");
        assert_eq!(run(&root, &["show", ":both"]), "staged\n");
        tab.undo(Section::Staged, b"both");
        assert_eq!(read(&root, "both"), "staged\n");
        assert_eq!(run(&root, &["show", ":both"]), "both\n");
        tab.undo(Section::Staged, b"new");
        assert_eq!(read(&root, "new"), "old\n");
        assert_eq!(run(&root, &["show", ":old"]), "old\n");
        tab.undo(Section::Untracked, b"dir/untracked");
        assert!(!root.join("dir/untracked").exists());
        assert!(root.join("dir").is_dir(), "folders left empty are kept");
        assert!(tab.undo.model().result().unwrap().is_complete());
        assert!(!marker.exists(), "a hook ran");
        tab.shows(&[
            (Section::Changes, b"both"),
            (Section::Changes, b"old"),
            (Section::Untracked, b"new"),
        ]);
        tab.undo_all();
        tab.finished();
        assert!(
            tab.undo.model().result().unwrap().is_complete(),
            "{}",
            tab.lines()
        );
        assert!(status(&root).is_empty(), "{:?}", status(&root));
        assert!(!marker.exists(), "a hook ran");
        tab.close();
    }

    /// `a\b` and `a/b` are two files of the server: each question, each write
    /// and each result is the one of its own bytes.
    #[test]
    fn a_backslash_in_a_name_reaches_exactly_its_own_file() {
        if isolated_home::isolated(
            "discard_on_a_server::a_backslash_in_a_name_reaches_exactly_its_own_file",
        ) {
            return;
        }
        let mut tab = Tab::plain(|root| {
            repository(root, &["a/b", "a\\b"]);
            write(root, "a/b", "edited\n");
            write(root, "a\\b", "edited\n");
            write(root, "n/x", "x\n");
            write(root, "n\\x", "x\n");
        });
        let root = tab.root.clone();
        tab.undo(Section::Changes, b"a\\b");
        assert_eq!(read(&root, "a\\b"), "a\\b\n");
        assert_eq!(read(&root, "a/b"), "edited\n");
        tab.undo(Section::Untracked, b"n/x");
        assert!(!root.join("n/x").exists());
        assert!(root.join("n\\x").exists());
        tab.undo(Section::Untracked, b"n\\x");
        assert!(!root.join("n\\x").exists());
        assert_eq!(read(&root, "a/b"), "edited\n");
        tab.close();
    }

    /// What changed while the question was open is kept, and so is everything
    /// while the question is cancelled.
    #[test]
    fn a_file_rewritten_while_the_question_is_open_is_kept() {
        if isolated_home::isolated(
            "discard_on_a_server::a_file_rewritten_while_the_question_is_open_is_kept",
        ) {
            return;
        }
        let mut tab = Tab::plain(|root| {
            repository(root, &["a"]);
            write(root, "a", "edited\n");
            write(root, "n", "x\n");
        });
        let root = tab.root.clone();
        tab.ask(Section::Changes, b"a");
        tab.undo.model_mut().cancel();
        tab.ask(Section::Changes, b"a");
        write(&root, "a", "newer\n");
        assert!(tab.undo.model_mut().confirm());
        tab.finished();
        assert_eq!(read(&root, "a"), "newer\n");
        assert!(
            tab.lines().contains("changed since you asked"),
            "{}",
            tab.lines()
        );
        tab.open_all();
        write(&root, "n", "newer\n");
        assert!(tab.undo.model_mut().confirm_undo_all());
        tab.finished();
        assert_eq!(read(&root, "n"), "newer\n");
        assert_eq!(read(&root, "a"), "a\n", "recorded anew, as it is now");
        assert!(
            tab.lines().contains("Untracked: 1 skipped"),
            "{}",
            tab.lines()
        );
        tab.close();
    }

    /// The repository's own filters refuse a restore, not an unstage.
    #[test]
    fn a_filter_of_the_repository_refuses_the_restore_and_writes_nothing() {
        if isolated_home::isolated(
            "discard_on_a_server::a_filter_of_the_repository_refuses_the_restore_and_writes_nothing",
        ) {
            return;
        }
        let mut tab = Tab::plain(|root| {
            repository(root, &["a"]);
            run(root, &["config", "filter.own.smudge", "cat"]);
            write(root, "a", "edited\n");
        });
        let root = tab.root.clone();
        tab.undo(Section::Changes, b"a");
        let lines = tab.lines();
        assert!(
            lines.contains(made_app::worktree::DISCARD_FILE_FILTERS_MESSAGE),
            "{lines}"
        );
        assert_eq!(read(&root, "a"), "edited\n");
        tab.open_all();
        assert!(tab.undo.model().dialog().unwrap().cancel_only);
        tab.close();
    }

    /// Scenario `Connection lost during a discard` and `Server write still
    /// running after a reconnect`.
    #[test]
    fn a_write_that_outlives_the_connection_is_unknown_keeps_the_gate_and_shows_its_effect() {
        if isolated_home::isolated(
            "discard_on_a_server::a_write_that_outlives_the_connection_is_unknown_keeps_the_gate_and_shows_its_effect",
        ) {
            return;
        }
        let mut tab = Tab::open(
            |root| {
                repository(root, &["a", "s"]);
                write(root, "a", "edited\n");
                write(root, "s", "staged\n");
                run(root, &["add", "s"]);
                write(root, "n", "x\n");
            },
            |base, supervisor| supervisor.with_git_runner(slow(base, "*' restore --worktree '*")),
        );
        let root = tab.root.clone();
        let started = root.parent().unwrap().join("started");
        tab.undo_all();
        tab.until("git's start", |_| started.exists());
        tab.drop_connection();
        assert!(!tab.undo.model().is_busy());
        let lines = tab.lines();
        assert!(lines.contains(LOST_UNKNOWN), "{lines}");
        for section in ["Changes", "Staged Changes", "Untracked"] {
            assert!(lines.contains(&format!("{section}: 1 unknown")), "{lines}");
        }
        tab.reconnect();
        tab.until("the query", |tab| tab.ws.writes_elsewhere());
        let rows = tab.undo.rows().to_vec();
        assert!(!rows.is_empty());
        assert!(!tab.undo.model_mut().open_undo_all(&rows));
        tab.until("the server's word", |tab| tab.told_running);
        assert!(tab.ws.writes_elsewhere());
        assert_eq!(
            tab.ws
                .start_branch_write(BranchWrite::Create { name: "x".into() }),
            Err(ActionError::Busy)
        );
        fs::write(root.parent().unwrap().join("release"), "").unwrap();
        tab.until("the end of the write", |tab| !tab.ws.writes_elsewhere());
        assert_eq!(read(&root, "a"), "a\n", "it finished");
        assert_eq!(read(&root, "n"), "x\n", "no later step was started");
        assert_eq!(status(&root), ["?? n", "M  s"]);
        tab.shows(&[(Section::Staged, b"s"), (Section::Untracked, b"n")]);
        assert_eq!(tab.verbs.len(), 1, "nothing was sent again");
        tab.undo(Section::Untracked, b"n");
        assert!(!root.join("n").exists(), "the controls work again");
        tab.close();
    }

    /// Scenario `Write gate after a root change`, on the server.
    #[test]
    fn a_write_of_the_old_root_keeps_the_gate_of_the_new_one() {
        if isolated_home::isolated(
            "discard_on_a_server::a_write_of_the_old_root_keeps_the_gate_of_the_new_one",
        ) {
            return;
        }
        let mut tab = Tab::open(
            |root| {
                repository(root, &["a", "sub/b"]);
                write(root, "a", "edited\n");
                write(root, "sub/b", "edited\n");
                write(root, "sub/n", "x\n");
            },
            |base, supervisor| supervisor.with_git_runner(slow(base, "*' restore --worktree '*")),
        );
        let root = tab.root.clone();
        let started = root.parent().unwrap().join("started");
        tab.undo_all();
        tab.until("git's start", |_| started.exists());
        tab.ws.select_root(wire(&root.join("sub"))).unwrap();
        tab.until("the new root", |tab| {
            tab.ws.root() == &wire(&tab.root.join("sub")) && !tab.undo.rows().is_empty()
        });
        assert!(tab.ws.writes_elsewhere());
        let rows = tab.undo.rows().to_vec();
        assert!(!tab.undo.model_mut().open_undo_all(&rows));
        fs::write(root.parent().unwrap().join("release"), "").unwrap();
        tab.until("the end of the write", |tab| !tab.ws.writes_elsewhere());
        assert!(tab.undo.model().result().is_none(), "{}", tab.lines());
        assert_eq!(read(&root, "sub/n"), "x\n", "no later step was started");
        assert_eq!(read(&root, "sub/b"), "sub/b\n");
        assert_eq!(tab.verbs.len(), 1);
        tab.close();
    }

    /// Scenario `Held confirmed step of another repository`: the working tree of
    /// the root became another between two steps; the server refuses, and so
    /// does the client once it shows it.
    #[test]
    fn a_step_of_another_repository_is_never_written() {
        if isolated_home::isolated(
            "discard_on_a_server::a_step_of_another_repository_is_never_written",
        ) {
            return;
        }
        let mut tab = Tab::plain(|root| {
            repository(root, &["sub/a"]);
            write(root, "sub/a", "edited\n");
        });
        let root = tab.root.clone();
        tab.ws.select_root(wire(&root.join("sub"))).unwrap();
        tab.until("the root", |tab| {
            tab.ws.root() == &wire(&tab.root.join("sub")) && !tab.undo.rows().is_empty()
        });
        tab.root = root.join("sub");
        tab.ask(Section::Changes, b"a");
        // The folder becomes a repository of its own.
        run(&root.join("sub"), &["init", "-q", "-b", "main"]);
        assert!(tab.undo.model_mut().confirm());
        tab.finished();
        assert_eq!(read(&root, "sub/a"), "edited\n");
        let lines = tab.lines();
        assert!(
            lines.contains(OTHER_PLACE) || lines.contains("no longer the repository"),
            "{lines}"
        );
        tab.close();
    }
}

/// Scenarios `Remote rendered document`, `Remote workspace images` and, over
/// SSH, `Open document is renamed or moved`: a document of a real supervisor,
/// rendered, with its images and links, over a loopback socket in place of SSH.
#[cfg(unix)]
mod document_on_a_server {
    use super::discard_on_a_server::{wire, write, Tab};
    use super::*;
    use eframe::egui;
    use made_app::isolated_render::set_program;
    use made_app::remote_file_view::RemoteFileView;
    use made_app::rendered_images::{Fetch, ImageFailure, ImageService};
    use made_app::rendered_view::{ImageLook, RenderedParams};
    use made_platform::image_fetch::Fetched;
    use made_remote::protocol::{LinkAnswer, OwningRoot, MAX_MEDIA_BYTES};
    use resvg::tiny_skia;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// Runs the test in a child, one of this module at a time: the servers of
    /// all of them together starve the tests that wait for a slow git.
    fn alone(name: &str) -> bool {
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        isolated_home::isolated(&format!("document_on_a_server::{name}"))
    }

    fn png(side: u32) -> Vec<u8> {
        tiny_skia::Pixmap::new(side, side)
            .unwrap()
            .encode_png()
            .unwrap()
    }

    fn image(root: &Path, name: &str, side: u32) {
        let at = root.join(name);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, png(side)).unwrap();
    }

    const SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"9\" height=\"9\"><rect width=\"9\" height=\"9\"/></svg>";

    /// What the client asks of the network.
    #[derive(Default)]
    struct Network(Mutex<Vec<String>>);

    impl Fetch for Network {
        fn fetch(&self, url: &str, _: u64) -> Fetched {
            self.0.lock().unwrap().push(url.to_owned());
            Fetched {
                downloaded: 1,
                result: Ok(png(11)),
            }
        }
    }

    struct Bench {
        tab: Tab,
        file: RemoteFileView,
        ctx: egui::Context,
        network: Arc<Network>,
        links: Vec<(RemotePath, LinkAnswer, Option<String>)>,
        lost: Vec<ActionFailure>,
    }

    impl Bench {
        /// Opens `document` of a tab whose root `prepare` fills, beside which
        /// is a folder `outside` with an image and a document.
        fn open(document: &str, prepare: impl FnOnce(&Path)) -> Self {
            set_program(env!("CARGO_BIN_EXE_made-app").into());
            let tab = Tab::plain(|root| {
                image(root, "../outside/secret.png", 5);
                write(root, "../outside/secret.md", "secret");
                prepare(root);
            });
            let network = Arc::new(Network::default());
            let service = ImageService::new(Arc::clone(&network) as Arc<dyn Fetch>);
            let path = wire(&tab.root.join(document));
            let mut bench = Self {
                file: RemoteFileView::with_image_service(path.clone(), service),
                tab,
                ctx: egui::Context::default(),
                network,
                links: Vec::new(),
                lost: Vec::new(),
            };
            made_app::theme::install(&bench.ctx);
            bench.tab.ws.open_file(path).unwrap();
            bench.until("the document", |bench| bench.file.is_editing());
            bench.settle();
            bench
        }

        /// One tick and one frame, as the tab does them.
        fn step(&mut self) {
            self.tab.turn();
            for result in std::mem::take(&mut self.tab.results) {
                match result {
                    RemoteResult::Document {
                        path,
                        kind,
                        version,
                        writable,
                        text,
                    } if &path == self.file.path() => {
                        self.file.apply_document(kind, version, writable, &text);
                    }
                    RemoteResult::DocumentImage {
                        request_id,
                        state,
                        bytes,
                    } => self.file.image_result(request_id, state, bytes),
                    RemoteResult::Link {
                        document,
                        answer,
                        fragment,
                        ..
                    } => self.links.push((document, answer, fragment)),
                    RemoteResult::Failed(failure) if failure.kind == ActionKind::DocumentImage => {
                        self.file.image_failed(failure.code);
                    }
                    _ => {}
                }
            }
            for failure in self.tab.ws.take_lost() {
                match failure.kind {
                    ActionKind::DocumentImage => self.file.image_failed(failure.code),
                    // A machine under load answered too late.
                    ActionKind::Document => drop(self.tab.ws.refresh_preview()),
                    _ => {}
                }
                self.lost.push(failure);
            }
            self.file.pump_images(&mut self.tab.ws);
            self.file.sync_markup(None, 0);
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 2000.0),
                )),
                max_texture_side: Some(8192),
                ..Default::default()
            };
            let view = self.file.rendered_view_mut().unwrap();
            let mut output = self.ctx.run_ui(raw, |ui| {
                view.ui(ui, &RenderedParams::default());
            });
            output.textures_delta.clear();
        }

        fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
            let limit = Instant::now() + Duration::from_secs(30);
            while !done(self) {
                assert!(Instant::now() < limit, "timed out: {what}");
                self.step();
            }
        }

        /// Until the document is rendered and every image is settled.
        fn settle(&mut self) {
            let mut quiet = 0;
            self.until("the images", |bench| {
                let view = bench.file.rendered_view().unwrap();
                let busy = view.document().is_none()
                    || view.is_parsing()
                    || view.images().unwrap().is_loading();
                quiet = if busy { 0 } else { quiet + 1 };
                quiet > 5
            });
        }

        /// The natural side of each image shown, `None` for one that is not.
        fn sides(&self) -> Vec<Option<u32>> {
            let view = self.file.rendered_view().unwrap();
            let mut sizes = view.images().unwrap().retained_sizes().into_iter();
            view.painted_images()
                .iter()
                .map(|image| match image.look {
                    ImageLook::Shown(_) => sizes.next().map(|size| size[0]),
                    _ => None,
                })
                .collect()
        }

        fn failures(&self) -> Vec<ImageFailure> {
            self.file
                .rendered_view()
                .unwrap()
                .images()
                .unwrap()
                .failures()
        }

        fn reads(&self) -> Vec<(String, Option<OwningRoot>)> {
            self.tab
                .sent
                .iter()
                .filter_map(|operation| match operation {
                    Operation::DocumentImageRead {
                        document,
                        target,
                        owner,
                        ..
                    } => Some((
                        format!(
                            "{} {}",
                            document.to_utf8().unwrap(),
                            String::from_utf8_lossy(target.as_bytes())
                        ),
                        owner.clone(),
                    )),
                    _ => None,
                })
                .collect()
        }

        fn link(&mut self, raw: &str) -> LinkAnswer {
            let request = self.file.link_request(raw).unwrap().unwrap();
            self.tab.ws.follow_link(request).unwrap();
            self.until("the link", |bench| !bench.links.is_empty());
            let (document, answer, _) = self.links.remove(0);
            assert_eq!(&document, self.file.path());
            answer
        }

        /// The root changed on its own and the document is kept open.
        fn retained(&mut self, next: &Path) -> OwningRoot {
            let owner = self.tab.ws.owning_root();
            self.tab.ws.keep_document_root(Some(owner.clone()));
            self.tab.ws.select_root(wire(next)).unwrap();
            self.until("the root", |bench| bench.tab.ws.root() == &wire(next));
            assert!(self.file.retain(owner.clone()));
            assert!(self.tab.ws.root_declared(&owner));
            owner
        }
    }

    fn file(path: PathBuf) -> LinkAnswer {
        LinkAnswer::File { path: wire(&path) }
    }

    #[test]
    fn local_images_are_read_on_the_server_and_remote_ones_by_the_client_alone() {
        if alone("local_images_are_read_on_the_server_and_remote_ones_by_the_client_alone") {
            return;
        }
        let url = "https://img.example.com/badge.svg?x=1";
        let mut bench = Bench::open("docs/README.md", |root| {
            image(root, "docs/logo.png", 21);
            image(root, "docs/dark logo.png", 22);
            image(root, "assets/a.png", 23);
            write(root, "docs/badge", SVG);
            fs::write(root.join("docs/page.php"), png(24)).unwrap();
            fs::write(root.join("docs/no.png"), "no image").unwrap();
            let over = fs::File::create(root.join("docs/over.png")).unwrap();
            over.set_len(MAX_MEDIA_BYTES + 1).unwrap();
            std::os::unix::fs::symlink(
                root.join("../outside/secret.png"),
                root.join("docs/escape.png"),
            )
            .unwrap();
            std::os::unix::fs::symlink(root.join("../outside"), root.join("escape")).unwrap();
            write(
                root,
                "docs/README.md",
                &format!(
                    "![a](logo.png)\n\n![b](dark%20logo.png)\n\n![c](/assets/a.png)\n\n\
                     ![d](badge)\n\n![e](page.php?v=1#x)\n\n![web]({url})\n\n\
                     ![f](../../outside/secret.png)\n\n![g](escape.png)\n\n\
                     ![h](/escape/secret.png)\n\n![i](missing.png)\n\n![j](no.png)\n\n\
                     ![k](over.png)\n\n![l](file:///etc/hosts)\n\n![m](../docs)\n"
                ),
            );
        });
        assert_eq!(
            bench.sides(),
            [
                Some(21),
                Some(22),
                Some(23),
                Some(9),
                Some(24),
                Some(11),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None
            ]
        );
        use ImageFailure as F;
        assert_eq!(
            bench.failures(),
            [
                F::OutsideRoot,
                F::OutsideRoot,
                F::OutsideRoot,
                F::Missing,
                F::NotAnImage,
                F::TooLarge,
                F::Unreadable
            ]
        );
        // The client asked the network, once and only it; nothing that went to
        // the server names the host, and nothing outside the root was asked.
        assert_eq!(*bench.network.0.lock().unwrap(), [url]);
        let root = bench.tab.root.to_str().unwrap().to_owned();
        for operation in &bench.tab.sent {
            let wire = serde_json::to_string(operation).unwrap();
            assert!(!wire.contains("example.com") && !wire.contains("http"));
        }
        let reads = bench.reads();
        assert_eq!(reads.len(), 12, "each once: {reads:?}");
        assert!(reads
            .iter()
            .all(|(path, owner)| path.starts_with(&format!("{root}/")) && owner.is_none()));
        assert!(!bench
            .lost
            .iter()
            .any(|failure| failure.kind == ActionKind::DocumentImage));
        // Refresh asks again for what failed, and shows what is there now.
        image(&bench.tab.root.clone(), "docs/missing.png", 31);
        bench.file.refresh_images();
        bench.step();
        bench.settle();
        assert_eq!(bench.sides()[9], Some(31));
        assert_eq!(bench.network.0.lock().unwrap().len(), 1);
        bench.tab.close();
    }

    /// An image is joined as a link is: from where a folder named through a
    /// symlink is, and with the bytes of its name.
    #[test]
    fn an_image_is_found_where_a_link_of_the_same_name_leads() {
        if alone("an_image_is_found_where_a_link_of_the_same_name_leads") {
            return;
        }
        let mut bench = Bench::open("linked/guide.md", |root| {
            image(root, "real/a.png", 21);
            image(root, "a.png", 22);
            image(root, "real/deep/a\\b.png", 23);
            image(root, "real/deep/a/b.png", 24);
            let _ = fs::write(
                root.join("real/deep").join(
                    <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"caf\xe9.png"),
                ),
                png(25),
            );
            std::os::unix::fs::symlink("real/deep", root.join("linked")).unwrap();
            write(
                root,
                "real/deep/guide.md",
                "![a](../a.png)\n\n![b](a\\\\b.png)\n\n![c](a/b.png)\n\n![d](caf%E9.png)\n",
            );
        });
        let root = bench.tab.root.clone();
        assert_eq!(bench.sides()[..3], [Some(21), Some(23), Some(24)]);
        // Only a filesystem that takes such a name holds it.
        let raw = root
            .join("real/deep")
            .join(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"caf\xe9.png"));
        assert_eq!(bench.sides()[3], raw.exists().then_some(25));
        assert!(bench
            .reads()
            .iter()
            .any(|(read, _)| read.contains('\u{fffd}')));
        assert_eq!(bench.link("../a.png"), file(root.join("real/a.png")));
        assert_eq!(bench.link("a\\b.png"), file(root.join("linked/a\\b.png")));
        bench.tab.close();
    }

    #[test]
    fn a_moved_document_shows_the_images_of_its_new_folder() {
        if alone("a_moved_document_shows_the_images_of_its_new_folder") {
            return;
        }
        let mut bench = Bench::open("docs/guide.md", |root| {
            image(root, "docs/img/logo.png", 21);
            image(root, "guides/img/logo.png", 22);
            fs::create_dir(root.join("empty")).unwrap();
            write(
                root,
                "docs/guide.md",
                "![l](img/logo.png)\n\n![r](https://example.com/r.png)\n",
            );
        });
        assert_eq!(bench.sides(), [Some(21), Some(11)]);
        let root = bench.tab.root.clone();
        let mut at = root.join("docs/guide.md");
        for (folder, sides) in [
            ("guides", [Some(22), Some(11)]),
            ("empty", [None, Some(11)]),
            ("docs", [Some(21), Some(11)]),
        ] {
            let to = root.join(folder).join("guide.md");
            fs::rename(&at, &to).unwrap();
            bench.tab.ws.retarget_file(&wire(&at), &wire(&to));
            bench.file.retarget(&wire(&at), &wire(&to));
            bench.step();
            bench.settle();
            assert_eq!(bench.sides(), sides, "{folder}");
            at = to;
        }
        // A folder above it is renamed.
        fs::rename(root.join("docs"), root.join("moved")).unwrap();
        let (from, to) = (wire(&root.join("docs")), wire(&root.join("moved")));
        bench.tab.ws.retarget_file(&from, &to);
        bench.file.retarget(&from, &to);
        bench.step();
        bench.settle();
        assert_eq!(bench.sides(), [Some(21), Some(11)]);
        let last = bench.reads().pop().unwrap().0;
        assert!(last.ends_with("/moved/guide.md img/logo.png"), "{last}");
        assert_eq!(bench.network.0.lock().unwrap().len(), 1, "kept");
        assert_eq!(
            bench.link("../guides/img/logo.png"),
            file(root.join("guides/img/logo.png"))
        );
        bench.tab.close();
    }

    #[test]
    fn a_retained_document_reads_and_resolves_inside_its_owning_root() {
        if alone("a_retained_document_reads_and_resolves_inside_its_owning_root") {
            return;
        }
        let mut bench = Bench::open("docs/guide.md", |root| {
            image(root, "docs/logo.png", 21);
            image(root, "a.png", 22);
            write(root, "README.md", "readme");
            write(
                root,
                "docs/guide.md",
                "![l](logo.png)\n\n![r](/a.png)\n\n![o](../../outside/secret.png)\n",
            );
        });
        assert_eq!(bench.sides(), [Some(21), Some(22), None]);
        let root = bench.tab.root.clone();
        let outside = fs::canonicalize(root.join("../outside")).unwrap();
        let before = bench.reads().len();
        let owner = bench.retained(&outside);
        // Read again, in the root it is owned by and nowhere else.
        image(&root, "docs/logo.png", 31);
        image(&root, "a.png", 32);
        bench.file.rendered_view_mut().unwrap().read_images_again();
        bench.step();
        bench.settle();
        assert_eq!(bench.sides(), [Some(31), Some(32), None]);
        assert_eq!(bench.failures(), [ImageFailure::OutsideRoot]);
        let reads = bench.reads().split_off(before);
        assert!(
            reads
                .iter()
                .all(|(_, named)| named.as_ref() == Some(&owner)),
            "{reads:?}"
        );
        assert_eq!(bench.link("../README.md"), file(root.join("README.md")));
        assert_eq!(bench.link("/README.md"), file(root.join("README.md")));
        assert_eq!(
            bench.link("../../outside/secret.md"),
            LinkAnswer::OutsideRoot
        );
        bench.tab.close();
    }

    #[test]
    fn links_are_resolved_on_the_server_inside_the_root() {
        if alone("links_are_resolved_on_the_server_inside_the_root") {
            return;
        }
        let mut bench = Bench::open("docs/guide.md", |root| {
            write(root, "README.md", "readme");
            write(root, "docs/api.md", "# Errors");
            write(root, "docs/a\\b.md", "backslash");
            fs::create_dir(root.join("docs/images")).unwrap();
            std::os::unix::fs::symlink("../../outside", root.join("docs/escape")).unwrap();
            write(root, "docs/guide.md", "text\n");
        });
        let root = bench.tab.root.clone();
        assert_eq!(bench.link("../README.md"), file(root.join("README.md")));
        assert_eq!(bench.link("a\\b.md"), file(root.join("docs/a\\b.md")));
        assert_eq!(
            bench.link("images/"),
            LinkAnswer::Folder {
                path: wire(&root.join("docs/images"))
            }
        );
        assert_eq!(
            bench.link("?page=2"),
            LinkAnswer::Folder {
                path: wire(&root.join("docs"))
            }
        );
        for outside in ["../../outside/secret.md", "escape/secret.md"] {
            assert_eq!(bench.link(outside), LinkAnswer::OutsideRoot, "{outside}");
        }
        for missing in ["missing.md", "/etc/hosts", "caf%E9.md"] {
            let answer = bench.link(missing);
            // A name that is not text is none this filesystem may hold.
            assert!(
                matches!(answer, LinkAnswer::Missing | LinkAnswer::Unsupported),
                "{missing}"
            );
        }
        let request = bench.file.link_request("api.md#errors").unwrap().unwrap();
        bench.tab.ws.follow_link(request).unwrap();
        bench.until("the link", |bench| !bench.links.is_empty());
        let (_, answer, fragment) = bench.links.remove(0);
        assert_eq!(answer, file(root.join("docs/api.md")));
        assert_eq!(fragment.as_deref(), Some("errors"));
        for web in ["https://example.com/", "#top", "mailto:a@example.com"] {
            assert!(bench.file.link_request(web).is_none());
        }
        // Nothing follows after the connection is lost, and nothing later.
        let request = bench.file.link_request("api.md").unwrap().unwrap();
        bench.tab.ws.follow_link(request.clone()).unwrap();
        bench.tab.drop_connection();
        assert_eq!(
            bench.tab.ws.follow_link(request),
            Err(ActionError::ConnectionLost)
        );
        bench.tab.reconnect();
        let sent = bench.tab.sent.len();
        for _ in 0..20 {
            bench.step();
        }
        assert!(bench.links.is_empty());
        assert!(!bench.tab.sent[sent..]
            .iter()
            .any(|operation| matches!(operation, Operation::LinkResolve { .. })));
        bench.tab.close();
    }

    /// Scenario `Older companion`: one that reads media views but no document
    /// images, one that has not said yet, and a server that is gone.
    #[test]
    fn without_the_read_the_images_show_their_text_and_the_reason() {
        if alone("without_the_read_the_images_show_their_text_and_the_reason") {
            return;
        }
        let mut bench = Bench::open("a.md", |root| {
            image(root, "a.png", 21);
            write(
                root,
                "a.md",
                "![l](a.png)\n\n![r](https://example.com/r.png)\n",
            );
        });
        let before = bench.reads().len();
        let all = bench.tab.ws.features().unwrap();
        bench.tab.ws.set_features(RemoteFeatures {
            document_image: false,
            ..all
        });
        assert!(bench.tab.ws.features().unwrap().media);
        bench.file.rendered_view_mut().unwrap().read_images_again();
        bench.step();
        bench.settle();
        assert_eq!(bench.sides(), [None, Some(11)]);
        assert_eq!(bench.failures(), [ImageFailure::NeedsHelper]);
        assert!(bench
            .file
            .rendered_view()
            .unwrap()
            .images()
            .unwrap()
            .needs_helper());
        assert_eq!(bench.reads().len(), before, "nothing it cannot decode");
        // The server is gone: the text stays, and its images fail at once.
        bench.tab.ws.set_features(all);
        bench.tab.drop_connection();
        bench.file.rendered_view_mut().unwrap().read_images_again();
        for _ in 0..3 {
            bench.file.pump_images(&mut bench.tab.ws);
            bench.step();
        }
        bench.until("the failure", |bench| !bench.failures().is_empty());
        assert_eq!(bench.failures(), [ImageFailure::NotConnected]);
        assert!(bench.file.rendered_view().unwrap().document().is_some());
        // Attached again, with a helper that has not said what it can do: the
        // images wait for it.
        bench.tab.reconnect();
        let sent = bench.reads().len();
        bench.file.refresh_images();
        bench.step();
        bench.settle();
        assert_eq!(bench.sides(), [Some(21), Some(11)]);
        assert_eq!(bench.reads().len(), sent + 1);
        bench.tab.close();
    }
}

/// Like [`settle_with_grok`], on a server where `/project` is gone.
fn settle_without_project(
    workspace: &mut RemoteWorkspace,
    snapshot: &made_bridge::state::SessionSnapshot,
    grok: &GrokSessionSnapshot,
) -> Vec<Operation> {
    let mut observed = Vec::new();
    for _ in 0..100 {
        let Some(request) = workspace.next_command() else {
            return observed;
        };
        observed.push(request.operation.clone());
        let operation = match &request.operation {
            Operation::RootValidate { path: asked } | Operation::RootSelect { path: asked }
                if *asked == path("/project") =>
            {
                Operation::Error {
                    code: ErrorCode::Unavailable,
                }
            }
            Operation::RootSelect { path } => Operation::RootResult {
                requested: path.clone(),
                path: path.clone(),
                generation: request.identity.generation + 1,
            },
            Operation::List { path } => Operation::Listed {
                path: path.clone(),
                entries: vec![],
                truncated: false,
                done: true,
            },
            Operation::GitRead { .. } => Operation::Error {
                code: ErrorCode::Unavailable,
            },
            Operation::SessionState => Operation::SessionSnapshot {
                snapshot: snapshot.clone(),
            },
            Operation::GrokState => Operation::GrokSnapshot {
                snapshot: grok.clone(),
            },
            Operation::Watch { path } => Operation::Changed { path: path.clone() },
            Operation::Cancel { .. } => continue,
            other => panic!("unexpected remote verb {other:?}"),
        };
        workspace.accept(reply(&request, operation)).unwrap();
    }
    panic!("unbounded command feedback")
}

/// A tab opened for a session whose folder is gone, after its first snapshot.
fn model_without_folder(
    snapshot: &made_bridge::state::SessionSnapshot,
    grok: &GrokSessionSnapshot,
) -> RemoteWorkspace {
    let mut workspace = model(1);
    workspace.mark_launch_missing(Some(path("/home/me")));
    workspace.mark_attached().unwrap();
    workspace.begin_resnapshot().unwrap();
    let asked = settle_without_project(&mut workspace, snapshot, grok);
    // What moves the explorer later is asked for although there is no root.
    assert!(asked.contains(&Operation::GrokState));
    assert!(asked.contains(&Operation::SessionState));
    assert_gone(&workspace);
    workspace
}

fn assert_gone(workspace: &RemoteWorkspace) {
    let projection = workspace.projection();
    assert!(projection.root_gone);
    assert_eq!(
        projection.root_state,
        Freshness::Unavailable(ErrorCode::Unavailable)
    );
    assert_eq!(workspace.root(), &path("/project"));
}

#[test]
fn a_missing_session_folder_stays_until_the_program_goes_elsewhere() {
    let grok = grok_snapshot(1, true, vec![]);
    let quiet = empty_snapshot(1);
    let mut workspace = model_without_folder(&quiet, &grok);
    // The home folder is only where the program was started.
    workspace.set_claude_root(Some(path("/home/me"))).unwrap();
    settle_without_project(&mut workspace, &quiet, &grok);
    assert_gone(&workspace);

    for next in ["/elsewhere", "/home/me"] {
        workspace.set_claude_root(Some(path(next))).unwrap();
        settle_without_project(&mut workspace, &quiet, &grok);
        assert_eq!(workspace.root(), &path(next));
        assert_eq!(workspace.projection().root_state, Freshness::Current);
    }
}

#[test]
fn sessions_known_at_attach_move_the_explorer_off_a_missing_folder() {
    let nothing = grok_snapshot(1, true, vec![]);
    // An OpenCode or Grok session that is itself in the missing folder ends.
    let own = active_snapshot(1, "/project");
    let mut workspace = model_without_folder(&own, &nothing);
    workspace.refresh_sessions().unwrap();
    settle_without_project(&mut workspace, &active_snapshot(2, "/other"), &nothing);
    assert_eq!(workspace.root(), &path("/other"));

    let session = |folder| {
        grok_snapshot(
            1,
            true,
            vec![grok_session("g", Some(folder), 1, GrokActivity::Idle)],
        )
    };
    let quiet = empty_snapshot(1);
    model_without_folder(&quiet, &session("/project"));
    let mut workspace = model(1);
    workspace.mark_launch_missing(Some(path("/home/me")));
    workspace.mark_attached().unwrap();
    workspace.begin_resnapshot().unwrap();
    settle_without_project(&mut workspace, &quiet, &session("/other"));
    assert_eq!(workspace.root(), &path("/other"));
}

#[test]
fn a_folder_that_came_back_is_selected_on_retry_and_on_reattach() {
    let grok = grok_snapshot(1, true, vec![]);
    let quiet = empty_snapshot(1);
    let mut workspace = model_without_folder(&quiet, &grok);
    workspace.retry_gone_root().unwrap();
    settle_with_grok(&mut workspace, Some(&quiet), Some(&grok));
    assert_eq!(workspace.root(), &path("/project"));
    assert_eq!(workspace.projection().root_state, Freshness::Current);

    let mut workspace = model_without_folder(&quiet, &grok);
    workspace.disconnect();
    workspace.reattach(2).unwrap();
    let asked = settle_with_grok(&mut workspace, Some(&quiet), Some(&grok));
    // The server guards the home folder until this one is selected.
    assert!(asked.iter().any(|request| matches!(
        &request.operation,
        Operation::RootSelect { path: selected } if *selected == path("/project")
    )));
    assert_eq!(workspace.projection().root_state, Freshness::Current);
}

#[test]
fn a_shell_after_the_program_takes_the_explorer_to_its_folder() {
    let grok = grok_snapshot(1, true, vec![]);
    let quiet = empty_snapshot(1);
    let mut workspace = model_without_folder(&quiet, &grok);
    let left = workspace.tui_exit_directory(std::time::Instant::now());
    workspace.release_tui_follow(left).unwrap();
    settle_without_project(&mut workspace, &quiet, &grok);
    let identity = workspace.identity().clone();
    workspace
        .report_shell_cwd(&identity, path("/home/me"))
        .unwrap();
    for _ in 0..20 {
        let Some(request) = workspace.next_command() else {
            break;
        };
        let answer = match &request.operation {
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
            _ => continue,
        };
        workspace.accept(reply(&request, answer)).unwrap();
    }
    assert_eq!(workspace.root(), &path("/home/me"));
}

#[test]
fn a_program_that_enters_the_folder_again_brings_it_back() {
    let grok = grok_snapshot(1, true, vec![]);
    let quiet = empty_snapshot(1);
    // Still gone: asked about once for the report, and it stays gone.
    let mut workspace = model_without_folder(&quiet, &grok);
    workspace.set_claude_root(Some(path("/home/me"))).unwrap();
    workspace.set_claude_root(Some(path("/project"))).unwrap();
    settle_without_project(&mut workspace, &quiet, &grok);
    assert_gone(&workspace);
    workspace.set_claude_root(Some(path("/project"))).unwrap();
    assert!(workspace.next_command().is_none());

    let mut workspace = model_without_folder(&quiet, &grok);
    workspace.set_claude_root(Some(path("/home/me"))).unwrap();
    workspace.set_claude_root(Some(path("/project"))).unwrap();
    settle_with_grok(&mut workspace, Some(&quiet), Some(&grok));
    assert_eq!(workspace.root(), &path("/project"));
    assert_eq!(workspace.projection().root_state, Freshness::Current);
}
