//! Deterministic fake stream boundary tests, NOT SSH/tmux parity acceptance.
#[path = "../../made-app/tests/isolated_home/mod.rs"]
mod isolated_home;
use made_platform::ssh::SshEvent;
use made_remote::{
    client::{BackgroundAnswer, ClientStream, RemoteClient, TerminalFrame},
    protocol::*,
};
use made_terminal::{PtyError, TerminalTransport};
use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
#[derive(Default)]
struct FakeState {
    sent: Vec<u8>,
    received: VecDeque<SshEvent>,
    detached: bool,
    blocked: bool,
}
struct Fake(Arc<Mutex<FakeState>>);
impl ClientStream for Fake {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut s = self.0.lock().unwrap();
        if s.blocked {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        s.sent.extend_from_slice(bytes);
        Ok(())
    }
    fn poll(&mut self) -> Option<SshEvent> {
        self.0.lock().unwrap().received.pop_front()
    }
    fn detach(&mut self) {
        self.0.lock().unwrap().detached = true;
    }
}
fn client() -> (RemoteClient, Arc<Mutex<FakeState>>) {
    let state = Arc::new(Mutex::new(FakeState::default()));
    let identity = Identity {
        authority: AuthorityId::random().unwrap(),
        tab: TabCapability::random().unwrap(),
        epoch: 1,
        generation: 1,
    };
    (
        RemoteClient::new(
            Fake(state.clone()),
            identity,
            RemotePath::new(b"/project".to_vec()).unwrap(),
        )
        .unwrap(),
        state,
    )
}
fn wait(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !ready() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn snapshot(revision: u64) -> made_bridge::state::SessionSnapshot {
    made_bridge::state::SessionSnapshot {
        revision,
        active_session_id: None,
        tabs_enabled: true,
        view_directory: None,
        sessions: Vec::new(),
    }
}
fn grok_event(kind: GrokEventKind, session: &str) -> Operation {
    Operation::GrokEvent {
        event: GrokSessionEvent {
            kind,
            session_id: session.to_owned(),
            cwd: None,
            activity: GrokActivity::Idle,
        },
    }
}
fn grok_snapshot(revision: u64) -> Operation {
    Operation::GrokSnapshot {
        snapshot: GrokSessionSnapshot {
            revision,
            running: true,
            hooks_ready: false,
            sessions: Vec::new(),
        },
    }
}
fn attach(client: &RemoteClient) -> u64 {
    client
        .request(
            Operation::Open {
                resume: None,
                directory: RemotePath::new(b"/project".to_vec()).unwrap(),
                target: LaunchTarget::Shell,
                rows: 24,
                cols: 80,
                chat: false,
            },
            None,
        )
        .unwrap()
}
fn push(fake: &Arc<Mutex<FakeState>>, identity: Identity, request_id: u64, operation: Operation) {
    fake.lock().unwrap().received.push_back(SshEvent::Data(
        encode(&WireEnvelope::new(identity, request_id, operation)).unwrap(),
    ));
}
#[test]
fn malformed_and_foreign_identity_disconnect_without_application() {
    let (client, fake) = client();
    client.request(Operation::Capabilities, None).unwrap();
    let mut foreign = client.identity();
    foreign.epoch += 1;
    let frame = WireEnvelope::new(
        foreign,
        1,
        Operation::Error {
            code: ErrorCode::Io,
        },
    );
    fake.lock()
        .unwrap()
        .received
        .push_back(SshEvent::Data(encode(&frame).unwrap()));
    wait(|| !client.is_connected());
    assert!(client.poll_reply().is_none());
}
#[test]
fn bounded_control_and_terminal_queues_and_no_replay_on_detach() {
    let (client, fake) = client();
    fake.lock().unwrap().blocked = true;
    for _ in 0..MAX_IN_FLIGHT {
        client.request(Operation::Capabilities, None).unwrap();
    }
    assert_eq!(
        client.request(Operation::Capabilities, None),
        Err(ProtocolError::Limit)
    );
    let mut terminal = client.terminal_transport();
    for _ in 0..MAX_QUEUED_CHUNKS {
        terminal.write(b"private-input").unwrap();
    }
    assert!(matches!(
        terminal.write(b"overflow"),
        Err(PtyError::WouldBlock)
    ));
    terminal.detach().unwrap();
    assert!(matches!(terminal.write(b"late"), Err(PtyError::Closed)));
    fake.lock().unwrap().blocked = false;
    wait(|| fake.lock().unwrap().detached);
    assert!(fake.lock().unwrap().sent.is_empty());
    assert!(client.poll_reply().is_none());
}
#[test]
fn cumulative_duplicate_directory_batches_are_rejected() {
    let (client, fake) = client();
    let path = RemotePath::new(b"/project".to_vec()).unwrap();
    let id = client
        .request(Operation::List { path: path.clone() }, None)
        .unwrap();
    let op = Operation::Listed {
        path,
        entries: vec![DirectoryEntry {
            path: RemotePath::new(b"/project/file".to_vec()).unwrap(),
            kind: EntryKind::File,
        }],
        truncated: false,
        done: false,
    };
    let bytes = encode(&WireEnvelope::new(client.identity(), id, op)).unwrap();
    fake.lock()
        .unwrap()
        .received
        .push_back(SshEvent::Data([bytes.clone(), bytes].concat()));
    wait(|| !client.is_connected());
    assert!(client.poll_reply().is_none());
}
#[test]
fn newer_generation_terminal_output_does_not_drop_the_transport() {
    let (client, fake) = client();
    let mut identity = client.identity();
    identity.generation += 3;
    let frame = WireEnvelope::new(
        identity,
        9,
        Operation::TerminalOutput {
            data: Chunk::new(b"still-live".to_vec()).unwrap(),
            done: false,
        },
    );
    fake.lock()
        .unwrap()
        .received
        .push_back(SshEvent::Data(encode(&frame).unwrap()));
    let mut transport = client.terminal_transport();
    let mut seen = None;
    wait(|| {
        seen = transport.poll();
        seen.is_some()
    });
    assert!(client.is_connected());
    assert!(matches!(seen, Some(made_terminal::PtyEvent::Data(bytes)) if bytes == b"still-live"));
}

#[test]
fn path_outside_root_does_not_invalidate_the_transport() {
    let (client, fake) = client();
    let frame = WireEnvelope::new(
        client.identity(),
        4,
        Operation::Changed {
            path: RemotePath::new(b"/other".to_vec()).unwrap(),
        },
    );
    fake.lock()
        .unwrap()
        .received
        .push_back(SshEvent::Data(encode(&frame).unwrap()));
    thread::sleep(Duration::from_millis(30));
    assert!(client.is_connected());
    assert!(client.poll_reply().is_none());
}

/// A `WatchDir` acknowledgement completes its request; the pushes that follow
/// under the same id reach the reply queue, and only while they are current
/// and inside the root.
#[test]
fn directory_watch_pushes_after_the_acknowledgement_are_delivered() {
    let (client, fake) = client();
    let dir = RemotePath::new(b"/project/src".to_vec()).unwrap();
    let id = client
        .request(Operation::WatchDir { path: dir.clone() }, None)
        .unwrap();
    push(
        &fake,
        client.identity(),
        id,
        Operation::Changed { path: dir.clone() },
    );
    wait(|| client.poll_reply().is_some());

    let entry = RemotePath::new(b"/project/src/new.txt".to_vec()).unwrap();
    push(
        &fake,
        client.identity(),
        id,
        Operation::Changed {
            path: entry.clone(),
        },
    );
    push(&fake, client.identity(), id, Operation::GitChanged);
    let mut seen = Vec::new();
    wait(|| {
        while let Some(frame) = client.poll_reply() {
            seen.push(frame.operation);
        }
        seen.len() == 2
    });
    assert_eq!(seen[0], Operation::Changed { path: entry });
    assert_eq!(seen[1], Operation::GitChanged);

    // A push from another root generation, or one outside the root, is
    // dropped without disturbing the transport.
    let mut old = client.identity();
    old.generation = 2;
    push(&fake, old, id, Operation::GitChanged);
    push(
        &fake,
        client.identity(),
        id,
        Operation::Changed {
            path: RemotePath::new(b"/elsewhere/x".to_vec()).unwrap(),
        },
    );
    thread::sleep(Duration::from_millis(50));
    assert!(client.is_connected());
    assert!(client.poll_reply().is_none());
}

#[test]
fn reply_progress_accumulates_directory_batches_until_done() {
    let (client, fake) = client();
    let path = RemotePath::new(b"/project".to_vec()).unwrap();
    let id = client
        .request(Operation::List { path: path.clone() }, None)
        .unwrap();
    let first = Operation::Listed {
        path: path.clone(),
        entries: vec![DirectoryEntry {
            path: RemotePath::new(b"/project/a".to_vec()).unwrap(),
            kind: EntryKind::File,
        }],
        truncated: false,
        done: false,
    };
    let second = Operation::Listed {
        path,
        entries: vec![DirectoryEntry {
            path: RemotePath::new(b"/project/b".to_vec()).unwrap(),
            kind: EntryKind::File,
        }],
        truncated: false,
        done: true,
    };
    let bytes = [
        encode(&WireEnvelope::new(client.identity(), id, first)).unwrap(),
        encode(&WireEnvelope::new(client.identity(), id, second)).unwrap(),
    ]
    .concat();
    fake.lock()
        .unwrap()
        .received
        .push_back(SshEvent::Data(bytes));
    let mut replies = Vec::new();
    wait(|| {
        while let Some(frame) = client.poll_reply() {
            replies.push(frame);
        }
        replies.len() == 2
    });
    assert!(client.is_connected());
    assert!(matches!(
        replies[1].operation,
        Operation::Listed { done: true, .. }
    ));
}

fn push_output(fake: &Arc<Mutex<FakeState>>, identity: Identity, bytes: &[u8], done: bool) {
    let frame = WireEnvelope::new(
        identity,
        9,
        Operation::TerminalOutput {
            data: Chunk::new(bytes.to_vec()).unwrap(),
            done,
        },
    );
    fake.lock()
        .unwrap()
        .received
        .push_back(SshEvent::Data(encode(&frame).unwrap()));
}

#[test]
fn client_preserves_done_and_empty_poll_is_not_completion() {
    let (client, fake) = client();
    let mut transport = client.terminal_transport();
    assert!(transport.poll_output().is_none());
    assert!(!transport.resnapshot_complete());
    push_output(&fake, client.identity(), b"snap", false);
    let mut first = None;
    wait(|| {
        first = transport.poll_output();
        first.is_some()
    });
    assert_eq!(
        first,
        Some(TerminalFrame {
            bytes: b"snap".to_vec(),
            done: false,
        })
    );
    assert!(!transport.resnapshot_complete());
    assert!(transport.poll_output().is_none());
    assert!(!transport.resnapshot_complete());
    push_output(&fake, client.identity(), b"", true);
    let mut end = None;
    wait(|| {
        end = transport.poll_output();
        end.is_some()
    });
    assert_eq!(
        end,
        Some(TerminalFrame {
            bytes: Vec::new(),
            done: true,
        })
    );
    assert!(transport.resnapshot_complete());
    push_output(&fake, client.identity(), b"live", false);
    let mut live = None;
    wait(|| {
        live = transport.poll_output();
        live.is_some()
    });
    assert_eq!(
        live,
        Some(TerminalFrame {
            bytes: b"live".to_vec(),
            done: false,
        })
    );
    assert!(client.is_connected());
}

#[test]
fn second_done_true_is_not_applied() {
    let (client, fake) = client();
    let mut transport = client.terminal_transport();
    push_output(&fake, client.identity(), b"", true);
    wait(|| transport.resnapshot_complete());
    let _ = transport.poll_output();
    push_output(&fake, client.identity(), b"again", true);
    thread::sleep(Duration::from_millis(40));
    assert!(transport.poll_output().is_none());
    assert!(client.is_connected());
    assert!(transport.resnapshot_complete());
}

#[test]
fn late_replies_to_a_cancelled_request_are_dropped_and_the_attachment_stays() {
    let (client, fake) = client();
    let identity = client.identity();
    let root = RemotePath::new(b"/project".to_vec()).unwrap();
    let cancelled = client
        .request(Operation::List { path: root.clone() }, None)
        .unwrap();
    // The request has gone out; only then can its answer arrive late.
    wait(|| !fake.lock().unwrap().sent.is_empty());
    client.cancel_request(cancelled);
    // The listing was already on its way: every one of its frames arrives late.
    for done in [false, true] {
        push(
            &fake,
            identity.clone(),
            cancelled,
            Operation::Listed {
                path: root.clone(),
                entries: vec![DirectoryEntry {
                    path: RemotePath::new(b"/project/a".to_vec()).unwrap(),
                    kind: EntryKind::File,
                }],
                truncated: false,
                done,
            },
        );
    }
    // A later request is still answered, so the late frames were all read first.
    let next = client.request(Operation::Capabilities, None).unwrap();
    push(
        &fake,
        identity,
        next,
        Operation::Error {
            code: ErrorCode::Io,
        },
    );
    let mut answered = None;
    wait(|| {
        answered = answered.take().or_else(|| client.poll_reply());
        answered.is_some() || !client.is_connected()
    });
    assert!(
        client.is_connected(),
        "a late reply must not end the attachment"
    );
    assert_eq!(answered.map(|reply| reply.request_id), Some(next));
    assert!(
        client.poll_reply().is_none(),
        "late frames are not delivered"
    );
}

#[test]
fn a_reply_for_an_id_this_client_never_cancelled_still_ends_the_attachment() {
    let identity_of = |remote: &RemoteClient| remote.identity();
    let error = || Operation::Error {
        code: ErrorCode::Io,
    };
    // An id beyond everything issued so far.
    let (remote, fake) = client();
    let issued = remote.request(Operation::Capabilities, None).unwrap();
    push(&fake, identity_of(&remote), issued + 5, error());
    wait(|| !remote.is_connected());
    // An internal id no frame of this client ever carried.
    let (remote, fake) = client();
    remote.request(Operation::Capabilities, None).unwrap();
    push(&fake, identity_of(&remote), (1u64 << 63) + 40, error());
    wait(|| !remote.is_connected());
    // A second reply to a request that completed normally, not cancelled.
    let (remote, fake) = client();
    let completed = remote.request(Operation::Capabilities, None).unwrap();
    push(&fake, identity_of(&remote), completed, error());
    wait(|| remote.poll_reply().is_some());
    assert!(remote.is_connected());
    push(&fake, identity_of(&remote), completed, error());
    wait(|| !remote.is_connected());
}

#[test]
fn a_reply_delivered_with_the_end_of_the_stream_is_still_delivered() {
    let (client, fake) = client();
    let id = client.request(Operation::Close, None).unwrap();
    let closed = encode(&WireEnvelope::new(
        client.identity(),
        id,
        Operation::Closed {
            confirmed: true,
            write_continues: false,
        },
    ))
    .unwrap();
    // The data and the end arrive in the same pass of the client's thread.
    {
        let mut state = fake.lock().unwrap();
        state.received.push_back(SshEvent::Data(closed));
        state.received.push_back(SshEvent::Eof);
    }
    let mut reply = None;
    wait(|| {
        reply = reply.take().or_else(|| client.poll_reply());
        reply.is_some()
    });
    assert!(matches!(
        reply.map(|reply| reply.operation),
        Some(Operation::Closed {
            confirmed: true,
            ..
        })
    ));
    wait(|| !client.is_connected());
}

#[test]
fn heartbeat_is_not_stuck_behind_a_full_control_queue() {
    assert!(made_remote::client::heartbeat_ready(
        true,
        false,
        MAX_IN_FLIGHT,
        MAX_IN_FLIGHT
    ));
    assert!(!made_remote::client::heartbeat_ready(true, true, 0, 0));
    assert!(!made_remote::client::heartbeat_ready(false, false, 0, 0));
}

#[test]
fn reset_discards_late_correlated_replies_but_keeps_attach_snapshot() {
    let (client, fake) = client();
    let directory = RemotePath::new(b"/project".to_vec()).unwrap();
    let attach_id = client
        .request(
            Operation::Open {
                resume: None,
                directory,
                target: LaunchTarget::Shell,
                rows: 24,
                cols: 80,
                chat: false,
            },
            None,
        )
        .unwrap();
    // Encode before taking the fake stream's lock: `client.identity()` takes
    // the client state lock, which the I/O worker holds while it polls this
    // stream, so the opposite order deadlocks.
    let attached_frame = encode(&WireEnvelope::new(
        client.identity(),
        attach_id,
        Operation::Attached,
    ))
    .unwrap();
    fake.lock()
        .unwrap()
        .received
        .push_back(SshEvent::Data(attached_frame));
    let mut attached = false;
    wait(|| {
        while let Some(reply) = client.poll_reply() {
            attached |= matches!(reply.operation, Operation::Attached);
        }
        attached
    });

    let session_id = client.request(Operation::SessionState, None).unwrap();
    let git_id = client
        .request(
            Operation::GitRead {
                command: GitRead::Status,
            },
            None,
        )
        .unwrap();
    client.reset_pending().unwrap();

    let late_snapshot = WireEnvelope::new(
        client.identity(),
        session_id,
        Operation::SessionSnapshot {
            snapshot: snapshot(99),
        },
    );
    let late_git = WireEnvelope::new(
        client.identity(),
        git_id,
        Operation::GitResult {
            command: GitRead::Status,
            offset: 0,
            data: Chunk::new(b"late".to_vec()).unwrap(),
            done: true,
        },
    );
    let attach_snapshot = WireEnvelope::new(
        client.identity(),
        attach_id,
        Operation::SessionSnapshot {
            snapshot: snapshot(1),
        },
    );
    {
        let mut fake = fake.lock().unwrap();
        fake.received
            .push_back(SshEvent::Data(encode(&late_snapshot).unwrap()));
        fake.received
            .push_back(SshEvent::Data(encode(&late_git).unwrap()));
        fake.received
            .push_back(SshEvent::Data(encode(&attach_snapshot).unwrap()));
    }

    let mut sink = client.session_sink();
    let mut seen = Vec::new();
    wait(|| {
        while let Some(frame) = sink.poll() {
            seen.push(frame);
        }
        !seen.is_empty()
    });
    assert_eq!(seen.len(), 1);
    assert!(matches!(
        &seen[0].operation,
        Operation::SessionSnapshot { snapshot } if snapshot.revision == 1
    ));
    thread::sleep(Duration::from_millis(30));
    assert!(sink.poll().is_none());
    assert!(
        client.poll_reply().is_none(),
        "late correlated replies must still be discarded"
    );
    assert!(client.is_connected());
}

#[test]
fn current_attach_grok_pushes_reach_the_session_sink_without_consuming_the_attach() {
    let (client, fake) = client();
    let attach_id = attach(&client);
    let identity = client.identity();
    // The push arrives while the attach is still pending: it must reach the
    // owning session sink without being consumed as the attach reply.
    push(
        &fake,
        identity.clone(),
        attach_id,
        grok_event(GrokEventKind::Prompt, "s0"),
    );
    let mut sink = client.session_sink();
    let mut event = None;
    wait(|| {
        event = sink.poll();
        event.is_some()
    });
    assert!(matches!(
        event.map(|frame| frame.operation),
        Some(Operation::GrokEvent { .. })
    ));
    assert!(client.is_connected(), "a push must not consume the attach");
    // The pending attach still completes normally afterwards.
    push(&fake, identity, attach_id, Operation::Attached);
    let mut attached = false;
    wait(|| {
        while let Some(reply) = client.poll_reply() {
            attached |= matches!(reply.operation, Operation::Attached);
        }
        attached
    });
}

#[test]
fn unsolicited_grok_pushes_go_to_the_sink_and_grok_state_replies_stay_correlated() {
    let (client, fake) = client();
    let attach_id = attach(&client);
    push(&fake, client.identity(), attach_id, Operation::Attached);
    wait(|| client.poll_reply().is_some());
    // An unsolicited push rides the current attach id and reaches the sink.
    push(&fake, client.identity(), attach_id, grok_snapshot(7));
    let mut sink = client.session_sink();
    let mut pushed = None;
    wait(|| {
        pushed = sink.poll();
        pushed.is_some()
    });
    assert!(matches!(
        pushed.map(|frame| frame.operation),
        Some(Operation::GrokSnapshot { snapshot }) if snapshot.revision == 7
    ));
    // A reply to a pending GrokState request stays in the generic reply queue
    // where the owning workspace correlation (id map) consumes it; it never
    // appears as an unsolicited session event.
    let state = client.request(Operation::GrokState, None).unwrap();
    push(&fake, client.identity(), state, grok_snapshot(8));
    let mut correlated = None;
    wait(|| {
        while let Some(reply) = client.poll_reply() {
            if reply.request_id == state {
                correlated = Some(reply.operation);
            }
        }
        correlated.is_some()
    });
    assert!(matches!(
        correlated,
        Some(Operation::GrokSnapshot { snapshot }) if snapshot.revision == 8
    ));
    assert!(sink.poll().is_none(), "correlated replies own the id map");
}

fn sent_frames(fake: &Arc<Mutex<FakeState>>) -> Vec<WireEnvelope> {
    let sent = std::mem::take(&mut fake.lock().unwrap().sent);
    let mut decoder = FrameDecoder::new();
    let mut frames = Vec::new();
    let mut at = 0;
    while at < sent.len() {
        let (taken, frame) = decoder.push(&sent[at..]).unwrap();
        at += taken;
        frames.extend(frame);
    }
    frames
}

/// Ask for something and leave it half sent, so that what follows is queued.
fn stall(client: &RemoteClient, fake: &Arc<Mutex<FakeState>>) {
    fake.lock().unwrap().blocked = true;
    client.request(Operation::GrokState, None).unwrap();
    thread::sleep(Duration::from_millis(20));
}

fn retain(client: &RemoteClient) -> u64 {
    let owner = OwningRoot {
        generation: 1,
        path: RemotePath::new(b"/project".to_vec()).unwrap(),
    };
    client
        .request(Operation::RetainRoot { owner }, None)
        .unwrap()
}

/// Which root the server keeps is about the root change: it outlives the reset
/// the change makes, once and in order, while everything else goes.
#[test]
fn a_root_change_keeps_what_was_said_about_the_kept_root_in_order() {
    let (client, fake) = client();
    stall(&client, &fake);
    let git = || {
        client
            .request(
                Operation::GitRead {
                    command: GitRead::Status,
                },
                None,
            )
            .unwrap()
    };
    git();
    let first = retain(&client);
    git();
    let release = client.request(Operation::ReleaseRoot, None).unwrap();
    client.reset_pending().unwrap();
    let second = retain(&client);
    client.reset_pending().unwrap();
    let next = RemotePath::new(b"/next".to_vec()).unwrap();
    let select = client
        .request(Operation::RootSelect { path: next.clone() }, Some(&next))
        .unwrap();
    fake.lock().unwrap().blocked = false;
    let mut ids = Vec::new();
    wait(|| {
        ids.extend(sent_frames(&fake).into_iter().map(|f| f.request_id));
        ids.contains(&select)
    });
    assert_eq!(ids[1..], [first, release, second, select]);

    // Their answers are taken, refused or not, and one that is already there
    // outlives a change.
    push(&fake, client.identity(), first, Operation::Ack);
    push(
        &fake,
        client.identity(),
        second,
        Operation::Error {
            code: ErrorCode::Unauthorized,
        },
    );
    thread::sleep(Duration::from_millis(30));
    client.reset_pending().unwrap();
    push(&fake, client.identity(), release, Operation::Ack);
    let mut answered = Vec::new();
    wait(|| {
        answered.extend(std::iter::from_fn(|| client.poll_reply()));
        answered.len() == 3
    });
    let answers: Vec<_> = answered
        .iter()
        .map(|reply| (reply.request_id, reply.operation.clone()))
        .collect();
    assert_eq!(
        answers,
        [
            (first, Operation::Ack),
            (
                second,
                Operation::Error {
                    code: ErrorCode::Unauthorized
                }
            ),
            (release, Operation::Ack),
        ]
    );
    assert!(client.is_connected());
}

/// A server that refuses a root request as stale names its generation: what
/// selects the next root goes out under it, and nothing else does, until that
/// root is set. The server never saw this client's answer to the last one.
#[test]
fn only_what_selects_a_root_goes_out_under_the_generation_the_server_named() {
    let (client, fake) = client();
    let root = RemotePath::new(b"/project".to_vec()).unwrap();
    let next = RemotePath::new(b"/next".to_vec()).unwrap();
    let validate = || {
        client
            .request(Operation::RootValidate { path: root.clone() }, Some(&root))
            .unwrap()
    };
    let named = |generation: u64| Identity {
        generation,
        ..client.identity()
    };
    let stale = Operation::Error {
        code: ErrorCode::Stale,
    };
    let mut resolver = client.root_resolver();
    let mut refused = |id: u64, generation: u64| {
        push(&fake, named(generation), id, stale.clone());
        let mut resolution = None;
        wait(|| {
            resolution = resolver.poll();
            resolution.is_some()
        });
        let resolution = resolution.unwrap();
        assert_eq!(resolution.request_id, id);
        assert_eq!(resolution.result, Err(ErrorCode::Stale));
        resolution.generation
    };
    let generations = |fake: &Arc<Mutex<FakeState>>, count: usize| {
        let mut sent = Vec::new();
        wait(|| {
            sent.extend(sent_frames(fake));
            sent.len() >= count
        });
        sent.into_iter()
            .map(|frame| frame.identity.generation)
            .collect::<Vec<_>>()
    };
    let ask = || {
        retain(&client);
        client.request(Operation::ReleaseRoot, None).unwrap();
        client
            .request(Operation::RootSelect { path: next.clone() }, Some(&next))
            .unwrap();
        let select = validate() - 1;
        client
            .request(Operation::List { path: root.clone() }, None)
            .unwrap();
        select
    };
    // An older server names the generation it was asked under.
    let id = validate();
    assert_eq!(refused(id, 1), 1);
    // A read refused as stale names nothing that is used.
    let list = client
        .request(Operation::List { path: root.clone() }, None)
        .unwrap();
    push(&fake, named(9), list, stale.clone());
    wait(|| client.poll_reply().is_some());
    generations(&fake, 2);
    ask();
    assert_eq!(generations(&fake, 5), [1; 5]);
    let id = validate();
    assert_eq!(refused(id, 4), 4);
    generations(&fake, 1);
    // The reset a root change makes keeps it.
    client.reset_pending().unwrap();
    let select = ask();
    assert_eq!(generations(&fake, 5), [4, 4, 4, 1, 1]);
    assert_eq!(client.identity().generation, 1);
    // The answer to one of them is this client's, like any other.
    push(&fake, named(4), select - 1, Operation::Ack);
    let mut answer = None;
    wait(|| {
        answer = client.poll_reply();
        answer.is_some()
    });
    let answer = answer.unwrap();
    assert_eq!(answer.request_id, select - 1);
    assert_eq!(answer.identity.generation, 1);
    push(
        &fake,
        named(4),
        select,
        Operation::RootResult {
            requested: next.clone(),
            path: next.clone(),
            generation: 5,
        },
    );
    let mut resolver = client.root_resolver();
    let mut resolution = None;
    wait(|| {
        resolution = resolver.poll();
        resolution.is_some()
    });
    client
        .set_root(next.clone(), resolution.unwrap().generation)
        .unwrap();
    // One that is behind is not believed.
    let id = client
        .request(Operation::RootValidate { path: next.clone() }, Some(&next))
        .unwrap();
    assert_eq!(refused(id, 4), 5);
    retain(&client);
    client
        .request(Operation::List { path: next.clone() }, None)
        .unwrap();
    assert_eq!(generations(&fake, 3), [5, 5, 5]);
    assert!(client.is_connected());
}

/// A close keeps nothing: what was said about the kept root, sent or not and
/// in every slot there is, neither waits before it nor takes its room.
#[test]
fn a_full_window_of_kept_roots_neither_delays_nor_blocks_the_close() {
    let (client, fake) = client();
    // Sent and never answered.
    retain(&client);
    wait(|| !sent_frames(&fake).is_empty());
    stall(&client, &fake);
    while client.request(Operation::ReleaseRoot, None).is_ok() {}
    client.reset_pending().unwrap();
    for _ in 0..MAX_IN_FLIGHT {
        let _ = client.request(Operation::ReleaseRoot, None);
    }
    assert_eq!(
        client.request(Operation::ReleaseRoot, None),
        Err(ProtocolError::Limit)
    );
    client.reset_for_close().unwrap();
    let close = client.request(Operation::Close, None).unwrap();
    fake.lock().unwrap().blocked = false;
    let mut sent = Vec::new();
    wait(|| {
        sent.extend(sent_frames(&fake));
        sent.iter().any(|frame| frame.request_id == close)
    });
    let between: Vec<_> = sent.iter().map(|frame| &frame.operation).collect();
    assert_eq!(
        between,
        [&Operation::GrokState, &Operation::Close],
        "nothing but what was being sent goes before it"
    );
}

/// A close lets what the user confirmed go first: queued writes stay, once and
/// in order; what reads, what a save only begins and what is said about the
/// kept root goes. Close finds room behind a full queue.
#[test]
fn a_close_lets_queued_writes_go_first() {
    let folder = RemotePath::new(b"/project".to_vec()).unwrap();
    let create = |name: &str| Operation::FileCreate {
        folder: folder.clone(),
        name: name.to_owned(),
        directory: false,
    };
    let (client, fake) = client();
    stall(&client, &fake);
    client.request(Operation::BranchRead, None).unwrap();
    client.request(create("a"), None).unwrap();
    retain(&client);
    client.request(Operation::WriteQuery, None).unwrap();
    client
        .request(
            Operation::SaveChunk {
                save_id: 1,
                offset: 0,
                data: Chunk::new(b"x".to_vec()).unwrap(),
            },
            None,
        )
        .unwrap();
    client
        .request(Operation::SaveCommit { save_id: 1 }, None)
        .unwrap();
    client.request(Operation::ReleaseRoot, None).unwrap();
    client.reset_for_close().unwrap();
    while client.request(create("more"), None).is_ok() {}
    let close = client.request(Operation::Close, None).unwrap();
    // There is room for the close alone.
    assert_eq!(
        client.request(create("late"), None),
        Err(ProtocolError::Limit)
    );
    fake.lock().unwrap().blocked = false;
    let mut sent = Vec::new();
    wait(|| {
        sent.extend(sent_frames(&fake));
        sent.iter().any(|frame| frame.request_id == close)
    });
    assert_eq!(sent[0].operation, Operation::GrokState);
    assert_eq!(sent[1].operation, create("a"));
    assert_eq!(sent[2].operation, Operation::SaveCommit { save_id: 1 });
    let (last, more) = sent[3..].split_last().unwrap();
    assert_eq!(last.operation, Operation::Close);
    assert!(more.iter().all(|frame| frame.operation == create("more")));
    assert!(!more.is_empty());
    // An answer to what was asked before is drained.
    push(&fake, client.identity(), sent[1].request_id, Operation::Ack);
    push(
        &fake,
        client.identity(),
        close,
        Operation::Closed {
            confirmed: true,
            write_continues: false,
        },
    );
    let mut answers = Vec::new();
    wait(|| {
        answers.extend(std::iter::from_fn(|| client.poll_reply()));
        !answers.is_empty()
    });
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].request_id, close);
}

#[test]
fn after_reset_only_current_attach_grok_pushes_bypass_the_discard_window() {
    let (client, fake) = client();
    let attach_id = attach(&client);
    push(&fake, client.identity(), attach_id, Operation::Attached);
    wait(|| client.poll_reply().is_some());
    let session = client.request(Operation::SessionState, None).unwrap();
    let grok_state = client.request(Operation::GrokState, None).unwrap();
    client.reset_pending().unwrap();
    // Late correlated GrokState replies and old session snapshots stay
    // discarded.
    push(&fake, client.identity(), grok_state, grok_snapshot(9));
    push(
        &fake,
        client.identity(),
        session,
        Operation::SessionSnapshot {
            snapshot: snapshot(99),
        },
    );
    // The current attach remains the authorized source for Grok pushes.
    push(
        &fake,
        client.identity(),
        attach_id,
        grok_event(GrokEventKind::SessionStart, "s1"),
    );
    let mut sink = client.session_sink();
    let mut seen = Vec::new();
    wait(|| {
        while let Some(frame) = sink.poll() {
            seen.push(frame);
        }
        !seen.is_empty()
    });
    assert_eq!(seen.len(), 1, "only the current-attach push survives");
    assert!(matches!(
        &seen[0].operation,
        Operation::GrokEvent { event } if event.session_id == "s1"
    ));
    thread::sleep(Duration::from_millis(30));
    assert!(sink.poll().is_none());
    assert!(
        client.poll_reply().is_none(),
        "late correlated replies must still be discarded"
    );
    assert!(client.is_connected());
}

#[test]
fn new_attach_replaces_the_grok_source_and_failure_clears_it() {
    let (client, fake) = client();
    let first = attach(&client);
    push(&fake, client.identity(), first, Operation::Attached);
    wait(|| client.poll_reply().is_some());
    // A failed attach clears the authorized source: a later push riding that
    // id is discarded, not delivered.
    let failed = client
        .request(Operation::Attach { rows: 24, cols: 80 }, None)
        .unwrap();
    push(
        &fake,
        client.identity(),
        failed,
        Operation::Error {
            code: ErrorCode::Unavailable,
        },
    );
    let mut failure_seen = false;
    wait(|| {
        while let Some(reply) = client.poll_reply() {
            failure_seen |= reply.request_id == failed;
        }
        failure_seen
    });
    client.reset_pending().unwrap();
    push(
        &fake,
        client.identity(),
        failed,
        grok_event(GrokEventKind::Prompt, "late"),
    );
    let mut sink = client.session_sink();
    thread::sleep(Duration::from_millis(40));
    assert!(
        sink.poll().is_none(),
        "a failed attach must not remain an authorized Grok source"
    );
    // A new attach replaces the source: only its id delivers after the reset.
    let second = client
        .request(Operation::Attach { rows: 24, cols: 80 }, None)
        .unwrap();
    push(&fake, client.identity(), second, Operation::Attached);
    wait(|| client.poll_reply().is_some());
    client.reset_pending().unwrap();
    push(
        &fake,
        client.identity(),
        first,
        grok_event(GrokEventKind::Prompt, "old"),
    );
    push(
        &fake,
        client.identity(),
        second,
        grok_event(GrokEventKind::Prompt, "new"),
    );
    let mut seen = Vec::new();
    wait(|| {
        while let Some(frame) = sink.poll() {
            seen.push(frame);
        }
        !seen.is_empty()
    });
    assert_eq!(seen.len(), 1);
    assert!(matches!(
        &seen[0].operation,
        Operation::GrokEvent { event } if event.session_id == "new"
    ));
}

#[test]
fn root_port_never_consults_host_filesystem() {
    let (client, fake) = client();
    let mut root = client.root_resolver();
    let path = RemotePath::new(b"/certainly-not-a-host-directory".to_vec()).unwrap();
    root.resolve(RootRequest {
        identity: client.identity(),
        request_id: 1,
        path: path.clone(),
        select: true,
    })
    .unwrap();
    let result = WireEnvelope::new(
        client.identity(),
        1,
        Operation::RootResult {
            requested: path.clone(),
            path: path.clone(),
            generation: 2,
        },
    );
    fake.lock()
        .unwrap()
        .received
        .push_back(SshEvent::Data(encode(&result).unwrap()));
    let mut received = None;
    wait(|| {
        received = root.poll();
        received.is_some()
    });
    assert_eq!(received.unwrap().result, Ok(path));
}

#[test]
fn terminal_output_wakes_the_ui_without_a_poll() {
    let (client, fake) = client();
    let woken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = woken.clone();
    client.set_wake(move || {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    let frame = WireEnvelope::new(
        client.identity(),
        9,
        Operation::TerminalOutput {
            data: Chunk::new(b"frame".to_vec()).unwrap(),
            done: false,
        },
    );
    fake.lock()
        .unwrap()
        .received
        .push_back(SshEvent::Data(encode(&frame).unwrap()));
    wait(|| woken.load(std::sync::atomic::Ordering::SeqCst) > 0);
    client.disconnect();
    let before = woken.load(std::sync::atomic::Ordering::SeqCst);
    wait(|| woken.load(std::sync::atomic::Ordering::SeqCst) > before);
}

fn claude_snapshot(revision: u64) -> ClaudeSessionSnapshot {
    ClaudeSessionSnapshot {
        revision,
        hooks_available: true,
        sessions: Vec::new(),
    }
}

#[test]
fn claude_pushes_reach_the_session_sink_and_claude_state_replies_stay_correlated() {
    let (client, fake) = client();
    let attach_id = attach(&client);
    // A push riding the still-pending attach id reaches the sink without
    // consuming the attach.
    push(
        &fake,
        client.identity(),
        attach_id,
        Operation::ClaudeEvent {
            snapshot: claude_snapshot(1),
        },
    );
    let mut sink = client.session_sink();
    let mut first = None;
    wait(|| {
        first = sink.poll();
        first.is_some()
    });
    assert!(matches!(
        first.map(|frame| frame.operation),
        Some(Operation::ClaudeEvent { snapshot }) if snapshot.revision == 1
    ));
    assert!(client.is_connected(), "a push must not consume the attach");
    push(&fake, client.identity(), attach_id, Operation::Attached);
    let mut attached = false;
    wait(|| {
        while let Some(reply) = client.poll_reply() {
            attached |= matches!(reply.operation, Operation::Attached);
        }
        attached
    });
    // A listing push rides the attach id too.
    push(
        &fake,
        client.identity(),
        attach_id,
        Operation::ClaudeListing {
            listing: ClaudeListingResult {
                revision: 2,
                background: Vec::new(),
            },
        },
    );
    let mut listing = None;
    wait(|| {
        listing = sink.poll();
        listing.is_some()
    });
    assert!(matches!(
        listing.map(|frame| frame.operation),
        Some(Operation::ClaudeListing { listing }) if listing.revision == 2
    ));
    // The deferred reply to ClaudeState is a correlated reply, never a push.
    let state = client.request(Operation::ClaudeState, None).unwrap();
    push(
        &fake,
        client.identity(),
        state,
        Operation::ClaudeSnapshot {
            snapshot: claude_snapshot(3),
        },
    );
    let mut correlated = None;
    wait(|| {
        while let Some(reply) = client.poll_reply() {
            if reply.request_id == state {
                correlated = Some(reply.operation);
            }
        }
        correlated.is_some()
    });
    assert!(matches!(
        correlated,
        Some(Operation::ClaudeSnapshot { snapshot }) if snapshot.revision == 3
    ));
    assert!(
        sink.poll().is_none(),
        "correlated replies own their request"
    );
    // A trigger is acknowledged like any other bounded request.
    let trigger = client.request(Operation::ClaudeTrigger, None).unwrap();
    push(&fake, client.identity(), trigger, Operation::Ack);
    let mut acked = false;
    wait(|| {
        while let Some(reply) = client.poll_reply() {
            acked |= reply.request_id == trigger && matches!(reply.operation, Operation::Ack);
        }
        acked
    });
    assert!(client.is_connected());
}

#[test]
fn after_reset_only_current_attach_claude_pushes_bypass_the_discard_window() {
    let (client, fake) = client();
    let attach_id = attach(&client);
    push(&fake, client.identity(), attach_id, Operation::Attached);
    wait(|| client.poll_reply().is_some());
    let state = client.request(Operation::ClaudeState, None).unwrap();
    client.reset_pending().unwrap();
    // A late reply to a discarded ClaudeState stays discarded.
    push(
        &fake,
        client.identity(),
        state,
        Operation::ClaudeSnapshot {
            snapshot: claude_snapshot(9),
        },
    );
    push(
        &fake,
        client.identity(),
        attach_id,
        Operation::ClaudeEvent {
            snapshot: claude_snapshot(10),
        },
    );
    let mut sink = client.session_sink();
    let mut seen = Vec::new();
    wait(|| {
        while let Some(frame) = sink.poll() {
            seen.push(frame);
        }
        !seen.is_empty()
    });
    assert_eq!(seen.len(), 1, "only the current-attach push survives");
    assert!(matches!(
        &seen[0].operation,
        Operation::ClaudeEvent { snapshot } if snapshot.revision == 10
    ));
    thread::sleep(Duration::from_millis(30));
    assert!(sink.poll().is_none());
    assert!(client.poll_reply().is_none());
    assert!(client.is_connected());
}

/// A manual sync the user started goes out once before a close; an automatic
/// fetch is the client's own and goes with the tab. Nothing is sent again on a
/// later connection: a new epoch is a new client.
#[test]
fn a_close_sends_a_queued_manual_sync_once_and_drops_an_automatic_fetch() {
    use made_remote::git_sync::SyncOp;
    let manual = Operation::SyncStart {
        op: SyncOp::Push,
        automatic_bound_secs: None,
    };
    let automatic = Operation::SyncStart {
        op: SyncOp::Fetch,
        automatic_bound_secs: Some(120),
    };
    let (client, fake) = client();
    stall(&client, &fake);
    client.request(automatic.clone(), None).unwrap();
    client.request(manual.clone(), None).unwrap();
    client
        .request(Operation::SyncStatus { sync_id: 4 }, None)
        .unwrap();
    client.reset_for_close().unwrap();
    let close = client.request(Operation::Close, None).unwrap();
    fake.lock().unwrap().blocked = false;
    let mut sent = Vec::new();
    wait(|| {
        sent.extend(sent_frames(&fake));
        sent.iter().any(|frame| frame.request_id == close)
    });
    let operations: Vec<_> = sent.iter().map(|frame| frame.operation.clone()).collect();
    assert_eq!(
        operations,
        vec![Operation::GrokState, manual.clone(), Operation::Close]
    );
    // The connection is lost before any answer: nothing is retried.
    client.disconnect();
    wait(|| fake.lock().unwrap().detached);
    thread::sleep(Duration::from_millis(50));
    assert!(sent_frames(&fake).is_empty());
}

#[test]
fn a_background_reply_goes_to_its_waiter_and_neither_queues_nor_wakes() {
    if isolated_home::isolated("a_background_reply_goes_to_its_waiter_and_neither_queues_nor_wakes")
    {
        return;
    }
    let (client, fake) = client();
    let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = wakes.clone();
    client.set_delivery_wake(move |_| {
        seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    let reply = client.request_background(Operation::Capabilities).unwrap();
    let mut request_id = None;
    wait(|| {
        request_id = sent_frames(&fake).last().map(|frame| frame.request_id);
        request_id.is_some()
    });
    let request_id = request_id.unwrap();
    assert_eq!(
        reply.wait(Duration::from_millis(10)),
        BackgroundAnswer::Waiting
    );
    push(
        &fake,
        client.identity(),
        request_id,
        Operation::Error {
            code: ErrorCode::Io,
        },
    );
    assert_eq!(
        reply.wait(Duration::from_secs(2)),
        BackgroundAnswer::Replied(Box::new(Operation::Error {
            code: ErrorCode::Io
        }))
    );
    assert!(client.poll_reply().is_none(), "not queued for the window");
    assert_eq!(
        wakes.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no wake"
    );
    // A request the connection loses is answered as lost, not left waiting.
    let lost = client.request_background(Operation::Capabilities).unwrap();
    client.disconnect();
    assert_eq!(lost.wait(Duration::from_secs(2)), BackgroundAnswer::Lost);
}

#[test]
fn a_root_change_cancels_a_background_request_and_a_disconnect_loses_it() {
    if isolated_home::isolated(
        "a_root_change_cancels_a_background_request_and_a_disconnect_loses_it",
    ) {
        return;
    }
    let (client, _fake) = client();
    let before = client.reset_count();
    let reply = client.request_background(Operation::Capabilities).unwrap();
    client.reset_pending().unwrap();
    assert_eq!(reply.wait(Duration::from_secs(2)), BackgroundAnswer::Lost);
    assert!(client.is_connected(), "the connection is alive");
    assert_eq!(client.reset_count(), before + 1, "a root change is counted");
    // A real disconnect is not a root change.
    let reply = client.request_background(Operation::Capabilities).unwrap();
    client.disconnect();
    assert_eq!(reply.wait(Duration::from_secs(2)), BackgroundAnswer::Lost);
    assert!(!client.is_connected());
    assert_eq!(client.reset_count(), before + 1, "a disconnect is not");
}
