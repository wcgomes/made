use made_remote::git_worktree::WorktreeRemoval;
use made_remote::*;

#[test]
fn terminal_output_done_is_required_and_empty_false_is_malformed() {
    assert_eq!(PROTOCOL_MAJOR, 1);
    assert!(
        serde_json::from_str::<Operation>(r#"{"op":"TerminalOutput","data":{"data":""}}"#).is_err()
    );
    assert!(serde_json::from_str::<Operation>(r#"{"op":"Snapshot","data":{"bytes":""}}"#).is_err());
    let empty_false = frame(Operation::TerminalOutput {
        data: Chunk::new(Vec::new()).unwrap(),
        done: false,
    });
    assert_eq!(empty_false.validate(), Err(ProtocolError::Malformed));
    assert!(encode(&empty_false).is_err());
    let empty_true = frame(Operation::TerminalOutput {
        data: Chunk::new(Vec::new()).unwrap(),
        done: true,
    });
    empty_true.validate().unwrap();
    let encoded = encode(&empty_true).unwrap();
    let mut decoder = FrameDecoder::new();
    let (_, parsed) = decoder.push(&encoded).unwrap();
    assert_eq!(
        parsed.unwrap().operation,
        Operation::TerminalOutput {
            data: Chunk::new(Vec::new()).unwrap(),
            done: true,
        }
    );
}

#[test]
fn posix_bytes_are_lossless_bounded_and_never_repaired() {
    for bytes in [
        b"relative".as_slice(),
        b"/a/../b",
        b"/a/./b",
        b"/nul\0",
        b"//ambiguous",
        b"/trailing/",
        b"/a//b",
    ] {
        assert!(RemotePath::new(bytes).is_err(), "accepted malformed path");
    }
    assert!(RemotePath::new(vec![b'/'; MAX_PATH_BYTES + 1]).is_err());
    let path = RemotePath::new(b"/raw-\xff".as_slice()).unwrap();
    assert_eq!(path.as_bytes(), b"/raw-\xff");
    assert!(path.to_utf8().is_err());
    assert_eq!(
        RemotePath::new(b"/control\n".as_slice())
            .unwrap()
            .as_bytes(),
        b"/control\n"
    );
    assert_eq!(
        serde_json::from_slice::<RemotePath>(&serde_json::to_vec(&path).unwrap()).unwrap(),
        path
    );
    assert!(!RemotePath::new(b"/project2/a".as_slice())
        .unwrap()
        .is_within(&RemotePath::new(b"/project".as_slice()).unwrap()));
    assert!(serde_json::from_str::<RemotePath>("[114]").is_err());
    assert!(!format!("{path:?}").contains("raw"));
}

fn frame(operation: Operation) -> WireEnvelope {
    WireEnvelope::new(
        Identity {
            authority: AuthorityId([1; 16]),
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        },
        1,
        operation,
    )
}
fn path(raw: &str) -> RemotePath {
    RemotePath::new(raw.as_bytes()).unwrap()
}

#[test]
fn codec_handles_fragments_concatenation_and_truncation() {
    let original = frame(Operation::Heartbeat);
    let bytes = encode(&original).unwrap();
    for split in 0..bytes.len() {
        let mut decoder = FrameDecoder::new();
        assert!(decoder.push(&bytes[..split]).unwrap().1.is_none());
        assert!(decoder.finish().is_err() || split == 0);
        assert_eq!(
            decoder.push(&bytes[split..]).unwrap().1,
            Some(original.clone())
        );
        assert!(decoder.finish().is_ok());
    }
    let joined = [bytes.clone(), bytes.clone()].concat();
    let mut decoder = FrameDecoder::new();
    let (used, result) = decoder.push(&joined).unwrap();
    assert_eq!(used, bytes.len());
    assert_eq!(result, Some(original.clone()));
    assert_eq!(decoder.push(&joined[used..]).unwrap().1, Some(original));
}

#[test]
fn rejects_hostile_frames_versions_routing_and_closed_verbs() {
    let mut decoder = FrameDecoder::new();
    assert_eq!(
        decoder.push(&((MAX_FRAME_BYTES + 1) as u32).to_be_bytes()),
        Err(ProtocolError::Limit)
    );
    assert!(FrameDecoder::new().push(&0u32.to_be_bytes()).is_err());
    assert!(FrameDecoder::new().push(b"\0\0\0\x01{").is_err());
    let mut request = frame(Operation::List {
        path: path("/root"),
    });
    let mut reply = request.clone();
    reply.operation = Operation::Listed {
        path: path("/root"),
        entries: vec![DirectoryEntry {
            path: path("/outside"),
            kind: EntryKind::File,
        }],
        truncated: false,
        done: true,
    };
    assert!(reply.validate_reply(&request).is_err());
    reply.operation = Operation::Listed {
        path: path("/root"),
        entries: vec![DirectoryEntry {
            path: path("/root/file"),
            kind: EntryKind::File,
        }],
        truncated: false,
        done: true,
    };
    assert!(reply.validate_reply(&request).is_ok());
    for field in 0..5 {
        let mut hostile = reply.clone();
        match field {
            0 => hostile.identity.authority = AuthorityId([2; 16]),
            1 => hostile.identity.tab = TabCapability::random().unwrap(),
            2 => hostile.identity.epoch += 1,
            3 => hostile.identity.generation += 1,
            _ => hostile.request_id += 1,
        }
        assert_eq!(
            hostile.validate_reply(&request),
            Err(ProtocolError::Identity)
        );
    }
    reply.operation = Operation::TerminalInput {
        data: Chunk::new(b"secret command".to_vec()).unwrap(),
    };
    assert_eq!(
        reply.validate_reply(&request),
        Err(ProtocolError::UnexpectedResponse)
    );
    request.major = 2;
    assert_eq!(encode(&request), Err(ProtocolError::Version));
    request.major = 1;
    request.request_id = 0;
    assert!(encode(&request).is_err());
    request.request_id = 1;
    request.identity.epoch = 0;
    assert!(encode(&request).is_err());
    assert!(serde_json::from_str::<Operation>(r#"{"op":"Exec","command":"whoami"}"#).is_err());
    assert!(serde_json::from_str::<Operation>(r#"{"op":"Heartbeat","extra":true}"#).is_err());
}

#[test]
fn chunks_uploads_preview_and_debug_are_bounded() {
    assert!(Chunk::new(vec![0; MAX_CHUNK_BYTES + 1]).is_err());
    let chunk = Chunk::new(vec![255; MAX_CHUNK_BYTES]).unwrap();
    assert!(
        encode(&frame(Operation::TerminalOutput {
            data: chunk.clone(),
            done: false,
        }))
        .unwrap()
        .len()
            <= MAX_FRAME_BYTES + 4
    );
    assert!(UploadProgress::new(0).is_err());
    assert!(UploadProgress::new(MAX_UPLOAD_BYTES + 1).is_err());
    let mut upload = UploadProgress::new(4).unwrap();
    let two = Chunk::new(vec![1, 2]).unwrap();
    assert!(upload.append(1, &two).is_err());
    assert!(upload.commit().is_err());
    upload.append(0, &two).unwrap();
    assert!(upload.append(0, &two).is_err());
    assert!(upload.append(u64::MAX, &two).is_err());
    assert_eq!(upload.received(), 2);
    upload.append(2, &two).unwrap();
    upload.commit().unwrap();
    assert!(upload.append(4, &two).is_err());
    assert!(frame(Operation::PreviewResult {
        path: path("/root"),
        kind: PreviewKind::Text,
        offset: MAX_PREVIEW_BYTES,
        data: two,
        done: true
    })
    .validate()
    .is_err());
    assert!(frame(Operation::TerminalResize { rows: 0, cols: 80 })
        .validate()
        .is_err());
    let secret = frame(Operation::TerminalInput {
        data: Chunk::new(b"private payload".to_vec()).unwrap(),
    });
    let debug = format!("{secret:?}");
    assert!(!debug.contains("private payload"));
    assert!(debug.contains("TabCapability(<redacted>)"));
}

#[test]
fn request_paths_require_current_root_or_exact_transition_grant() {
    let root = path("/project");
    let outside = path("/elsewhere");
    assert!(frame(Operation::List {
        path: outside.clone()
    })
    .validate_request(&root, Some(&outside))
    .is_err());
    assert!(frame(Operation::RootSelect {
        path: outside.clone()
    })
    .validate_request(&root, None)
    .is_err());
    assert!(frame(Operation::RootSelect {
        path: outside.clone()
    })
    .validate_request(&root, Some(&outside))
    .is_ok());
    assert!(frame(Operation::Preview {
        path: path("/project/file"),
        grant: None,
    })
    .validate_request(&root, None)
    .is_ok());
    assert!(frame(Operation::Preview {
        path: path("/project-other/file"),
        grant: None,
    })
    .validate_request(&root, None)
    .is_err());
    assert!(frame(Operation::Ack).validate_request(&root, None).is_err());
}

#[test]
fn root_resolution_correlates_requested_path_and_new_generation() {
    let request = frame(Operation::RootSelect {
        path: path("/selected-link"),
    });
    let mut reply = request.clone();
    reply.operation = Operation::RootResult {
        requested: path("/selected-link"),
        path: path("/canonical-target"),
        generation: 2,
    };
    assert!(reply.validate_reply(&request).is_ok());
    reply.operation = Operation::RootResult {
        requested: path("/other"),
        path: path("/canonical-target"),
        generation: 2,
    };
    assert!(reply.validate_reply(&request).is_err());
    reply.operation = Operation::RootResult {
        requested: path("/selected-link"),
        path: path("/canonical-target"),
        generation: 1,
    };
    assert!(reply.validate_reply(&request).is_err());
}

#[test]
fn decoder_validates_version_fields_and_chunk_bounds_on_receive() {
    fn wire(payload: &[u8]) -> Vec<u8> {
        [(payload.len() as u32).to_be_bytes().as_slice(), payload].concat()
    }
    let mut original = frame(Operation::Heartbeat);
    original.major = 99;
    assert_eq!(
        FrameDecoder::new().push(&wire(&serde_json::to_vec(&original).unwrap())),
        Err(ProtocolError::Version)
    );
    original.major = 1;
    original.identity.generation = 0;
    assert_eq!(
        FrameDecoder::new().push(&wire(&serde_json::to_vec(&original).unwrap())),
        Err(ProtocolError::Identity)
    );
    original.identity.generation = 1;
    let mut json = serde_json::to_value(&original).unwrap();
    json["unexpected"] = serde_json::json!(true);
    assert!(FrameDecoder::new()
        .push(&wire(&serde_json::to_vec(&json).unwrap()))
        .is_err());
    assert!(serde_json::from_value::<Chunk>(serde_json::json!("!not base64!")).is_err());
    assert!(serde_json::from_value::<Chunk>(serde_json::json!(
        "A".repeat(MAX_CHUNK_BYTES.div_ceil(3) * 4 + 4)
    ))
    .is_err());
    assert!(serde_json::from_str::<Operation>(
        r#"{"op":"TerminalInput","data":{"data":"","argv":[]}}"#
    )
    .is_err());
}

#[test]
fn listings_are_direct_children_unique_and_frame_bounded() {
    let entry = DirectoryEntry {
        path: path("/root/file"),
        kind: EntryKind::File,
    };
    let listed = |entries| {
        frame(Operation::Listed {
            path: path("/root"),
            entries,
            truncated: false,
            done: true,
        })
    };
    assert!(listed(vec![entry.clone(), entry.clone()])
        .validate()
        .is_err());
    assert!(listed(vec![DirectoryEntry {
        path: path("/root/deep/file"),
        ..entry.clone()
    }])
    .validate()
    .is_err());
    assert!(listed(vec![entry; MAX_LIST_BATCH + 1]).validate().is_err());
    let entries = (0..MAX_LIST_BATCH)
        .map(|i| DirectoryEntry {
            path: path(&format!("/root/{i}{}", "x".repeat(3000))),
            kind: EntryKind::File,
        })
        .collect();
    assert_eq!(encode(&listed(entries)), Err(ProtocolError::Limit));
}

#[test]
fn hostile_text_preview_cannot_bypass_utf8_or_binary_classification() {
    let preview = |offset, data| {
        frame(Operation::PreviewResult {
            path: path("/root/file"),
            kind: PreviewKind::Text,
            offset,
            data: Chunk::new(data).unwrap(),
            done: true,
        })
    };
    assert!(preview(0, vec![0xff]).validate().is_ok());
    let request = frame(Operation::Preview {
        path: path("/root/file"),
        grant: None,
    });
    let mut progress = ReplyProgress::new(request.clone()).unwrap();
    assert!(progress
        .accept(&response(&request, preview(0, vec![0xff]).operation))
        .is_err());
    assert!(preview(0, b"looks-text\0binary".to_vec())
        .validate()
        .is_err());
    // Preserve the existing shared preview classifier's 8192-byte sniff window.
    assert!(preview(8192, vec![0]).validate().is_ok());
}

#[test]
fn completed_upload_path_cannot_inject_terminal_control_or_newline() {
    for raw in [
        "/private/clipboard-image\n.png",
        "/private/clipboard-\u{1b}[31m.png",
    ] {
        assert!(frame(Operation::UploadResult {
            upload_id: 1,
            path: path(raw)
        })
        .validate()
        .is_err());
    }
    assert!(frame(Operation::UploadResult {
        upload_id: 1,
        path: path("/Application Support/Made/clipboard-1.png")
    })
    .validate()
    .is_ok());
}

#[test]
fn partial_decoder_debug_never_exposes_raw_buffer_or_capability() {
    let original = frame(Operation::Focus {
        session_id: "SECRET_PARTIAL_CONTENT".into(),
    });
    let bytes = encode(&original).unwrap();
    let mut decoder = FrameDecoder::new();
    decoder.push(&bytes[..bytes.len() - 1]).unwrap();
    let debug = format!("{decoder:?}");
    assert!(debug.contains("buffered_bytes"));
    assert!(!debug.contains("buffer:"));
    assert!(!debug.contains("SECRET_PARTIAL_CONTENT"));
    assert!(!debug.contains("83, 69, 67, 82, 69, 84"));
    assert!(!debug.contains("identity"));
    assert!(!debug.contains('['));
}

fn response(request: &WireEnvelope, operation: Operation) -> WireEnvelope {
    WireEnvelope::new(request.identity.clone(), request.request_id, operation)
}

#[test]
fn reply_progress_rejects_cross_batch_duplicates_total_limit_and_post_done() {
    let request = frame(Operation::List {
        path: path("/root"),
    });
    let listed = |names: Vec<RemotePath>, done| {
        response(
            &request,
            Operation::Listed {
                path: path("/root"),
                entries: names
                    .into_iter()
                    .map(|path| DirectoryEntry {
                        path,
                        kind: EntryKind::File,
                    })
                    .collect(),
                truncated: false,
                done,
            },
        )
    };
    let mut duplicate = ReplyProgress::new(request.clone()).unwrap();
    duplicate
        .accept(&listed(vec![path("/root/a")], false))
        .unwrap();
    assert!(duplicate
        .accept(&listed(vec![path("/root/a")], true))
        .is_err());
    assert!(duplicate
        .accept(&listed(vec![path("/root/b")], true))
        .is_err());
    let mut progress = ReplyProgress::new(request.clone()).unwrap();
    for start in (0..MAX_DIRECTORY_ENTRIES).step_by(MAX_LIST_BATCH) {
        let end = (start + MAX_LIST_BATCH).min(MAX_DIRECTORY_ENTRIES);
        progress
            .accept(&listed(
                (start..end).map(|n| path(&format!("/root/{n}"))).collect(),
                false,
            ))
            .unwrap();
    }
    assert_eq!(progress.entry_count(), MAX_DIRECTORY_ENTRIES);
    assert!(progress
        .accept(&listed(vec![path("/root/excess")], true))
        .is_err());
    let mut complete = ReplyProgress::new(request.clone()).unwrap();
    complete.accept(&listed(vec![], true)).unwrap();
    assert!(complete.is_done());
    complete.finish().unwrap();
    assert!(complete.accept(&listed(vec![], true)).is_err());
    let mut empty = ReplyProgress::new(request.clone()).unwrap();
    assert!(empty.accept(&listed(vec![], false)).is_err());
}

#[test]
fn reply_progress_correlates_every_frame_and_requires_contiguous_fixed_type_streams() {
    let request = frame(Operation::Preview {
        path: path("/root/file"),
        grant: None,
    });
    let text = |offset, data: &[u8], done| {
        response(
            &request,
            Operation::PreviewResult {
                path: path("/root/file"),
                kind: PreviewKind::Text,
                offset,
                data: Chunk::new(data.to_vec()).unwrap(),
                done,
            },
        )
    };
    let mut progress = ReplyProgress::new(request.clone()).unwrap();
    progress.accept(&text(0, b"ab", false)).unwrap();
    assert_eq!(progress.received_bytes(), 2);
    assert!(progress.finish().is_err());
    assert!(progress.accept(&text(1, b"c", true)).is_err());
    for mismatch in 0..5 {
        let mut progress = ReplyProgress::new(request.clone()).unwrap();
        progress.accept(&text(0, b"ab", false)).unwrap();
        let mut bad = text(2, b"c", true);
        match mismatch {
            0 => bad.identity.epoch += 1,
            1 => bad.identity.generation += 1,
            2 => bad.request_id += 1,
            3 => bad.identity.authority = AuthorityId([9; 16]),
            _ => bad.identity.tab = TabCapability::random().unwrap(),
        }
        assert_eq!(progress.accept(&bad), Err(ProtocolError::Identity));
    }
    let mut changed = ReplyProgress::new(request.clone()).unwrap();
    changed.accept(&text(0, b"", false)).unwrap_err();
    let mut changed = ReplyProgress::new(request.clone()).unwrap();
    changed.accept(&text(0, b"a", false)).unwrap();
    assert!(changed
        .accept(&response(
            &request,
            Operation::PreviewResult {
                path: path("/root/file"),
                kind: PreviewKind::Missing,
                offset: 0,
                data: Chunk::new(vec![]).unwrap(),
                done: true
            }
        ))
        .is_err());
    let mut complete = ReplyProgress::new(request.clone()).unwrap();
    complete.accept(&text(0, b"abc", true)).unwrap();
    assert!(complete.accept(&text(3, b"d", true)).is_err());
    let git = frame(Operation::GitRead {
        command: GitRead::Status,
    });
    let chunk = |offset, done| {
        response(
            &git,
            Operation::GitResult {
                command: GitRead::Status,
                offset,
                data: Chunk::new(vec![255; MAX_CHUNK_BYTES]).unwrap(),
                done,
            },
        )
    };
    let mut progress = ReplyProgress::new(git.clone()).unwrap();
    for offset in (0..MAX_GIT_BYTES).step_by(MAX_CHUNK_BYTES) {
        progress.accept(&chunk(offset, false)).unwrap();
    }
    assert!(progress.accept(&chunk(MAX_GIT_BYTES, true)).is_err());
    let mut gap = ReplyProgress::new(git.clone()).unwrap();
    assert!(gap.accept(&chunk(1, true)).is_err());
}

#[test]
fn reply_progress_validates_utf8_across_any_multibyte_boundary_and_final_tail() {
    let request = frame(Operation::Preview {
        path: path("/root/file"),
        grant: None,
    });
    let text = |offset, data: &[u8], done| {
        response(
            &request,
            Operation::PreviewResult {
                path: path("/root/file"),
                kind: PreviewKind::Text,
                offset,
                data: Chunk::new(data.to_vec()).unwrap(),
                done,
            },
        )
    };
    let bytes = "aé中🦀z".as_bytes();
    for split in 1..bytes.len() {
        let first = text(0, &bytes[..split], false);
        // The frame codec may not assume chunks end on UTF-8 boundaries.
        encode(&first).unwrap();
        let mut progress = ReplyProgress::new(request.clone()).unwrap();
        progress.accept(&first).unwrap();
        progress
            .accept(&text(split as u64, &bytes[split..], true))
            .unwrap();
        assert!(progress.is_done());
        progress.finish().unwrap();
    }
    let mut bytewise = ReplyProgress::new(request.clone()).unwrap();
    for (offset, byte) in bytes.iter().enumerate() {
        bytewise
            .accept(&text(offset as u64, &[*byte], offset + 1 == bytes.len()))
            .unwrap();
    }
    bytewise.finish().unwrap();
    for invalid in [
        vec![0xe2],
        vec![0xff],
        vec![0xc0, 0x80],
        vec![0xed, 0xa0, 0x80],
        b"a\0b".to_vec(),
    ] {
        let mut progress = ReplyProgress::new(request.clone()).unwrap();
        assert!(progress.accept(&text(0, &invalid, true)).is_err());
    }
    let mut continuation = ReplyProgress::new(request.clone()).unwrap();
    continuation.accept(&text(0, &[0xf0], false)).unwrap();
    assert!(continuation.accept(&text(1, b"X", true)).is_err());
    let mut complete = ReplyProgress::new(request.clone()).unwrap();
    for offset in (0..MAX_PREVIEW_BYTES).step_by(MAX_CHUNK_BYTES) {
        complete
            .accept(&text(offset, &vec![b'x'; MAX_CHUNK_BYTES], false))
            .unwrap();
    }
    assert!(complete
        .accept(&text(MAX_PREVIEW_BYTES, b"x", true))
        .is_err());
}

fn grok_session(id: &str) -> GrokSessionInfo {
    GrokSessionInfo {
        session_id: id.to_owned(),
        cwd: None,
        opened_at: 0,
        activity: GrokActivity::Idle,
    }
}

fn grok_snapshot(revision: u64, sessions: Vec<GrokSessionInfo>) -> GrokSessionSnapshot {
    GrokSessionSnapshot {
        revision,
        running: false,
        hooks_ready: false,
        sessions,
    }
}

fn grok_event(kind: GrokEventKind, session_id: &str) -> GrokSessionEvent {
    GrokSessionEvent {
        kind,
        session_id: session_id.to_owned(),
        cwd: None,
        activity: GrokActivity::Idle,
    }
}

#[test]
fn grok_launch_target_is_additive_and_major_stays_one() {
    assert_eq!(PROTOCOL_MAJOR, 1);
    assert_eq!(
        serde_json::from_str::<LaunchTarget>(r#""Grok""#).unwrap(),
        LaunchTarget::Grok
    );
    assert!(serde_json::from_str::<LaunchTarget>(r#""FutureAgent""#).is_err());
    assert!(serde_json::from_str::<Operation>(
        r#"{"op":"Open","data":{"directory":"/project","target":"FutureAgent","rows":24,"cols":80}}"#
    )
    .is_err());
    assert!(frame(Operation::Open {
        resume: None,
        directory: path("/project"),
        target: LaunchTarget::Grok,
        rows: 24,
        cols: 80,
        chat: false,
    })
    .validate()
    .is_ok());
}

#[test]
fn grok_snapshot_hook_tier_is_additive_with_a_legacy_default() {
    let legacy = serde_json::from_value::<GrokSessionSnapshot>(serde_json::json!({
        "revision": 1,
        "running": true,
        "sessions": []
    }))
    .unwrap();
    assert!(!legacy.hooks_ready);

    let mut current = grok_snapshot(1, Vec::new());
    current.hooks_ready = true;
    let encoded = serde_json::to_value(&current).unwrap();
    assert_eq!(encoded["hooks_ready"], true);
    assert_eq!(
        serde_json::from_value::<GrokSessionSnapshot>(encoded).unwrap(),
        current
    );
}

#[test]
fn grok_state_reply_pairs_by_full_identity_and_events_stay_outside_replies() {
    let request = frame(Operation::GrokState);
    request.validate().unwrap();
    request.validate_request(&path("/project"), None).unwrap();
    let snapshot = grok_snapshot(1, Vec::new());
    let reply = response(&request, Operation::GrokSnapshot { snapshot });
    reply.validate_reply(&request).unwrap();
    for field in 0..5 {
        let mut hostile = response(
            &request,
            Operation::GrokSnapshot {
                snapshot: grok_snapshot(1, Vec::new()),
            },
        );
        match field {
            0 => hostile.identity.authority = AuthorityId([2; 16]),
            1 => hostile.identity.tab = TabCapability::random().unwrap(),
            2 => hostile.identity.epoch += 1,
            3 => hostile.identity.generation += 1,
            _ => hostile.request_id += 1,
        }
        assert_eq!(
            hostile.validate_reply(&request),
            Err(ProtocolError::Identity)
        );
    }
    // Unsolicited Grok events and snapshots are never correlated replies and
    // never client request verbs; routing stays with the current attach source.
    let event = response(
        &request,
        Operation::GrokEvent {
            event: grok_event(GrokEventKind::Prompt, "s0"),
        },
    );
    assert_eq!(
        event.validate_reply(&request),
        Err(ProtocolError::UnexpectedResponse)
    );
    assert_eq!(
        frame(Operation::GrokSnapshot {
            snapshot: grok_snapshot(1, Vec::new())
        })
        .validate_request(&path("/project"), None),
        Err(ProtocolError::UnexpectedResponse)
    );
    assert_eq!(
        frame(Operation::GrokEvent {
            event: grok_event(GrokEventKind::Prompt, "s0")
        })
        .validate_request(&path("/project"), None),
        Err(ProtocolError::UnexpectedResponse)
    );
    // Grok state traffic is never interactive terminal traffic.
    assert!(!event.operation.is_terminal());
    assert!(!reply.operation.is_terminal());
    // The correlated snapshot completes the state request exactly once.
    let mut progress = ReplyProgress::new(request.clone()).unwrap();
    progress.accept(&reply).unwrap();
    progress.finish().unwrap();
    assert!(progress.accept(&reply).is_err());
    assert!(ReplyProgress::new(event).is_err());
    assert!(ReplyProgress::new(frame(Operation::GrokSnapshot {
        snapshot: grok_snapshot(1, Vec::new())
    }))
    .is_err());
}

#[test]
fn grok_snapshots_are_bounded_unique_and_posix_validated() {
    let full = frame(Operation::GrokSnapshot {
        snapshot: grok_snapshot(
            1,
            (0..made_bridge::state::MAX_SESSIONS)
                .map(|i| grok_session(&format!("s{i}")))
                .collect(),
        ),
    });
    full.validate().unwrap();
    assert_eq!(
        frame(Operation::GrokSnapshot {
            snapshot: grok_snapshot(0, Vec::new())
        })
        .validate(),
        Err(ProtocolError::Malformed)
    );
    let sessions = |sessions: Vec<GrokSessionInfo>| {
        frame(Operation::GrokSnapshot {
            snapshot: grok_snapshot(1, sessions),
        })
    };
    assert!(sessions(vec![grok_session("a"), grok_session("a")])
        .validate()
        .is_err());
    assert!(sessions(
        (0..made_bridge::state::MAX_SESSIONS + 1)
            .map(|i| grok_session(&format!("s{i}")))
            .collect()
    )
    .validate()
    .is_err());
    for id in [
        "",
        "a\0b",
        "a\nb",
        &"x".repeat(made_bridge::state::MAX_SESSION_ID_CHARS + 1),
    ] {
        assert!(sessions(vec![grok_session(id)]).validate().is_err());
    }
    // Session directories are absolute traversal-free remote POSIX bytes.
    assert!(
        serde_json::from_value::<GrokSessionInfo>(serde_json::json!({
            "session_id": "s0", "opened_at": 0, "activity": "Idle", "cwd": "relative"
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<GrokSessionInfo>(serde_json::json!({
            "session_id": "s0", "opened_at": 0, "activity": "Idle", "cwd": "/a/../b"
        }))
        .is_err()
    );
    // The whole snapshot stays inside one frame even at the session cap.
    let heavy = sessions(
        (0..made_bridge::state::MAX_SESSIONS)
            .map(|i| GrokSessionInfo {
                session_id: format!("s{i}"),
                cwd: Some(path(&format!("/{}", "x".repeat(MAX_PATH_BYTES - 1)))),
                opened_at: i as u64,
                activity: GrokActivity::Idle,
            })
            .collect(),
    );
    assert_eq!(encode(&heavy), Err(ProtocolError::Limit));
}

#[test]
fn grok_events_carry_the_local_equivalent_semantics_and_bounds() {
    for kind in [
        GrokEventKind::SessionStart,
        GrokEventKind::Prompt,
        GrokEventKind::Stop,
        GrokEventKind::Error,
        GrokEventKind::Cancel,
        GrokEventKind::SessionEnd,
    ] {
        let event = frame(Operation::GrokEvent {
            event: grok_event(kind, "s0"),
        });
        event.validate().unwrap();
        let encoded = encode(&event).unwrap();
        let (_, parsed) = FrameDecoder::new().push(&encoded).unwrap();
        assert_eq!(
            parsed.unwrap().operation,
            Operation::GrokEvent {
                event: grok_event(kind, "s0")
            }
        );
    }
    for id in [
        "",
        "a\0b",
        &"x".repeat(made_bridge::state::MAX_SESSION_ID_CHARS + 1),
    ] {
        assert!(frame(Operation::GrokEvent {
            event: grok_event(GrokEventKind::Stop, id)
        })
        .validate()
        .is_err());
    }
    // Event directories are validated remote POSIX bytes or absent.
    assert!(
        serde_json::from_value::<GrokSessionEvent>(serde_json::json!({
            "kind": "Prompt", "session_id": "s0", "activity": "Working", "cwd": "/a/./b"
        }))
        .is_err()
    );
    // Unknown kinds, activities and fields stay malformed; no event metadata
    // beyond the bounded classification rides the wire.
    assert!(serde_json::from_str::<Operation>(
        r#"{"op":"GrokEvent","data":{"event":{"kind":"Exploded","session_id":"s0","activity":"Idle"}}}"#
    )
    .is_err());
    assert!(serde_json::from_str::<Operation>(
        r#"{"op":"GrokEvent","data":{"event":{"kind":"Prompt","session_id":"s0","activity":"Busy"}}}"#
    )
    .is_err());
    assert!(serde_json::from_str::<Operation>(
        r#"{"op":"GrokEvent","data":{"event":{"kind":"Prompt","session_id":"s0","activity":"Idle","at":"2026-01-01T00:00:00Z"}}}"#
    )
    .is_err());
    assert!(serde_json::from_str::<Operation>(
        r#"{"op":"GrokEvent","data":{"event":{"kind":"Prompt","session_id":"s0","activity":"Idle"},"extra":1}}"#
    )
    .is_err());
}

#[test]
fn grok_capabilities_are_backward_safe_and_session_snapshot_is_not_overloaded() {
    // An older companion frame without the additive fields stays honest: the
    // capabilities deserialize as absent, not as a claimed availability.
    let legacy: Capabilities = serde_json::from_str(
        r#"{"target":"LinuxX64","tmux":false,"opencode":true,"shell_cwd":false,"helper_version":"1"}"#,
    )
    .unwrap();
    assert!(!legacy.grok);
    assert!(!legacy.python3);
    let caps: Capabilities = serde_json::from_str(
        r#"{"target":"LinuxX64","tmux":false,"opencode":true,"shell_cwd":false,"helper_version":"1","grok":true,"python3":true}"#,
    )
    .unwrap();
    assert!(caps.grok);
    // `python3` is frozen in major 1 like `tmux`: an older peer's true value
    // still decodes, no consumer reads it, and the companion encodes false.
    assert!(caps.python3);
    let encoded = serde_json::to_string(&Capabilities {
        python3: false,
        watch_dirs: false,
        start_shell: false,
        browser: false,
        ..caps
    })
    .unwrap();
    assert!(encoded.contains(r#""python3":false"#), "{encoded}");
    assert!(serde_json::from_str::<Capabilities>(
        r#"{"target":"LinuxX64","tmux":false,"opencode":true,"shell_cwd":false,"helper_version":"1","future_agent":true}"#
    )
    .is_err());
    // Grok state travels only in its own operation: the OpenCode snapshot
    // shape cannot carry a Grok payload.
    assert!(serde_json::from_str::<Operation>(
        r#"{"op":"SessionSnapshot","data":{"snapshot":{"revision":1,"running":false,"sessions":[]}}}"#
    )
    .is_err());
    let grok = frame(Operation::GrokSnapshot {
        snapshot: grok_snapshot(1, Vec::new()),
    });
    let value = serde_json::to_value(&grok.operation).unwrap();
    assert_eq!(value["op"], "GrokSnapshot");
}

#[test]
fn unary_reply_is_terminal_and_truncation_is_final_only() {
    let request = frame(Operation::Heartbeat);
    let mut progress = ReplyProgress::new(request.clone()).unwrap();
    progress
        .accept(&response(&request, Operation::Ack))
        .unwrap();
    progress.finish().unwrap();
    assert!(progress
        .accept(&response(
            &request,
            Operation::Error {
                code: ErrorCode::Io
            }
        ))
        .is_err());
    assert!(progress.finish().is_err());
    let request = frame(Operation::List {
        path: path("/root"),
    });
    let listed = |done| {
        response(
            &request,
            Operation::Listed {
                path: path("/root"),
                entries: vec![DirectoryEntry {
                    path: path("/root/file"),
                    kind: EntryKind::File,
                }],
                truncated: true,
                done,
            },
        )
    };
    let mut bad = ReplyProgress::new(request.clone()).unwrap();
    assert!(bad.accept(&listed(false)).is_err());
    let mut good = ReplyProgress::new(request.clone()).unwrap();
    good.accept(&listed(true)).unwrap();
    assert!(good.is_truncated());
    good.finish().unwrap();
}

#[test]
fn claude_launch_target_is_additive_and_keeps_existing_encodings() {
    assert_eq!(PROTOCOL_MAJOR, 1);
    assert_eq!(
        serde_json::from_str::<LaunchTarget>(r#""Claude""#).unwrap(),
        LaunchTarget::Claude
    );
    assert_eq!(
        serde_json::to_string(&LaunchTarget::Claude).unwrap(),
        r#""Claude""#
    );
    for (text, target) in [
        (r#""Shell""#, LaunchTarget::Shell),
        (r#""OpenCode""#, LaunchTarget::OpenCode),
        (r#""Grok""#, LaunchTarget::Grok),
    ] {
        assert_eq!(serde_json::from_str::<LaunchTarget>(text).unwrap(), target);
    }
    assert!(frame(Operation::Open {
        resume: None,
        directory: path("/project"),
        target: LaunchTarget::Claude,
        rows: 24,
        cols: 80,
        chat: false,
    })
    .validate()
    .is_ok());
}

fn claude_session(id: &str, pid: u32) -> ClaudeSessionInfo {
    ClaudeSessionInfo {
        session_id: id.to_owned(),
        pid,
        cwd: Some(path("/work")),
        activity: ClaudeActivity::Idle,
        title: String::new(),
        recency: 1,
        nested: false,
    }
}

fn claude_snapshot(revision: u64, sessions: Vec<ClaudeSessionInfo>) -> ClaudeSessionSnapshot {
    ClaudeSessionSnapshot {
        revision,
        hooks_available: true,
        sessions,
    }
}

#[test]
fn claude_state_is_additive_and_pairs_only_with_its_snapshot() {
    assert_eq!(PROTOCOL_MAJOR, 1);
    // `Capabilities` is unchanged: no Claude Code field is added.
    assert!(serde_json::from_value::<Capabilities>(serde_json::json!({
        "target": "LinuxX64", "tmux": false, "opencode": false, "shell_cwd": false,
        "helper_version": "1", "grok": false, "python3": false, "claude": true
    }))
    .is_err());
    let request = frame(Operation::ClaudeState);
    request.validate_request(&path("/project"), None).unwrap();
    let reply = response(
        &request,
        Operation::ClaudeSnapshot {
            snapshot: claude_snapshot(1, vec![claude_session("s1", 7)]),
        },
    );
    reply.validate_reply(&request).unwrap();
    let mut progress = ReplyProgress::new(request.clone()).unwrap();
    progress.accept(&reply).unwrap();
    progress.finish().unwrap();
    let mut hostile = reply.clone();
    hostile.identity.epoch += 1;
    assert_eq!(
        hostile.validate_reply(&request),
        Err(ProtocolError::Identity)
    );
    // Pushes are never replies and never client requests.
    let event = response(
        &request,
        Operation::ClaudeEvent {
            snapshot: claude_snapshot(2, Vec::new()),
        },
    );
    event.validate().unwrap();
    assert_eq!(
        event.validate_reply(&request),
        Err(ProtocolError::UnexpectedResponse)
    );
    let listing = response(
        &request,
        Operation::ClaudeListing {
            listing: ClaudeListingResult {
                revision: 3,
                background: Vec::new(),
            },
        },
    );
    listing.validate().unwrap();
    assert_eq!(
        listing.validate_reply(&request),
        Err(ProtocolError::UnexpectedResponse)
    );
    for push in [&event, &listing, &reply] {
        assert_eq!(
            frame(push.operation.clone()).validate_request(&path("/project"), None),
            Err(ProtocolError::UnexpectedResponse)
        );
        assert!(ReplyProgress::new(frame(push.operation.clone())).is_err());
        assert!(!push.operation.is_terminal());
    }
}

#[test]
fn the_claude_listing_trigger_carries_no_input_or_title_bytes() {
    let trigger = frame(Operation::ClaudeTrigger);
    trigger.validate_request(&path("/project"), None).unwrap();
    let encoded = serde_json::to_value(&trigger.operation).unwrap();
    assert_eq!(encoded, serde_json::json!({ "op": "ClaudeTrigger" }));
    // A payload is not part of the verb: nothing can ride along.
    assert!(serde_json::from_value::<Operation>(
        serde_json::json!({ "op": "ClaudeTrigger", "data": { "input": "secret" } })
    )
    .is_err());
    let ack = response(&trigger, Operation::Ack);
    ack.validate_reply(&trigger).unwrap();
    assert!(ReplyProgress::new(trigger.clone()).is_ok());
    assert!(!trigger.operation.is_terminal());
}

#[test]
fn claude_listing_results_relay_only_pid_cwd_and_background_name_cwd_and_id() {
    // The owned pid's listed directory rides the session it belongs to.
    let session = serde_json::to_value(claude_session("s1", 7)).unwrap();
    let mut keys: Vec<&str> = session
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "activity",
            "cwd",
            "nested",
            "pid",
            "recency",
            "session_id",
            "title"
        ]
    );
    let listing = ClaudeListingResult {
        revision: 1,
        background: vec![ClaudeBackgroundEntry {
            name: "Spec task".to_owned(),
            cwd: path("/work/spec"),
            session_id: "s2".to_owned(),
        }],
    };
    let encoded = serde_json::to_value(&listing).unwrap();
    assert_eq!(
        encoded["background"][0].as_object().unwrap().len(),
        3,
        "only name, cwd and session id"
    );
    // A companion from before the browser sends no id.
    let older = serde_json::json!({"name": "x", "cwd": [47]});
    let older: ClaudeBackgroundEntry = serde_json::from_value(older).unwrap();
    assert_eq!(older.session_id, "");
    assert_eq!(
        serde_json::from_value::<ClaudeListingResult>(encoded).unwrap(),
        listing
    );
    // Unknown fields, such as a prompt or a transcript path, are rejected.
    assert!(
        serde_json::from_value::<ClaudeBackgroundEntry>(serde_json::json!({
            "name": "x", "cwd": [47], "prompt": "MARKER"
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<ClaudeSessionInfo>(serde_json::json!({
            "session_id": "s", "pid": 1, "activity": "Idle", "recency": 1, "msg": "MARKER"
        }))
        .is_err()
    );
}

#[test]
fn claude_frames_are_bounded_and_oversized_ones_are_rejected() {
    let snapshot = |sessions| {
        frame(Operation::ClaudeEvent {
            snapshot: claude_snapshot(1, sessions),
        })
    };
    snapshot(
        (0..made_bridge::state::MAX_SESSIONS)
            .map(|i| claude_session(&format!("s{i}"), i as u32 + 1))
            .collect(),
    )
    .validate()
    .unwrap();
    assert!(snapshot(
        (0..=made_bridge::state::MAX_SESSIONS)
            .map(|i| claude_session(&format!("s{i}"), i as u32 + 1))
            .collect()
    )
    .validate()
    .is_err());
    assert!(
        snapshot(vec![claude_session("a", 1), claude_session("a", 2)])
            .validate()
            .is_err()
    );
    assert!(snapshot(vec![claude_session("a", 0)]).validate().is_err());
    for id in [
        "",
        "a\nb",
        &"x".repeat(made_bridge::state::MAX_SESSION_ID_CHARS + 1),
    ] {
        assert!(snapshot(vec![claude_session(id, 1)]).validate().is_err());
    }
    for title in ["bad\u{7}title".to_owned(), "x".repeat(121)] {
        let mut session = claude_session("s", 1);
        session.title = title;
        assert!(snapshot(vec![session]).validate().is_err());
    }
    assert!(frame(Operation::ClaudeSnapshot {
        snapshot: claude_snapshot(0, Vec::new())
    })
    .validate()
    .is_err());
    let listing = |background: Vec<ClaudeBackgroundEntry>| {
        frame(Operation::ClaudeListing {
            listing: ClaudeListingResult {
                revision: 1,
                background,
            },
        })
    };
    let entry = |name: &str| ClaudeBackgroundEntry {
        name: name.to_owned(),
        cwd: path("/work"),
        session_id: String::new(),
    };
    listing(vec![entry("a"); MAX_CLAUDE_BACKGROUND])
        .validate()
        .unwrap();
    assert!(listing(vec![entry("a"); MAX_CLAUDE_BACKGROUND + 1])
        .validate()
        .is_err());
    for name in ["", "a\u{1b}b", &"n".repeat(121)] {
        assert!(listing(vec![entry(name)]).validate().is_err());
    }
    assert!(frame(Operation::ClaudeListing {
        listing: ClaudeListingResult {
            revision: 0,
            background: Vec::new()
        }
    })
    .validate()
    .is_err());
    // An oversized frame fails at the codec bound on both sides.
    let long =
        RemotePath::new(format!("/{}", "d".repeat(MAX_PATH_BYTES - 1)).into_bytes()).unwrap();
    let huge = frame(Operation::ClaudeEvent {
        snapshot: claude_snapshot(
            1,
            (0..made_bridge::state::MAX_SESSIONS)
                .map(|i| ClaudeSessionInfo {
                    cwd: Some(long.clone()),
                    ..claude_session(&format!("s{i}"), i as u32 + 1)
                })
                .collect(),
        ),
    });
    assert_eq!(encode(&huge), Err(ProtocolError::Limit));
    let mut oversized = (MAX_FRAME_BYTES as u32 + 1).to_be_bytes().to_vec();
    oversized.extend_from_slice(b"{");
    assert!(FrameDecoder::new().push(&oversized).is_err());
}

#[test]
fn open_url_request_is_bounded_normalized_and_server_only() {
    fn wire(payload: &[u8]) -> Vec<u8> {
        [(payload.len() as u32).to_be_bytes().as_slice(), payload].concat()
    }
    let ok = frame(Operation::OpenUrlRequest {
        url: "https://example.com/a?b=1".into(),
    });
    assert!(ok.validate().is_ok());
    let bytes = encode(&ok).unwrap();
    assert_eq!(
        FrameDecoder::new().push(&bytes).unwrap().1,
        Some(ok.clone())
    );
    assert!(!format!("{:?}", ok.operation).contains("example"));
    let max = format!(
        "https://e.co/{}",
        "a".repeat(made_platform::open_url::MAX_URL_BYTES - 13)
    );
    for bad in [
        String::new(),
        "file:///etc/passwd".into(),
        "javascript:alert(1)".into(),
        "https://user@example.com/".into(),
        "https://example.com/\u{202e}x".into(),
        "https://example.com/\u{1b}[2J".into(),
        "HTTPS://example.com/".into(),
        format!("{max}a"),
    ] {
        let hostile = frame(Operation::OpenUrlRequest { url: bad });
        assert_eq!(hostile.validate(), Err(ProtocolError::Malformed));
        let payload = serde_json::to_vec(&hostile).unwrap();
        assert!(FrameDecoder::new().push(&wire(&payload)).is_err());
    }
    assert!(frame(Operation::OpenUrlRequest { url: max })
        .validate()
        .is_ok());
    // A client never sends it: it is not a request verb.
    assert_eq!(
        ok.validate_request(&path("/project"), None),
        Err(ProtocolError::UnexpectedResponse)
    );
    assert!(serde_json::from_str::<Operation>(
        r#"{"op":"OpenUrlRequest","data":{"url":"https://a.example/","open":true}}"#
    )
    .is_err());
}

fn browse_identity() -> BrowseIdentity {
    BrowseIdentity {
        authority: AuthorityId([7; 16]),
        grant: BrowseGrant::random().unwrap(),
        epoch: 3,
    }
}

fn browse(
    identity: &BrowseIdentity,
    request_id: u64,
    operation: BrowseOperation,
) -> BrowseEnvelope {
    BrowseEnvelope::new(identity.clone(), request_id, operation)
}

fn decode_browse(bytes: &[u8]) -> Result<BrowseEnvelope, ProtocolError> {
    let mut decoder = BrowseFrameDecoder::new();
    let (consumed, frame) = decoder.push(bytes)?;
    assert_eq!(consumed, bytes.len());
    decoder.finish()?;
    frame.ok_or(ProtocolError::Malformed)
}

fn wire(payload: &[u8]) -> Vec<u8> {
    let mut bytes = (payload.len() as u32).to_be_bytes().to_vec();
    bytes.extend_from_slice(payload);
    bytes
}

fn listed_entries(entries: impl IntoIterator<Item = String>) -> Vec<DirectoryEntry> {
    entries
        .into_iter()
        .map(|raw| DirectoryEntry {
            path: path(&raw),
            kind: EntryKind::File,
        })
        .collect()
}

#[test]
fn browse_requests_and_replies_round_trip_under_one_grant() {
    let identity = browse_identity();
    let dir = path("/srv/project");
    let child = path("/srv/project/src");
    let mut requests = vec![
        BrowseOperation::BrowseOpen,
        BrowseOperation::BrowseClose,
        BrowseOperation::BrowseList { path: dir.clone() },
        BrowseOperation::BrowseCheck { path: dir.clone() },
        BrowseOperation::BrowseWorktreeRemove {
            path: dir.clone(),
            worktree: child.clone(),
        },
    ];
    for command in [
        GitRead::ShowToplevel,
        GitRead::Branch,
        GitRead::GitDir,
        GitRead::CommonDir,
        GitRead::WorktreeList,
        GitRead::CommitId,
        GitRead::CommitSubject,
        GitRead::Status,
    ] {
        requests.push(BrowseOperation::BrowseGitRead {
            path: dir.clone(),
            command,
        });
    }
    for (index, operation) in requests.into_iter().enumerate() {
        let request = browse(&identity, index as u64 + 1, operation);
        request.validate_request().unwrap();
        let decoded = decode_browse(&encode_browse(&request).unwrap()).unwrap();
        assert_eq!(decoded, request);
        BrowseReplyProgress::new(request).unwrap();
    }

    let reply_pairs = [
        (
            BrowseOperation::BrowseOpen,
            BrowseOperation::BrowseOpened {
                home: Some(path("/home/user")),
            },
        ),
        (
            BrowseOperation::BrowseOpen,
            BrowseOperation::BrowseOpened { home: None },
        ),
        (BrowseOperation::BrowseClose, BrowseOperation::BrowseClosed),
        (
            BrowseOperation::BrowseWorktreeRemove {
                path: dir.clone(),
                worktree: child.clone(),
            },
            BrowseOperation::BrowseWorktreeRemoved {
                worktree: child.clone(),
                outcome: WorktreeRemoval::Removed,
            },
        ),
        (
            BrowseOperation::BrowseList { path: dir.clone() },
            BrowseOperation::BrowseListed {
                path: dir.clone(),
                entries: vec![DirectoryEntry {
                    path: child.clone(),
                    kind: EntryKind::Directory,
                }],
                truncated: false,
                done: true,
            },
        ),
        (
            BrowseOperation::BrowseCheck { path: dir.clone() },
            BrowseOperation::BrowseChecked {
                requested: dir.clone(),
                result: DirectoryCheck::Directory {
                    path: path("/private/srv/project"),
                },
            },
        ),
        (
            BrowseOperation::BrowseCheck { path: dir.clone() },
            BrowseOperation::BrowseChecked {
                requested: dir.clone(),
                result: DirectoryCheck::Missing,
            },
        ),
        (
            BrowseOperation::BrowseCheck { path: dir.clone() },
            BrowseOperation::BrowseChecked {
                requested: dir.clone(),
                result: DirectoryCheck::Unreadable,
            },
        ),
        (
            BrowseOperation::BrowseCheck { path: dir.clone() },
            BrowseOperation::BrowseChecked {
                requested: dir.clone(),
                result: DirectoryCheck::NotDirectory,
            },
        ),
        (
            BrowseOperation::BrowseGitRead {
                path: dir.clone(),
                command: GitRead::Status,
            },
            BrowseOperation::BrowseGitResult {
                path: dir.clone(),
                command: GitRead::Status,
                offset: 0,
                data: Chunk::new(b" M a\0".to_vec()).unwrap(),
                done: true,
            },
        ),
        (
            BrowseOperation::BrowseList { path: dir.clone() },
            BrowseOperation::Error {
                code: ErrorCode::Unavailable,
            },
        ),
    ];
    for (request, reply) in reply_pairs {
        let request = browse(&identity, 9, request);
        let reply = browse(&identity, 9, reply);
        let decoded = decode_browse(&encode_browse(&reply).unwrap()).unwrap();
        assert_eq!(decoded, reply);
        reply.validate_reply(&request).unwrap();
        let mut progress = BrowseReplyProgress::new(request).unwrap();
        progress.accept(&reply).unwrap();
        progress.finish().unwrap();
        // A reply is never itself a request.
        assert_eq!(
            reply.validate_request(),
            Err(ProtocolError::UnexpectedResponse)
        );
        assert!(BrowseReplyProgress::new(reply).is_err());
    }

    // Replies must echo the request's path and Git command.
    let list = browse(
        &identity,
        4,
        BrowseOperation::BrowseList { path: dir.clone() },
    );
    let other_listed = browse(
        &identity,
        4,
        BrowseOperation::BrowseListed {
            path: child.clone(),
            entries: vec![],
            truncated: false,
            done: true,
        },
    );
    assert_eq!(
        other_listed.validate_reply(&list),
        Err(ProtocolError::UnexpectedResponse)
    );
    let git = browse(
        &identity,
        5,
        BrowseOperation::BrowseGitRead {
            path: dir.clone(),
            command: GitRead::Branch,
        },
    );
    for wrong in [
        BrowseOperation::BrowseGitResult {
            path: dir.clone(),
            command: GitRead::Status,
            offset: 0,
            data: Chunk::new(vec![]).unwrap(),
            done: true,
        },
        BrowseOperation::BrowseGitResult {
            path: child.clone(),
            command: GitRead::Branch,
            offset: 0,
            data: Chunk::new(vec![]).unwrap(),
            done: true,
        },
        BrowseOperation::BrowseChecked {
            requested: dir.clone(),
            result: DirectoryCheck::Missing,
        },
        BrowseOperation::BrowseOpened { home: None },
    ] {
        assert_eq!(
            browse(&identity, 5, wrong).validate_reply(&git),
            Err(ProtocolError::UnexpectedResponse)
        );
    }
    // The grant never appears in Debug output.
    assert_eq!(format!("{:?}", identity.grant), "BrowseGrant(<redacted>)");
    assert_eq!(
        format!("{:?}", BrowseOperation::BrowseList { path: dir }),
        "BrowseOperation(<redacted>)"
    );
}

#[test]
fn browse_frames_reject_unknown_fields_oversize_and_traversal() {
    let identity = browse_identity();
    let valid = browse(
        &identity,
        1,
        BrowseOperation::BrowseList { path: path("/srv") },
    );
    let json = serde_json::to_value(&valid).unwrap();
    let mut extra_envelope = json.clone();
    extra_envelope["tab"] = serde_json::json!(1);
    let mut extra_identity = json.clone();
    extra_identity["identity"]["generation"] = serde_json::json!(1);
    let mut extra_data = json.clone();
    extra_data["operation"]["data"]["recursive"] = serde_json::json!(true);
    let mut relative = json.clone();
    relative["operation"]["data"]["path"] = serde_json::json!(b"srv".to_vec());
    let mut traversal = json.clone();
    traversal["operation"]["data"]["path"] = serde_json::json!(b"/srv/../etc".to_vec());
    let mut zero_epoch = json.clone();
    zero_epoch["identity"]["epoch"] = serde_json::json!(0);
    let mut zero_request = json.clone();
    zero_request["request_id"] = serde_json::json!(0);
    let mut short_grant = json.clone();
    short_grant["identity"]["grant"] = serde_json::json!([1, 2, 3]);
    let mut other_major = json.clone();
    other_major["major"] = serde_json::json!(2);
    for value in [
        extra_envelope,
        extra_identity,
        extra_data,
        relative,
        traversal,
        zero_epoch,
        zero_request,
        short_grant,
        other_major,
    ] {
        assert!(
            decode_browse(&wire(&serde_json::to_vec(&value).unwrap())).is_err(),
            "accepted {value}"
        );
    }
    let mut checked = serde_json::to_value(browse(
        &identity,
        1,
        BrowseOperation::BrowseChecked {
            requested: path("/srv"),
            result: DirectoryCheck::Directory { path: path("/srv") },
        },
    ))
    .unwrap();
    checked["operation"]["data"]["result"]["Directory"]["contents"] = serde_json::json!("x");
    assert!(decode_browse(&wire(&serde_json::to_vec(&checked).unwrap())).is_err());

    // The server home rides only the open reply, as an absolute path.
    let opened = serde_json::to_value(browse(
        &identity,
        1,
        BrowseOperation::BrowseOpened {
            home: Some(path("/home/user")),
        },
    ))
    .unwrap();
    let mut extra_open = opened.clone();
    extra_open["operation"]["data"]["shell"] = serde_json::json!("/bin/sh");
    let mut relative_home = opened.clone();
    relative_home["operation"]["data"]["home"] = serde_json::json!(b"home/user".to_vec());
    let mut traversing_home = opened.clone();
    traversing_home["operation"]["data"]["home"] = serde_json::json!(b"/home/../etc".to_vec());
    let mut text_home = opened;
    text_home["operation"]["data"]["home"] = serde_json::json!("/home/user");
    for value in [extra_open, relative_home, traversing_home, text_home] {
        assert!(
            decode_browse(&wire(&serde_json::to_vec(&value).unwrap())).is_err(),
            "accepted {value}"
        );
    }
    // A home is never a request: a client cannot supply one.
    assert_eq!(
        browse(&identity, 1, BrowseOperation::BrowseOpened { home: None }).validate_request(),
        Err(ProtocolError::UnexpectedResponse)
    );

    // Oversized frames fail on the length prefix, before allocation.
    let mut decoder = BrowseFrameDecoder::new();
    assert_eq!(
        decoder
            .push(&((MAX_FRAME_BYTES + 1) as u32).to_be_bytes())
            .unwrap_err(),
        ProtocolError::Limit
    );
    assert_eq!(
        BrowseFrameDecoder::new()
            .push(&0u32.to_be_bytes())
            .unwrap_err(),
        ProtocolError::Malformed
    );
    let mut partial = BrowseFrameDecoder::new();
    partial.push(&[0, 0]).unwrap();
    assert!(partial.finish().is_err());

    // Per-frame reply bounds.
    let dir = path("/srv");
    let listed = |entries| {
        browse(
            &identity,
            1,
            BrowseOperation::BrowseListed {
                path: dir.clone(),
                entries,
                truncated: false,
                done: true,
            },
        )
    };
    let too_many = listed_entries((0..=MAX_LIST_BATCH).map(|i| format!("/srv/{i}")));
    assert_eq!(listed(too_many).validate(), Err(ProtocolError::Limit));
    for bad in ["/srv", "/srv/a/b", "/other/a"] {
        assert_eq!(
            listed(listed_entries([bad.to_owned()])).validate(),
            Err(ProtocolError::Path),
            "{bad}"
        );
    }
    assert_eq!(
        listed(listed_entries(["/srv/a".to_owned(), "/srv/a".to_owned()])).validate(),
        Err(ProtocolError::Path)
    );
    let git_over = browse(
        &identity,
        1,
        BrowseOperation::BrowseGitResult {
            path: dir.clone(),
            command: GitRead::Status,
            offset: MAX_GIT_BYTES,
            data: Chunk::new(vec![b'x']).unwrap(),
            done: true,
        },
    );
    assert_eq!(git_over.validate(), Err(ProtocolError::Limit));
    assert!(encode_browse(&git_over).is_err());

    // Aggregate listing bound: the screen-scoped 1000-entry cap.
    assert_eq!(MAX_BROWSE_ENTRIES, 1000);
    let request = browse(
        &identity,
        1,
        BrowseOperation::BrowseList { path: dir.clone() },
    );
    let mut progress = BrowseReplyProgress::new(request.clone()).unwrap();
    let mut next = 0;
    while next < MAX_BROWSE_ENTRIES {
        let end = (next + 8).min(MAX_BROWSE_ENTRIES);
        let entries = listed_entries((next..end).map(|i| format!("/srv/{i}")));
        next = end;
        progress
            .accept(&browse(
                &identity,
                1,
                BrowseOperation::BrowseListed {
                    path: dir.clone(),
                    entries,
                    truncated: false,
                    done: false,
                },
            ))
            .unwrap();
    }
    assert_eq!(progress.entry_count(), MAX_BROWSE_ENTRIES);
    assert_eq!(
        progress
            .accept(&listed(listed_entries(["/srv/extra".to_owned()])))
            .unwrap_err(),
        ProtocolError::Limit
    );
    assert!(progress.finish().is_err(), "an over-cap stream is poisoned");

    // Duplicates across batches are rejected.
    let mut repeated = BrowseReplyProgress::new(request.clone()).unwrap();
    let partial_batch = |done| {
        browse(
            &identity,
            1,
            BrowseOperation::BrowseListed {
                path: dir.clone(),
                entries: listed_entries(["/srv/a".to_owned()]),
                truncated: false,
                done,
            },
        )
    };
    repeated.accept(&partial_batch(false)).unwrap();
    assert_eq!(
        repeated.accept(&partial_batch(true)).unwrap_err(),
        ProtocolError::Path
    );

    // Truncation is final; nothing is accepted after completion.
    let mut truncated = BrowseReplyProgress::new(request).unwrap();
    truncated
        .accept(&browse(
            &identity,
            1,
            BrowseOperation::BrowseListed {
                path: dir.clone(),
                entries: vec![],
                truncated: true,
                done: true,
            },
        ))
        .unwrap();
    assert!(truncated.is_truncated());
    truncated.finish().unwrap();
    assert!(truncated.accept(&listed(vec![])).is_err());

    // Git streams must be contiguous and bounded.
    let git = browse(
        &identity,
        2,
        BrowseOperation::BrowseGitRead {
            path: dir.clone(),
            command: GitRead::Status,
        },
    );
    let mut git_progress = BrowseReplyProgress::new(git).unwrap();
    assert_eq!(
        git_progress
            .accept(&browse(
                &identity,
                2,
                BrowseOperation::BrowseGitResult {
                    path: dir,
                    command: GitRead::Status,
                    offset: 5,
                    data: Chunk::new(vec![b'x']).unwrap(),
                    done: true,
                },
            ))
            .unwrap_err(),
        ProtocolError::Transfer
    );
}

#[test]
fn foreign_browse_grants_epochs_and_request_ids_are_rejected() {
    let identity = browse_identity();
    let request = browse(
        &identity,
        4,
        BrowseOperation::BrowseCheck { path: path("/srv") },
    );
    let reply = |identity: BrowseIdentity, request_id| {
        BrowseEnvelope::new(
            identity,
            request_id,
            BrowseOperation::BrowseChecked {
                requested: path("/srv"),
                result: DirectoryCheck::Missing,
            },
        )
    };
    reply(identity.clone(), 4).validate_reply(&request).unwrap();
    let mut foreign_grant = identity.clone();
    foreign_grant.grant = BrowseGrant::random().unwrap();
    let mut foreign_authority = identity.clone();
    foreign_authority.authority = AuthorityId([8; 16]);
    let mut stale_epoch = identity.clone();
    stale_epoch.epoch = 2;
    for foreign in [foreign_grant, foreign_authority, stale_epoch] {
        assert!(!foreign.matches(&identity));
        assert_eq!(
            reply(foreign, 4).validate_reply(&request),
            Err(ProtocolError::Identity)
        );
    }
    assert_eq!(
        reply(identity.clone(), 5).validate_reply(&request),
        Err(ProtocolError::Identity)
    );
    let mut progress = BrowseReplyProgress::new(request).unwrap();
    let mut stranger = identity.clone();
    stranger.grant = BrowseGrant::random().unwrap();
    assert!(progress.accept(&reply(stranger, 4)).is_err());
    assert!(progress.accept(&reply(identity, 4)).is_err(), "poisoned");
}

#[test]
fn browse_grants_and_tab_grants_never_address_each_other() {
    let identity = browse_identity();
    let browse_frame = encode_browse(&browse(
        &identity,
        1,
        BrowseOperation::BrowseList { path: path("/srv") },
    ))
    .unwrap();
    // A browse frame never decodes as a tab frame.
    assert!(FrameDecoder::new().push(&browse_frame).is_err());
    // A tab frame never decodes as a browse frame, whatever its verb.
    for operation in [
        Operation::List { path: path("/srv") },
        Operation::RootValidate { path: path("/srv") },
        Operation::GitRead {
            command: GitRead::Status,
        },
        Operation::Preview {
            path: path("/srv/a"),
            grant: None,
        },
        Operation::Close,
        Operation::Heartbeat,
    ] {
        assert!(decode_browse(&encode(&frame(operation)).unwrap()).is_err());
    }

    // Tab verbs inside a browse envelope and browse verbs inside a tab
    // envelope are unknown operations, not reinterpretations.
    let mut tab_verb = serde_json::to_value(browse(
        &identity,
        1,
        BrowseOperation::BrowseList { path: path("/srv") },
    ))
    .unwrap();
    for op in [
        "List",
        "Preview",
        "Open",
        "TerminalInput",
        "UploadBegin",
        "RootSelect",
    ] {
        tab_verb["operation"]["op"] = serde_json::json!(op);
        assert!(serde_json::from_value::<BrowseEnvelope>(tab_verb.clone()).is_err());
    }
    let mut browse_verb =
        serde_json::to_value(frame(Operation::List { path: path("/srv") })).unwrap();
    for op in [
        "BrowseOpen",
        "BrowseList",
        "BrowseCheck",
        "BrowseGitRead",
        "BrowseWorktreeRemove",
        "BrowseBranchList",
        "BrowseWorktreeAdd",
        "BrowseClose",
    ] {
        browse_verb["operation"]["op"] = serde_json::json!(op);
        assert!(serde_json::from_value::<WireEnvelope>(browse_verb.clone()).is_err());
    }

    // A tab capability's bytes in the grant field are a different grant.
    let tab_identity = frame(Operation::Close).identity;
    let mut borrowed = serde_json::to_value(&identity).unwrap();
    borrowed["grant"] = serde_json::to_value(&tab_identity.tab).unwrap();
    let borrowed: BrowseIdentity = serde_json::from_value(borrowed).unwrap();
    assert!(!borrowed.matches(&identity));
    // An identity that names a tab is not a browse identity at all, and the
    // reverse.
    assert!(
        serde_json::from_value::<BrowseIdentity>(serde_json::to_value(&tab_identity).unwrap())
            .is_err()
    );
    assert!(serde_json::from_value::<Identity>(serde_json::to_value(&identity).unwrap()).is_err());
}

// ── Editing, media, file operations, diff and branches (explorer-editing-and-git-actions F1) ──

fn version(size: u64) -> FileVersionWire {
    FileVersionWire {
        size,
        modified: Some((1_700_000_000, 5)),
        hash: 0xfeed,
    }
}

fn chunk(bytes: &[u8]) -> Chunk {
    Chunk::new(bytes.to_vec()).unwrap()
}

/// A request frame stamped for the root `/root` at generation 1.
fn request(operation: Operation) -> WireEnvelope {
    frame(operation)
}

#[test]
fn capability_flags_for_the_new_operations_default_to_false_for_an_older_companion() {
    // An older companion's frame has none of the new fields.
    let legacy: Capabilities = serde_json::from_str(
        r#"{"target":"LinuxX64","tmux":false,"opencode":true,"shell_cwd":false,"helper_version":"0.2.0","grok":true}"#,
    )
    .unwrap();
    assert!(!legacy.editing);
    assert!(!legacy.media);
    assert!(!legacy.file_ops);
    assert!(!legacy.git_diff);
    assert!(!legacy.git_branches);
    assert!(!legacy.git_branch_delete);
    assert!(!legacy.git_history);
    assert!(!legacy.git_worktrees);
    assert!(!legacy.git_discard);
    // The protocol stays at major 1: the additions are not a new version.
    assert_eq!(PROTOCOL_MAJOR, 1);
    let current: Capabilities = serde_json::from_str(
        r#"{"target":"LinuxX64","tmux":false,"opencode":false,"shell_cwd":true,"helper_version":"0.2.0","editing":true,"media":true,"file_ops":true,"git_diff":true,"git_branches":true}"#,
    )
    .unwrap();
    assert!(current.editing && current.media && current.file_ops);
    assert!(current.git_diff && current.git_branches);
    // A frame of another major is refused whatever it carries.
    let mut next = frame(Operation::Heartbeat);
    next.major = PROTOCOL_MAJOR + 1;
    assert_eq!(next.validate(), Err(ProtocolError::Version));
}

#[test]
fn document_reads_carry_the_server_version_and_stay_consistent_and_bounded() {
    let open = request(Operation::DocumentOpen {
        path: path("/root/a.txt"),
        grant: None,
    });
    open.validate_request(&path("/root"), None).unwrap();
    let text = |offset, data: &[u8], done, version: Option<FileVersionWire>, writable| {
        response(
            &open,
            Operation::DocumentResult {
                path: path("/root/a.txt"),
                kind: PreviewKind::Text,
                version,
                writable,
                offset,
                data: chunk(data),
                done,
            },
        )
    };
    // A single-frame document.
    let mut one = ReplyProgress::new(open.clone()).unwrap();
    one.accept(&text(0, b"hello\n", true, Some(version(6)), true))
        .unwrap();
    one.finish().unwrap();
    // A stream that restates a different version or writability is refused.
    let mut changed = ReplyProgress::new(open.clone()).unwrap();
    changed
        .accept(&text(0, b"hel", false, Some(version(6)), true))
        .unwrap();
    assert!(changed
        .accept(&text(3, b"lo\n", true, Some(version(7)), true))
        .is_err());
    let mut flipped = ReplyProgress::new(open.clone()).unwrap();
    flipped
        .accept(&text(0, b"hel", false, Some(version(6)), true))
        .unwrap();
    assert!(flipped
        .accept(&text(3, b"lo\n", true, Some(version(6)), false))
        .is_err());
    // The stated size is the bytes the stream carries.
    let mut short = ReplyProgress::new(open.clone()).unwrap();
    assert_eq!(
        short.accept(&text(0, b"hello\n", true, Some(version(99)), true)),
        Err(ProtocolError::Transfer)
    );
    // Text without a version, and a version on a non-text result, are malformed.
    assert_eq!(
        text(0, b"x", true, None, true).validate(),
        Err(ProtocolError::Malformed)
    );
    let binary = response(
        &open,
        Operation::DocumentResult {
            path: path("/root/a.txt"),
            kind: PreviewKind::Binary,
            version: Some(version(0)),
            writable: false,
            offset: 0,
            data: chunk(b""),
            done: true,
        },
    );
    assert_eq!(binary.validate(), Err(ProtocolError::Malformed));
    // Content never travels for a non-text result, and NUL is binary.
    let content_on_binary = response(
        &open,
        Operation::DocumentResult {
            path: path("/root/a.txt"),
            kind: PreviewKind::Binary,
            version: None,
            writable: false,
            offset: 0,
            data: chunk(b"x"),
            done: true,
        },
    );
    assert_eq!(content_on_binary.validate(), Err(ProtocolError::Limit));
    assert_eq!(
        text(0, b"a\0b", true, Some(version(3)), true).validate(),
        Err(ProtocolError::Malformed)
    );
    // Past the 2 MiB document cap.
    let past = text(MAX_PREVIEW_BYTES, b"x", true, Some(version(1)), true);
    assert_eq!(past.validate(), Err(ProtocolError::Limit));
    // A reply for another path or from another epoch, generation or authority.
    let foreign = response(
        &open,
        Operation::DocumentResult {
            path: path("/root/b.txt"),
            kind: PreviewKind::Missing,
            version: None,
            writable: false,
            offset: 0,
            data: chunk(b""),
            done: true,
        },
    );
    assert_eq!(
        foreign.validate_reply(&open),
        Err(ProtocolError::UnexpectedResponse)
    );
    // A path outside the root is not a document the client may ask for.
    let outside = request(Operation::DocumentOpen {
        path: path("/elsewhere/a.txt"),
        grant: None,
    });
    assert_eq!(
        outside.validate_request(&path("/root"), None),
        Err(ProtocolError::Path)
    );
}

#[test]
fn media_reads_are_bounded_to_16_mib_and_end_exactly_at_the_stated_size() {
    assert_eq!(MAX_MEDIA_BYTES, 16 * 1024 * 1024);
    let read = request(Operation::MediaRead {
        path: path("/root/pic.png"),
        grant: None,
    });
    read.validate_request(&path("/root"), None).unwrap();
    let media = |state, size, offset, data: &[u8], done| {
        response(
            &read,
            Operation::MediaResult {
                path: path("/root/pic.png"),
                state,
                size,
                offset,
                data: chunk(data),
                done,
            },
        )
    };
    let mut progress = ReplyProgress::new(read.clone()).unwrap();
    progress
        .accept(&media(MediaState::Loaded, 6, 0, b"abc", false))
        .unwrap();
    progress
        .accept(&media(MediaState::Loaded, 6, 3, b"def", true))
        .unwrap();
    progress.finish().unwrap();
    assert_eq!(progress.received_bytes(), 6);
    // An empty media file is one empty final frame.
    let mut empty = ReplyProgress::new(read.clone()).unwrap();
    empty
        .accept(&media(MediaState::Loaded, 0, 0, b"", true))
        .unwrap();
    empty.finish().unwrap();
    // A stream that ends short, restates its size, skips ahead or is not final
    // with empty bytes is refused.
    let mut short = ReplyProgress::new(read.clone()).unwrap();
    short
        .accept(&media(MediaState::Loaded, 6, 0, b"abc", false))
        .unwrap();
    assert!(short
        .accept(&media(MediaState::Loaded, 6, 3, b"de", true))
        .is_err());
    assert_eq!(
        media(MediaState::Loaded, 6, 0, b"abc", true).validate(),
        Err(ProtocolError::Limit)
    );
    let mut restated = ReplyProgress::new(read.clone()).unwrap();
    restated
        .accept(&media(MediaState::Loaded, 6, 0, b"abc", false))
        .unwrap();
    assert!(restated
        .accept(&media(MediaState::Loaded, 9, 3, b"def", true))
        .is_err());
    let mut gap = ReplyProgress::new(read.clone()).unwrap();
    assert!(gap
        .accept(&media(MediaState::Loaded, 6, 3, b"def", true))
        .is_err());
    // Nothing past the cap is ever described as loaded.
    assert_eq!(
        media(MediaState::Loaded, MAX_MEDIA_BYTES + 1, 0, b"x", false).validate(),
        Err(ProtocolError::Limit)
    );
    // A file over the cap is a size message only: its bytes never travel.
    media(MediaState::TooLarge, 20 * 1024 * 1024, 0, b"", true)
        .validate()
        .unwrap();
    assert_eq!(
        media(MediaState::TooLarge, 20 * 1024 * 1024, 0, b"x", true).validate(),
        Err(ProtocolError::Limit)
    );
    // The whole file in bounded chunks fits the cap exactly.
    let mut full = ReplyProgress::new(read.clone()).unwrap();
    let zeros = vec![0u8; MAX_CHUNK_BYTES];
    let mut offset = 0u64;
    while offset < MAX_MEDIA_BYTES {
        let done = offset + MAX_CHUNK_BYTES as u64 == MAX_MEDIA_BYTES;
        full.accept(&media(
            MediaState::Loaded,
            MAX_MEDIA_BYTES,
            offset,
            &zeros,
            done,
        ))
        .unwrap();
        offset += MAX_CHUNK_BYTES as u64;
    }
    full.finish().unwrap();
    assert_eq!(full.received_bytes(), MAX_MEDIA_BYTES);
}

#[test]
fn a_save_is_a_bounded_chunked_upload_confined_to_the_current_or_owning_root() {
    let root = path("/root");
    let begin = |owner: Option<OwningRoot>, target: &str, total| {
        request(Operation::SaveBegin {
            save_id: 1,
            path: path(target),
            expected: version(10),
            overwrite: false,
            owner,
            total,
        })
    };
    begin(None, "/root/a.txt", 10)
        .validate_request(&root, None)
        .unwrap();
    // The current root confines a save with no owner.
    assert_eq!(
        begin(None, "/old/a.txt", 10).validate_request(&root, None),
        Err(ProtocolError::Path)
    );
    // A retained document is confined to the root that owned it, not to the
    // current one, and not to anything else.
    let owner = OwningRoot {
        generation: 1,
        path: path("/old"),
    };
    begin(Some(owner.clone()), "/old/dir/a.txt", 10)
        .validate_request(&root, None)
        .unwrap();
    assert_eq!(
        begin(Some(owner.clone()), "/root/a.txt", 10).validate_request(&root, None),
        Err(ProtocolError::Path)
    );
    assert_eq!(
        begin(Some(owner), "/older/a.txt", 10).validate_request(&root, None),
        Err(ProtocolError::Path)
    );
    // Bounds: the 2 MiB save cap, non-zero ids and generations.
    assert_eq!(
        begin(None, "/root/a.txt", MAX_SAVE_BYTES + 1).validate(),
        Err(ProtocolError::Limit)
    );
    begin(None, "/root/a.txt", MAX_SAVE_BYTES)
        .validate()
        .unwrap();
    begin(None, "/root/a.txt", 0).validate().unwrap();
    assert_eq!(
        begin(
            Some(OwningRoot {
                generation: 0,
                path: path("/old"),
            }),
            "/old/a.txt",
            1,
        )
        .validate(),
        Err(ProtocolError::Identity)
    );
    let chunk_frame = |id, offset, bytes: &[u8]| {
        request(Operation::SaveChunk {
            save_id: id,
            offset,
            data: chunk(bytes),
        })
    };
    chunk_frame(1, 0, b"abc").validate().unwrap();
    assert_eq!(
        chunk_frame(0, 0, b"abc").validate(),
        Err(ProtocolError::Identity)
    );
    assert_eq!(
        chunk_frame(1, MAX_SAVE_BYTES, b"a").validate(),
        Err(ProtocolError::Limit)
    );
    for operation in [
        Operation::SaveCommit { save_id: 0 },
        Operation::SaveAbort { save_id: 0 },
    ] {
        assert_eq!(request(operation).validate(), Err(ProtocolError::Identity));
    }
    // Replies: each begin, chunk and abort is acknowledged; the commit alone
    // answers with the outcome of the same save.
    for operation in [
        begin(None, "/root/a.txt", 3).operation,
        chunk_frame(1, 0, b"abc").operation,
        Operation::SaveAbort { save_id: 1 },
    ] {
        let asked = request(operation);
        response(&asked, Operation::Ack)
            .validate_reply(&asked)
            .unwrap();
        assert_eq!(
            response(
                &asked,
                Operation::Closed {
                    confirmed: true,
                    write_continues: false
                }
            )
            .validate_reply(&asked),
            Err(ProtocolError::UnexpectedResponse)
        );
    }
    let commit = request(Operation::SaveCommit { save_id: 7 });
    let saved = |id| {
        response(
            &commit,
            Operation::SaveResult {
                save_id: id,
                outcome: SaveWire::Saved {
                    version: version(3),
                    recreated: false,
                },
            },
        )
    };
    saved(7).validate_reply(&commit).unwrap();
    assert_eq!(
        saved(8).validate_reply(&commit),
        Err(ProtocolError::UnexpectedResponse)
    );
    for outcome in [
        SaveWire::Conflict {
            disk: DiskWire::Changed,
        },
        SaveWire::Failed {
            reason: SaveFailure::Unauthorized,
        },
    ] {
        response(
            &commit,
            Operation::SaveResult {
                save_id: 7,
                outcome,
            },
        )
        .validate_reply(&commit)
        .unwrap();
    }
    // The version is only ever echoed back as the server stamped it.
    let wire = serde_json::to_string(&version(3)).unwrap();
    assert_eq!(
        serde_json::from_str::<FileVersionWire>(&wire).unwrap(),
        version(3)
    );
    assert!(serde_json::from_str::<FileVersionWire>(
        r#"{"size":1,"modified":null,"hash":1,"extra":true}"#
    )
    .is_err());
}

#[test]
fn file_operation_and_delete_requests_are_root_confined_and_pair_with_their_replies() {
    let root = path("/root");
    let create = request(Operation::FileCreate {
        folder: path("/root/dir"),
        name: "new.txt".into(),
        directory: false,
    });
    create.validate_request(&root, None).unwrap();
    let outside = request(Operation::FileCreate {
        folder: path("/etc"),
        name: "new.txt".into(),
        directory: false,
    });
    assert_eq!(
        outside.validate_request(&root, None),
        Err(ProtocolError::Path)
    );
    // A name is data, not a path: the server refuses `../x`, the frame only
    // bounds its size.
    request(Operation::FileCreate {
        folder: path("/root"),
        name: "../x".into(),
        directory: false,
    })
    .validate()
    .unwrap();
    assert_eq!(
        request(Operation::FileCreate {
            folder: path("/root"),
            name: "n".repeat(MAX_WIRE_TEXT_BYTES + 1),
            directory: false,
        })
        .validate(),
        Err(ProtocolError::Limit)
    );
    let rename = request(Operation::FileRename {
        path: path("/root/a"),
        name: "b".into(),
    });
    rename.validate_request(&root, None).unwrap();
    let moved = request(Operation::FileMove {
        path: path("/root/a"),
        destination: path("/root/dir"),
    });
    moved.validate_request(&root, None).unwrap();
    assert_eq!(
        request(Operation::FileMove {
            path: path("/root/a"),
            destination: path("/tmp"),
        })
        .validate_request(&root, None),
        Err(ProtocolError::Path)
    );
    for asked in [&create, &rename, &moved] {
        for reply in [
            FileOpReply::Done {
                done: FileOpWire::NoChange,
            },
            FileOpReply::Failed {
                reason: FileFailure::NameTaken,
            },
        ] {
            response(asked, Operation::FileOpResult { reply })
                .validate_reply(asked)
                .unwrap();
        }
    }
    let check = request(Operation::DeleteCheck {
        path: path("/root/a"),
    });
    check.validate_request(&root, None).unwrap();
    response(
        &check,
        Operation::DeleteChecked {
            path: path("/root/a"),
            recoverable: true,
        },
    )
    .validate_reply(&check)
    .unwrap();
    assert_eq!(
        response(
            &check,
            Operation::DeleteChecked {
                path: path("/root/b"),
                recoverable: true,
            },
        )
        .validate_reply(&check),
        Err(ProtocolError::UnexpectedResponse)
    );
    let delete = request(Operation::DeletePermanent {
        path: path("/root/a"),
        recheck: true,
    });
    delete.validate_request(&root, None).unwrap();
    assert_eq!(
        request(Operation::DeletePermanent {
            path: path("/other"),
            recheck: false,
        })
        .validate_request(&root, None),
        Err(ProtocolError::Path)
    );
    for outcome in [
        DeleteWire::NoLongerRecoverable,
        DeleteWire::Partial {
            removed: 2,
            failures: 1,
        },
        DeleteWire::Refused {
            reason: FileFailure::OutsideRoot,
        },
    ] {
        response(&delete, Operation::DeleteResult { outcome })
            .validate_reply(&delete)
            .unwrap();
    }
    // A delete is never answered by a file operation reply, and vice versa.
    assert_eq!(
        response(
            &delete,
            Operation::FileOpResult {
                reply: FileOpReply::Done {
                    done: FileOpWire::NoChange
                },
            },
        )
        .validate_reply(&delete),
        Err(ProtocolError::UnexpectedResponse)
    );
}

#[test]
fn diff_and_branch_list_reads_are_chunked_contiguous_and_bounded() {
    let root = path("/root");
    let diff = request(Operation::DiffRead {
        side: made_remote::git_diff::DiffSide::WorkingTree,
        path: path("/root/src/a.rs"),
        original: None,
    });
    diff.validate_request(&root, None).unwrap();
    assert_eq!(
        request(Operation::DiffRead {
            side: made_remote::git_diff::DiffSide::Staged,
            path: path("/root/a"),
            original: Some(path("/elsewhere/a")),
        })
        .validate_request(&root, None),
        Err(ProtocolError::Path)
    );
    let part = |state, offset, data: &[u8], done| {
        response(
            &diff,
            Operation::DiffResult {
                state,
                offset,
                data: chunk(data),
                done,
            },
        )
    };
    let mut progress = ReplyProgress::new(diff.clone()).unwrap();
    // A multibyte character split across frames is one character.
    let text = "diff --git é".as_bytes();
    progress
        .accept(&part(DiffState::Text, 0, &text[..11], false))
        .unwrap();
    progress
        .accept(&part(DiffState::Text, 11, &text[11..], true))
        .unwrap();
    progress.finish().unwrap();
    let mut broken = ReplyProgress::new(diff.clone()).unwrap();
    assert!(broken
        .accept(&part(DiffState::Text, 0, &[0xff, 0xfe], true))
        .is_err());
    let mut restated = ReplyProgress::new(diff.clone()).unwrap();
    restated
        .accept(&part(DiffState::Text, 0, b"a", false))
        .unwrap();
    assert!(restated
        .accept(&part(DiffState::Unavailable, 1, b"b", true))
        .is_err());
    // Past the 2 MiB diff cap, and bytes on a too-large marker.
    assert_eq!(
        part(DiffState::Text, MAX_DIFF_WIRE_BYTES, b"x", true).validate(),
        Err(ProtocolError::Limit)
    );
    assert_eq!(
        part(DiffState::TooLarge, 0, b"x", true).validate(),
        Err(ProtocolError::Limit)
    );
    part(DiffState::TooLarge, 0, b"", true).validate().unwrap();

    let list = request(Operation::BranchRead);
    list.validate_request(&root, None).unwrap();
    let branches = |offset, data: &[u8], done| {
        response(
            &list,
            Operation::BranchListResult {
                offset,
                data: chunk(data),
                done,
            },
        )
    };
    let mut stream = ReplyProgress::new(list.clone()).unwrap();
    stream.accept(&branches(0, b"{\"a\"", false)).unwrap();
    assert!(stream.accept(&branches(9, b":1}", true)).is_err());
    assert_eq!(
        branches(MAX_BRANCH_WIRE_BYTES, b"x", true).validate(),
        Err(ProtocolError::Limit)
    );
    // The commit history follows the same rules; its request names commits by
    // full object id only and asks for a bounded list.
    use made_remote::git_history::{CommitId, HistoryQuery, MAX_HISTORY_COMMITS};
    let log = |limit| {
        request(Operation::HistoryRead {
            query: HistoryQuery::Log { limit, known: None },
        })
    };
    log(MAX_HISTORY_COMMITS)
        .validate_request(&root, None)
        .unwrap();
    assert_eq!(
        log(MAX_HISTORY_COMMITS + 1).validate(),
        Err(ProtocolError::Limit)
    );
    let read = log(200);
    let history = |offset, data: &[u8], done| {
        response(
            &read,
            Operation::HistoryResult {
                offset,
                data: chunk(data),
                done,
            },
        )
    };
    let mut stream = ReplyProgress::new(read.clone()).unwrap();
    stream.accept(&history(0, b"{\"a\"", false)).unwrap();
    assert!(stream.accept(&history(9, b":1}", true)).is_err());
    assert_eq!(
        history(MAX_HISTORY_WIRE_BYTES, b"x", true).validate(),
        Err(ProtocolError::Limit)
    );
    for bad in [
        "HEAD",
        "--output=x",
        "abc123",
        &"g".repeat(40),
        &"a".repeat(41),
    ] {
        assert!(CommitId::parse(bad).is_none(), "{bad}");
        assert!(serde_json::from_str::<CommitId>(&format!("{bad:?}")).is_err());
    }

    // The structured payload helpers refuse more than their cap.
    let value = made_remote::git_branch::BranchListRead::Unavailable {
        reason: "x".repeat(64),
    };
    let bytes = encode_structured(&value, 1024).unwrap();
    assert_eq!(
        decode_structured::<made_remote::git_branch::BranchListRead>(&bytes, 1024).unwrap(),
        value
    );
    assert_eq!(encode_structured(&value, 8), Err(ProtocolError::Limit));
    assert_eq!(
        decode_structured::<made_remote::git_branch::BranchListRead>(&bytes, 8),
        Err(ProtocolError::Limit)
    );
    assert_eq!(
        decode_structured::<made_remote::git_branch::BranchListRead>(b"{", 1024),
        Err(ProtocolError::Malformed)
    );
}

#[test]
fn a_branch_write_is_a_start_request_acknowledged_within_the_rpc_bound_and_polled_for_its_result() {
    use made_remote::git_branch::{BranchOutcome, BranchWrite};
    // Every request of the surface is held to the SSH-09 ten-second bound; git
    // itself is not, so the write is a start plus a status read.
    assert_eq!(RPC_BOUND, std::time::Duration::from_secs(10));
    assert!(WRITE_POLL_INTERVAL < RPC_BOUND);
    let root = path("/root");
    let start = request(Operation::BranchWriteStart {
        write: BranchWrite::Switch {
            name: "main".into(),
        },
    });
    start.validate_request(&root, None).unwrap();
    response(
        &start,
        Operation::BranchWriteStarted {
            write_id: 4,
            fresh: true,
        },
    )
    .validate_reply(&start)
    .unwrap();
    assert_eq!(
        response(
            &start,
            Operation::BranchWriteStarted {
                write_id: 0,
                fresh: true,
            },
        )
        .validate(),
        Err(ProtocolError::Identity)
    );
    // The start request is not answered by a finished outcome: that is a later
    // status read, never a held-open reply.
    assert_eq!(
        response(
            &start,
            Operation::BranchWriteState {
                write_id: 4,
                state: WriteState::Running,
            },
        )
        .validate_reply(&start),
        Err(ProtocolError::UnexpectedResponse)
    );
    let status = request(Operation::BranchWriteStatus { write_id: 4 });
    status.validate_request(&root, None).unwrap();
    for state in [
        WriteState::Running,
        WriteState::Unknown,
        WriteState::Finished {
            outcome: BranchOutcome::Refused {
                message: "dirty".into(),
            },
        },
    ] {
        response(&status, Operation::BranchWriteState { write_id: 4, state })
            .validate_reply(&status)
            .unwrap();
    }
    assert_eq!(
        response(
            &status,
            Operation::BranchWriteState {
                write_id: 5,
                state: WriteState::Running,
            },
        )
        .validate_reply(&status),
        Err(ProtocolError::UnexpectedResponse)
    );
    // Bounded text on both directions.
    assert_eq!(
        request(Operation::BranchWriteStart {
            write: BranchWrite::Create {
                name: "n".repeat(MAX_WIRE_TEXT_BYTES + 1),
            },
        })
        .validate(),
        Err(ProtocolError::Limit)
    );
    assert_eq!(
        response(
            &status,
            Operation::BranchWriteState {
                write_id: 4,
                state: WriteState::Finished {
                    outcome: BranchOutcome::Refused {
                        message: "m".repeat(MAX_WIRE_TEXT_BYTES + 1),
                    },
                },
            },
        )
        .validate(),
        Err(ProtocolError::Limit)
    );
    // Branch names ride as data in a typed operation: never an argument vector.
    let hostile = Operation::BranchWriteStart {
        write: BranchWrite::Switch {
            name: "--orphan; rm -rf /".into(),
        },
    };
    let wire = serde_json::to_string(&hostile).unwrap();
    assert_eq!(serde_json::from_str::<Operation>(&wire).unwrap(), hostile);
}

#[test]
fn new_operations_are_routed_by_authority_epoch_generation_and_request_id() {
    let asked = [
        Operation::DocumentOpen {
            path: path("/root/a"),
            grant: None,
        },
        Operation::MediaRead {
            path: path("/root/a.png"),
            grant: None,
        },
        Operation::SaveCommit { save_id: 1 },
        Operation::DeleteCheck {
            path: path("/root/a"),
        },
        Operation::BranchRead,
        Operation::BranchWriteStatus { write_id: 1 },
    ];
    let reply_for = |operation: &Operation| match operation {
        Operation::DocumentOpen { path, grant: None } => Operation::DocumentResult {
            path: path.clone(),
            kind: PreviewKind::Missing,
            version: None,
            writable: false,
            offset: 0,
            data: chunk(b""),
            done: true,
        },
        Operation::MediaRead { path, grant: None } => Operation::MediaResult {
            path: path.clone(),
            state: MediaState::Missing,
            size: 0,
            offset: 0,
            data: chunk(b""),
            done: true,
        },
        Operation::SaveCommit { save_id } => Operation::SaveResult {
            save_id: *save_id,
            outcome: SaveWire::Conflict {
                disk: DiskWire::Missing,
            },
        },
        Operation::DeleteCheck { path } => Operation::DeleteChecked {
            path: path.clone(),
            recoverable: false,
        },
        Operation::BranchRead => Operation::BranchListResult {
            offset: 0,
            data: chunk(b""),
            done: true,
        },
        Operation::BranchWriteStatus { write_id } => Operation::BranchWriteState {
            write_id: *write_id,
            state: WriteState::Unknown,
        },
        _ => unreachable!(),
    };
    for operation in asked {
        let asked = request(operation);
        let good = response(&asked, reply_for(&asked.operation));
        good.validate_reply(&asked).unwrap();
        // Another tab, authority, epoch, generation or request id.
        let mut other = good.clone();
        other.identity.tab = TabCapability::random().unwrap();
        assert_eq!(other.validate_reply(&asked), Err(ProtocolError::Identity));
        let mut other = good.clone();
        other.identity.authority = AuthorityId([9; 16]);
        assert_eq!(other.validate_reply(&asked), Err(ProtocolError::Identity));
        let mut other = good.clone();
        other.identity.epoch += 1;
        assert_eq!(other.validate_reply(&asked), Err(ProtocolError::Identity));
        let mut other = good.clone();
        other.identity.generation += 1;
        assert_eq!(other.validate_reply(&asked), Err(ProtocolError::Identity));
        let mut other = good.clone();
        other.request_id += 1;
        assert_eq!(other.validate_reply(&asked), Err(ProtocolError::Identity));
        // A server reply is never a valid request.
        assert_eq!(
            good.validate_request(&path("/root"), None),
            Err(ProtocolError::UnexpectedResponse)
        );
    }
}

#[test]
fn malformed_and_oversized_new_frames_are_rejected_before_use() {
    // The wire shapes are closed: no unknown field survives.
    for raw in [
        r#"{"op":"SaveBegin","data":{"save_id":1,"path":[47,114],"expected":{"size":1,"modified":null,"hash":1},"overwrite":false,"owner":null,"total":1,"force":true}}"#,
        r#"{"op":"FileCreate","data":{"folder":[47,114],"name":"a","directory":false,"mode":511}}"#,
        r#"{"op":"DeletePermanent","data":{"path":[47,114],"recheck":true,"follow":true}}"#,
    ] {
        assert!(serde_json::from_str::<Operation>(raw).is_err(), "{raw}");
    }
    // An encoded frame past the frame bound is refused on both ends.
    let big = request(Operation::BranchWriteStart {
        write: made_remote::git_branch::BranchWrite::Switch {
            name: "n".repeat(MAX_WIRE_TEXT_BYTES),
        },
    });
    let bytes = encode(&big).unwrap();
    let mut decoder = FrameDecoder::new();
    let (used, decoded) = decoder.push(&bytes).unwrap();
    assert_eq!(used, bytes.len());
    assert_eq!(decoded, Some(big));
    let mut hostile = FrameDecoder::new();
    assert_eq!(
        hostile.push(&((MAX_FRAME_BYTES + 1) as u32).to_be_bytes()),
        Err(ProtocolError::Limit)
    );
    // A stale frame (generation 0, request id 0) is rejected at decode.
    let mut stale = request(Operation::BranchRead);
    stale.identity.generation = 0;
    assert_eq!(stale.validate(), Err(ProtocolError::Identity));
    let mut stale = request(Operation::BranchRead);
    stale.request_id = 0;
    assert_eq!(stale.validate(), Err(ProtocolError::Identity));
    // The wire frames of the new operations decode into the same value.
    for operation in [
        Operation::DocumentOpen {
            path: path("/root/a"),
            grant: None,
        },
        Operation::SaveChunk {
            save_id: 1,
            offset: 0,
            data: chunk(b"abc"),
        },
        Operation::DeletePermanent {
            path: path("/root/a"),
            recheck: false,
        },
        Operation::BranchWriteStatus { write_id: 3 },
    ] {
        let original = request(operation);
        let bytes = encode(&original).unwrap();
        let mut decoder = FrameDecoder::new();
        assert_eq!(decoder.push(&bytes).unwrap().1, Some(original));
    }
}

#[test]
fn a_kept_root_is_declared_and_released_by_acknowledged_requests() {
    let owner = OwningRoot {
        generation: 3,
        path: path("/old"),
    };
    let retain = request(Operation::RetainRoot {
        owner: owner.clone(),
    });
    retain.validate_request(&path("/root"), None).unwrap();
    response(&retain, Operation::Ack)
        .validate_reply(&retain)
        .unwrap();
    assert_eq!(
        response(
            &retain,
            Operation::Closed {
                confirmed: true,
                write_continues: false
            }
        )
        .validate_reply(&retain),
        Err(ProtocolError::UnexpectedResponse)
    );
    assert_eq!(
        request(Operation::RetainRoot {
            owner: OwningRoot {
                generation: 0,
                path: path("/old")
            }
        })
        .validate(),
        Err(ProtocolError::Identity)
    );
    let release = request(Operation::ReleaseRoot);
    release.validate_request(&path("/root"), None).unwrap();
    response(&release, Operation::Ack)
        .validate_reply(&release)
        .unwrap();
    for operation in [Operation::RetainRoot { owner }, Operation::ReleaseRoot] {
        let original = request(operation);
        let bytes = encode(&original).unwrap();
        assert_eq!(FrameDecoder::new().push(&bytes).unwrap().1, Some(original));
    }
}

mod discard {
    //! Discards on the server: what travels, in which parts, and its bounds.
    use super::*;
    use made_remote::git_discard::{
        record_states, DiscardOutcome, FileAfter, PathOutcome, RecordedState, SkipReason,
    };

    fn git_path(bytes: &[u8]) -> GitPath {
        GitPath::new(bytes).unwrap()
    }

    fn record(state: &RecordedState) -> DiscardRecord {
        serde_json::from_value(serde_json::json!({
            "s": serde_json::to_value(state).unwrap(),
            "k": "AAAAAAAAAAAAAAAAAAAAAA==",
        }))
        .unwrap()
    }

    /// The record of a real file, with content.
    fn file_record() -> DiscardRecord {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("a"), "content").unwrap();
        record(&record_states(temp.path(), &["a".into()])[0])
    }

    fn begin(verb: DiscardVerb, paths: u32, parts: u32, total: u64) -> Operation {
        Operation::DiscardBegin {
            transfer_id: 1,
            verb,
            root: path("/repo/root"),
            toplevel: path("/repo"),
            paths,
            parts,
            total,
        }
    }

    /// Move `bytes` in parts through encoded frames, as a connection does.
    fn transferred(bytes: &[u8], cap: u64) -> Vec<u8> {
        let parts = discard_parts(bytes.len() as u64);
        let mut progress = DiscardProgress::new(parts, bytes.len() as u64, cap).unwrap();
        for part in 0..parts {
            let sent = request(Operation::DiscardChunk {
                transfer_id: 1,
                part,
                data: discard_part(bytes, part).unwrap(),
            });
            let frame = encode(&sent).unwrap();
            assert!(frame.len() <= MAX_FRAME_BYTES + 4);
            let Some(WireEnvelope {
                operation: Operation::DiscardChunk { part, data, .. },
                ..
            }) = FrameDecoder::new().push(&frame).unwrap().1
            else {
                panic!("a chunk")
            };
            assert!(!progress.is_complete(), "whole before its last part");
            progress.append(part, &data).unwrap();
        }
        assert!(discard_part(bytes, parts).is_none());
        progress.finish().unwrap()
    }

    #[test]
    fn any_number_of_exact_paths_travels_in_parts_below_the_frame_bound_both_ways() {
        let seal = file_record();
        let items = DiscardItems(
            (0..10_000_u32)
                .map(|n| DiscardItem {
                    path: git_path(
                        &[b"dir/\xff\xfe-".as_slice(), n.to_string().as_bytes()].concat(),
                    ),
                    original: None,
                    letter: Some('M'),
                    record: Some(seal.clone()),
                })
                .collect(),
        );
        let bytes = items.encode(DiscardVerb::Restore).unwrap();
        assert!(bytes.len() > MAX_FRAME_BYTES, "more than one frame holds");
        let whole = transferred(&bytes, MAX_DISCARD_BYTES);
        let back = DiscardItems::decode(DiscardVerb::Restore, 10_000, &whole).unwrap();
        assert!(back == items, "every name came back byte for byte");
        let answer = DiscardAnswer::Written {
            results: items
                .0
                .iter()
                .map(|item| PathAnswer {
                    path: item.path.clone(),
                    result: OutcomeWire::Skipped(SkipWire::ChangedSinceAsked),
                })
                .collect(),
            message: Some("warning: external filter failed".into()),
        };
        let bytes = answer.encode().unwrap();
        assert!(bytes.len() > MAX_FRAME_BYTES);
        let whole = transferred(&bytes, MAX_DISCARD_ANSWER_BYTES);
        assert!(DiscardAnswer::decode(DiscardVerb::Restore, &items, &whole).unwrap() == answer);
    }

    #[test]
    fn gaps_repeats_too_many_oversized_empty_and_unfinished_parts_are_rejected() {
        let three = || DiscardProgress::new(3, 30, MAX_DISCARD_BYTES).unwrap();
        let ten = chunk(&[b'x'; 10]);
        // In order, complete only after the last one.
        let mut whole = three();
        for part in 0..3 {
            assert!(!whole.is_complete());
            assert_eq!(whole.next_part(), part);
            whole.append(part, &ten).unwrap();
        }
        assert_eq!(whole.append(3, &ten), Err(ProtocolError::Transfer));
        assert_eq!(whole.finish().unwrap().len(), 30);
        // A gap, a first part that is not the first, a repeat.
        assert_eq!(three().append(1, &ten), Err(ProtocolError::Transfer));
        let mut gap = three();
        gap.append(0, &ten).unwrap();
        assert_eq!(gap.append(2, &ten), Err(ProtocolError::Transfer));
        let mut repeat = three();
        repeat.append(0, &ten).unwrap();
        assert_eq!(repeat.append(0, &ten), Err(ProtocolError::Transfer));
        // Nothing in it, more than stated, and more than is left for the rest.
        assert_eq!(three().append(0, &chunk(b"")), Err(ProtocolError::Transfer));
        assert_eq!(
            three().append(0, &chunk(&[b'x'; 31])),
            Err(ProtocolError::Transfer)
        );
        assert_eq!(
            three().append(0, &chunk(&[b'x'; 29])),
            Err(ProtocolError::Transfer),
            "two more parts cannot share one byte"
        );
        // The last part ends exactly where it was stated to end.
        let mut short = three();
        short.append(0, &ten).unwrap();
        short.append(1, &ten).unwrap();
        assert_eq!(
            short.append(2, &chunk(&[b'x'; 9])),
            Err(ProtocolError::Transfer)
        );
        let mut unfinished = three();
        unfinished.append(0, &ten).unwrap();
        assert_eq!(unfinished.finish(), Err(ProtocolError::Transfer));
        assert_eq!(
            DiscardProgress::new(2, 30, MAX_DISCARD_BYTES)
                .unwrap()
                .finish(),
            Err(ProtocolError::Transfer)
        );
        // Sizes no transfer can have.
        for (parts, total) in [
            (0, 1),
            (2, 1),
            (1, MAX_CHUNK_BYTES as u64 + 1),
            (MAX_DISCARD_PARTS + 1, MAX_DISCARD_BYTES),
            (MAX_DISCARD_PARTS, MAX_DISCARD_BYTES + 1),
        ] {
            assert_eq!(
                DiscardProgress::new(parts, total, MAX_DISCARD_BYTES).err(),
                Some(ProtocolError::Limit),
                "{parts} parts of {total} bytes"
            );
        }
        // One part is one chunk at most, whatever its transfer.
        assert!(Chunk::new(vec![0; MAX_CHUNK_BYTES + 1]).is_err());
    }

    #[test]
    fn every_bound_of_a_discard_request_is_refused_before_anything_is_sent() {
        assert_eq!(MAX_DISCARD_PATHS, 100_000);
        assert_eq!(MAX_DISCARD_BYTES, 64 * 1024 * 1024);
        assert_eq!(MAX_DISCARD_RECORDINGS, 4);
        assert_eq!(DISCARD_IDLE, std::time::Duration::from_secs(30));
        let item = |n: u32| DiscardItem::path(git_path(format!("f{n}").as_bytes()));
        // One path too many.
        let many = DiscardItems((0..=MAX_DISCARD_PATHS).map(item).collect());
        assert_eq!(many.encode(DiscardVerb::Record), Err(ProtocolError::Limit));
        // Too many bytes for their paths.
        let long = DiscardItems(
            (0..20_000_u32)
                .map(|n| DiscardItem::path(git_path(format!("{n:04095}").as_bytes())))
                .collect(),
        );
        assert_eq!(long.encode(DiscardVerb::Record), Err(ProtocolError::Limit));
        // As many as are promised, with everything a restore carries.
        let seal = file_record();
        let most = DiscardItems(
            (0..MAX_DISCARD_PATHS)
                .map(|n| DiscardItem {
                    path: git_path(format!("{n:0235}").as_bytes()),
                    original: None,
                    letter: Some('M'),
                    record: Some(seal.clone()),
                })
                .collect(),
        );
        let bytes = most.encode(DiscardVerb::Restore).unwrap();
        assert!(bytes.len() as u64 <= MAX_DISCARD_BYTES);
        assert!(discard_parts(bytes.len() as u64) <= MAX_DISCARD_PARTS);
        discard_begin(
            1,
            DiscardVerb::Restore,
            path("/r"),
            path("/r"),
            &most,
            &bytes,
        )
        .unwrap();
        // The frames that state a size, whoever sends them.
        for (operation, refusal) in [
            (
                begin(DiscardVerb::Record, MAX_DISCARD_PATHS + 1, 1, 10),
                ProtocolError::Limit,
            ),
            (
                begin(DiscardVerb::Record, 1, 1025, MAX_DISCARD_BYTES + 1),
                ProtocolError::Limit,
            ),
            (
                begin(DiscardVerb::Record, 1, MAX_DISCARD_PARTS + 1, 100_000),
                ProtocolError::Limit,
            ),
            (
                begin(DiscardVerb::Record, 1, 1, MAX_CHUNK_BYTES as u64 + 1),
                ProtocolError::Limit,
            ),
            (
                begin(DiscardVerb::Record, 0, 0, 0),
                ProtocolError::Malformed,
            ),
            (
                begin(DiscardVerb::Check, 1, 1, 10),
                ProtocolError::Malformed,
            ),
            (
                begin(DiscardVerb::Record, 0, 1, 10),
                ProtocolError::Malformed,
            ),
            (
                Operation::DiscardChunk {
                    transfer_id: 1,
                    part: MAX_DISCARD_PARTS,
                    data: chunk(b"x"),
                },
                ProtocolError::Limit,
            ),
            (
                Operation::DiscardChunk {
                    transfer_id: 1,
                    part: 0,
                    data: chunk(b""),
                },
                ProtocolError::Malformed,
            ),
            (
                Operation::DiscardRead {
                    job_id: 1,
                    part: MAX_DISCARD_PARTS,
                },
                ProtocolError::Limit,
            ),
            (
                Operation::DiscardState {
                    job_id: 1,
                    state: DiscardJobState::Finished {
                        parts: MAX_DISCARD_PARTS,
                        total: MAX_DISCARD_ANSWER_BYTES + 1,
                    },
                },
                ProtocolError::Limit,
            ),
            (
                Operation::DiscardState {
                    job_id: 1,
                    state: DiscardJobState::Finished { parts: 0, total: 0 },
                },
                ProtocolError::Limit,
            ),
        ] {
            assert_eq!(request(operation.clone()).validate(), Err(refusal));
            assert!(encode(&request(operation)).is_err());
        }
        begin(DiscardVerb::Check, 0, 0, 0).validate().unwrap();
    }

    #[test]
    fn a_hostile_list_is_refused_at_its_first_element_too_many() {
        // A fraction of the byte bound, yet more elements than any request or
        // answer has.
        let count = MAX_DISCARD_PATHS as usize + 1;
        let items = format!("[{}]", vec![r#"{"p":"YQ=="}"#; count].join(","));
        assert_eq!(
            DiscardItems::decode(DiscardVerb::Record, u32::MAX, items.as_bytes()),
            Err(ProtocolError::Malformed)
        );
        let asked = DiscardItems(vec![DiscardItem::path(git_path(b"a"))]);
        for (verb, list, element) in [
            (
                DiscardVerb::Submodules,
                "Submodules\":{\"paths",
                r#""YQ==""#,
            ),
            (
                DiscardVerb::Delete,
                "Deleted\":{\"results",
                r#"{"p":"YQ==","r":"Deleted"}"#,
            ),
        ] {
            let answer = format!("{{\"{list}\":[{}]}}}}", vec![element; count].join(","));
            assert_eq!(
                DiscardAnswer::decode(verb, &asked, answer.as_bytes()),
                Err(ProtocolError::Malformed)
            );
        }
        // A path named twice.
        let twice = DiscardItems(vec![asked.0[0].clone(), asked.0[0].clone()]);
        assert_eq!(
            twice.encode(DiscardVerb::Record),
            Err(ProtocolError::Malformed)
        );
        let wire = serde_json::to_vec(&twice).unwrap();
        assert_eq!(
            DiscardItems::decode(DiscardVerb::Record, 2, &wire),
            Err(ProtocolError::Malformed)
        );
        // A count that is not the stated one, and bytes cut in the middle.
        let one = asked.encode(DiscardVerb::Record).unwrap();
        for paths in [0, 2] {
            assert_eq!(
                DiscardItems::decode(DiscardVerb::Record, paths, &one),
                Err(ProtocolError::Malformed)
            );
        }
        assert_eq!(
            DiscardItems::decode(DiscardVerb::Record, 1, &one[..one.len() - 1]),
            Err(ProtocolError::Malformed)
        );
    }

    #[test]
    fn git_paths_are_exact_bytes_with_one_spelling_below_the_top_level() {
        for refused in [
            b"".as_slice(),
            b"/absolute",
            b"a/",
            b"a//b",
            b"./a",
            b"a/.",
            b"../a",
            b"a/../b",
            b"..",
            b"nul\0",
        ] {
            assert_eq!(
                GitPath::new(refused),
                Err(ProtocolError::Path),
                "{refused:?}"
            );
            use base64::Engine;
            let wire = format!(
                "\"{}\"",
                base64::engine::general_purpose::STANDARD.encode(refused)
            );
            assert!(serde_json::from_str::<GitPath>(&wire).is_err());
        }
        assert!(GitPath::new(vec![b'a'; MAX_PATH_BYTES + 1]).is_err());
        assert!(
            serde_json::from_str::<GitPath>(&format!("\"{}\"", "YWFh".repeat(MAX_PATH_BYTES)))
                .is_err()
        );
        for exact in [
            b"bad-\xff".as_slice(),
            b"bad-\xfe",
            b"new\nline",
            b"-option",
            b":(exclude)*.txt",
            b" space ",
            b"a\\b",
            "e\u{301}".as_bytes(),
        ] {
            let path = git_path(exact);
            let back: GitPath =
                serde_json::from_slice(&serde_json::to_vec(&path).unwrap()).unwrap();
            assert_eq!(back.as_bytes(), exact);
            assert!(!format!("{path:?}").contains("bad"));
        }
    }

    #[test]
    fn an_item_has_exactly_what_its_verb_needs() {
        let plain = DiscardItem::path(git_path(b"a"));
        let sealed = file_record();
        let restore = DiscardItem {
            letter: Some('M'),
            record: Some(sealed.clone()),
            ..plain.clone()
        };
        let unstage = DiscardItem {
            letter: Some('R'),
            original: Some(git_path(b"b")),
            ..plain.clone()
        };
        let delete = DiscardItem {
            record: Some(sealed),
            ..plain.clone()
        };
        let verbs = [
            DiscardVerb::Submodules,
            DiscardVerb::Record,
            DiscardVerb::Restore,
            DiscardVerb::Unstage,
            DiscardVerb::Delete,
        ];
        for (item, fits) in [
            (&plain, [true, true, false, false, false]),
            (&restore, [false, false, true, false, false]),
            (&unstage, [false, false, false, true, false]),
            (&delete, [false, false, false, false, true]),
        ] {
            let items = DiscardItems(vec![item.clone()]);
            let wire = serde_json::to_vec(&items).unwrap();
            for (verb, fits) in verbs.into_iter().zip(fits) {
                assert_eq!(items.encode(verb).is_ok(), fits, "{item:?} {verb:?}");
                assert_eq!(
                    DiscardItems::decode(verb, 1, &wire).is_ok(),
                    fits,
                    "a missing or foreign record is refused where it is used: {verb:?}"
                );
            }
            assert!(items.encode(DiscardVerb::Check).is_err());
        }
        assert!(DiscardItems::default()
            .encode(DiscardVerb::Restore)
            .is_err());
        assert!(DiscardItems::default()
            .encode(DiscardVerb::Check)
            .unwrap()
            .is_empty());
        // The record is opaque: it says nothing of itself, and one that was
        // altered into another shape does not decode.
        assert_eq!(format!("{:?}", file_record()), "DiscardRecord(<opaque>)");
        for broken in [
            r#"{"s":"Absent","k":""}"#,
            r#"{"s":"Absent","k":"AAAA"}"#,
            r#"{"s":"Whole","k":"AAAAAAAAAAAAAAAAAAAAAA=="}"#,
            r#"{"s":"Absent"}"#,
            r#"{"s":"Absent","k":"AAAAAAAAAAAAAAAAAAAAAA==","x":1}"#,
        ] {
            assert!(
                serde_json::from_str::<DiscardRecord>(broken).is_err(),
                "{broken}"
            );
        }
    }

    #[test]
    fn results_carry_every_reason_outcome_and_warning_and_answer_only_their_request() {
        use SkipReason::*;
        for reason in [
            NoLongerAsConfirmed,
            OutsideRoot,
            Flagged,
            Unmerged,
            Submodule,
            IntentToAdd,
            NotInIndex,
            OtherEntries,
            FoldedName,
            NameNotExact,
            SameFile,
            NotPlainFile,
            BlockedParent,
            OtherDevice,
            GitFolder,
            MisreadName,
            ChangedSinceAsked,
            Unreadable,
            StateUnread,
            MissingContent,
            UnknownContent,
        ] {
            let wire = serde_json::to_vec(&SkipWire::from(reason)).unwrap();
            let back: SkipWire = serde_json::from_slice(&wire).unwrap();
            assert_eq!(SkipReason::from(back), reason);
        }
        for outcome in [
            PathOutcome::Done,
            PathOutcome::StillChanged,
            PathOutcome::Skipped(StateUnread),
            PathOutcome::NotDone,
            PathOutcome::Incomplete {
                file: FileAfter::Removed,
                staged_readable: true,
            },
            PathOutcome::Incomplete {
                file: FileAfter::Emptied,
                staged_readable: false,
            },
            PathOutcome::Incomplete {
                file: FileAfter::Changed,
                staged_readable: true,
            },
            PathOutcome::NotAttempted,
            PathOutcome::Unknown,
        ] {
            let wire = serde_json::to_vec(&OutcomeWire::from(outcome)).unwrap();
            let back: OutcomeWire = serde_json::from_slice(&wire).unwrap();
            assert_eq!(PathOutcome::from(back), outcome);
        }
        assert_eq!(
            DiscardOutcome::from(DiscardRefusal::FileFilters),
            DiscardOutcome::FileFilters
        );
        let asked = DiscardItems(vec![
            DiscardItem::path(git_path(b"a")),
            DiscardItem::path(git_path(b"b")),
        ]);
        let answer = |verb, answer: &DiscardAnswer| {
            DiscardAnswer::decode(verb, &asked, &answer.encode().unwrap())
        };
        let written = |paths: &[&[u8]], message: Option<String>| DiscardAnswer::Written {
            results: paths
                .iter()
                .map(|path| PathAnswer {
                    path: git_path(path),
                    result: OutcomeWire::Done,
                })
                .collect(),
            message,
        };
        let good = written(&[b"a", b"b"], Some("warning".into()));
        assert_eq!(answer(DiscardVerb::Unstage, &good).unwrap(), good);
        let refused = Err(ProtocolError::UnexpectedResponse);
        // Other paths, another order, too few, too many, too long a message,
        // and the answer of another verb.
        for foreign in [
            written(&[b"a", b"c"], None),
            written(&[b"b", b"a"], None),
            written(&[b"a"], None),
            written(&[b"a", b"b", b"b"], None),
            written(&[b"a", b"b"], Some("x".repeat(MAX_WIRE_TEXT_BYTES + 1))),
            DiscardAnswer::Allowed,
            DiscardAnswer::Recorded { records: vec![] },
            DiscardAnswer::Refused(DiscardRefusal::Refused {
                message: "x".repeat(MAX_WIRE_TEXT_BYTES + 1),
            }),
        ] {
            assert_eq!(answer(DiscardVerb::Restore, &foreign), refused);
        }
        assert_eq!(answer(DiscardVerb::Delete, &good), refused);
        assert_eq!(
            answer(
                DiscardVerb::Record,
                &DiscardAnswer::Recorded {
                    records: vec![file_record()]
                }
            ),
            refused
        );
        assert_eq!(
            answer(
                DiscardVerb::Submodules,
                &DiscardAnswer::Submodules {
                    paths: vec![git_path(b"c")]
                }
            ),
            refused
        );
        let deleted = DiscardAnswer::Deleted {
            results: vec![
                PathAnswer {
                    path: git_path(b"a"),
                    result: DeletedWire::Failed(FileFailure::PermissionDenied),
                },
                PathAnswer {
                    path: git_path(b"b"),
                    result: DeletedWire::NotAttempted,
                },
            ],
        };
        assert_eq!(answer(DiscardVerb::Delete, &deleted).unwrap(), deleted);
    }

    #[test]
    fn each_discard_request_has_its_own_reply_and_is_bound_to_its_tab_root_and_ids() {
        let root = path("/repo/root");
        let pairs: Vec<(Operation, Operation, Operation)> = vec![
            (
                begin(DiscardVerb::Record, 1, 1, 10),
                Operation::Ack,
                Operation::WriteRunning { running: None },
            ),
            (
                Operation::DiscardChunk {
                    transfer_id: 1,
                    part: 0,
                    data: chunk(b"x"),
                },
                Operation::Ack,
                Operation::Attached,
            ),
            (
                Operation::DiscardAbort { transfer_id: 1 },
                Operation::Ack,
                Operation::Attached,
            ),
            (
                Operation::DiscardStart { transfer_id: 1 },
                Operation::DiscardStarted {
                    job_id: 4,
                    fresh: true,
                },
                Operation::Ack,
            ),
            (
                Operation::DiscardStatus { job_id: 4 },
                Operation::DiscardState {
                    job_id: 4,
                    state: DiscardJobState::Running,
                },
                Operation::DiscardState {
                    job_id: 5,
                    state: DiscardJobState::Running,
                },
            ),
            (
                Operation::DiscardRead { job_id: 4, part: 2 },
                Operation::DiscardPart {
                    job_id: 4,
                    part: 2,
                    data: chunk(b"x"),
                },
                Operation::DiscardPart {
                    job_id: 4,
                    part: 3,
                    data: chunk(b"x"),
                },
            ),
            (
                Operation::DiscardRead { job_id: 4, part: 2 },
                Operation::Error {
                    code: ErrorCode::InvalidRequest,
                },
                Operation::DiscardPart {
                    job_id: 5,
                    part: 2,
                    data: chunk(b"x"),
                },
            ),
            (
                Operation::DiscardCancel { job_id: 4 },
                Operation::Ack,
                Operation::Attached,
            ),
            (
                Operation::WriteQuery,
                Operation::WriteRunning {
                    running: Some(RunningWrite {
                        write_id: 4,
                        kind: WriteKind::Delete,
                    }),
                },
                Operation::Ack,
            ),
        ];
        for (asked, reply, wrong) in pairs {
            let asked = request(asked);
            asked.validate_request(&root, None).unwrap();
            let good = response(&asked, reply);
            let mut progress = ReplyProgress::new(asked.clone()).unwrap();
            progress.accept(&good).unwrap();
            progress.finish().unwrap();
            assert_eq!(
                response(&asked, wrong).validate_reply(&asked),
                Err(ProtocolError::UnexpectedResponse)
            );
            for change in [
                |frame: &mut WireEnvelope| frame.identity.epoch += 1,
                |frame: &mut WireEnvelope| frame.identity.generation += 1,
                |frame: &mut WireEnvelope| {
                    frame.identity.tab = TabCapability::random().unwrap();
                },
                |frame: &mut WireEnvelope| frame.identity.authority = AuthorityId([9; 16]),
                |frame: &mut WireEnvelope| frame.request_id += 1,
            ] {
                let mut other = good.clone();
                change(&mut other);
                assert_eq!(other.validate_reply(&asked), Err(ProtocolError::Identity));
            }
            let back = FrameDecoder::new()
                .push(&encode(&asked).unwrap())
                .unwrap()
                .1;
            assert_eq!(back, Some(asked.clone()));
            let back = FrameDecoder::new().push(&encode(&good).unwrap()).unwrap().1;
            assert_eq!(back, Some(good.clone()));
            // A reply is never a request.
            assert!(good.validate_request(&root, None).is_err());
            assert!(ReplyProgress::new(good).is_err());
        }
        // Only for exactly the tab's root, inside the named working tree.
        let asked = request(begin(DiscardVerb::Record, 1, 1, 10));
        for other in ["/repo", "/repo/root/below", "/repo/other"] {
            assert_eq!(
                asked.validate_request(&path(other), None),
                Err(ProtocolError::Path)
            );
        }
        let outside = request(Operation::DiscardBegin {
            transfer_id: 1,
            verb: DiscardVerb::Check,
            root: path("/repo"),
            toplevel: path("/repo/root"),
            paths: 0,
            parts: 0,
            total: 0,
        });
        assert_eq!(outside.validate(), Err(ProtocolError::Path));
        // No id is ever zero.
        for zero in [
            Operation::DiscardBegin {
                transfer_id: 0,
                verb: DiscardVerb::Check,
                root: path("/repo"),
                toplevel: path("/repo"),
                paths: 0,
                parts: 0,
                total: 0,
            },
            Operation::DiscardChunk {
                transfer_id: 0,
                part: 0,
                data: chunk(b"x"),
            },
            Operation::DiscardStart { transfer_id: 0 },
            Operation::DiscardAbort { transfer_id: 0 },
            Operation::DiscardStarted {
                job_id: 0,
                fresh: true,
            },
            Operation::DiscardStatus { job_id: 0 },
            Operation::DiscardState {
                job_id: 0,
                state: DiscardJobState::Unknown,
            },
            Operation::DiscardRead { job_id: 0, part: 0 },
            Operation::DiscardPart {
                job_id: 0,
                part: 0,
                data: chunk(b"x"),
            },
            Operation::DiscardCancel { job_id: 0 },
            Operation::WriteRunning {
                running: Some(RunningWrite {
                    write_id: 0,
                    kind: WriteKind::Branch,
                }),
            },
        ] {
            assert_eq!(request(zero).validate(), Err(ProtocolError::Identity));
        }
        // Closed shapes.
        for raw in [
            r#"{"op":"DiscardStart","data":{"transfer_id":1,"force":true}}"#,
            r#"{"op":"DiscardBegin","data":{"transfer_id":1,"verb":"Clean","root":[47],"toplevel":[47],"paths":1,"parts":1,"total":9}}"#,
            r#"{"op":"DiscardCancel","data":{"job_id":1,"kill":true}}"#,
        ] {
            assert!(serde_json::from_str::<Operation>(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn no_discard_frame_reaches_an_older_peer_unasked() {
        // An older companion states no discards.
        let legacy = r#"{"target":"LinuxX64","tmux":false,"opencode":false,"shell_cwd":true,"helper_version":"0.2.0","editing":true,"media":true,"file_ops":true,"git_diff":true,"git_branches":true}"#;
        let capabilities: Capabilities = serde_json::from_str(legacy).unwrap();
        assert!(!capabilities.git_discard);
        let stated = legacy.replace('}', r#","git_discard":true}"#);
        let capabilities: Capabilities = serde_json::from_str(&stated).unwrap();
        assert!(capabilities.git_discard);
        // The frames an older peer already exchanges about writes keep their
        // shapes, whichever write holds the tab.
        for (operation, wire) in [
            (
                Operation::Closed {
                    confirmed: true,
                    write_continues: true,
                },
                r#"{"op":"Closed","data":{"confirmed":true,"write_continues":true}}"#,
            ),
            (
                Operation::BranchWriteStarted {
                    write_id: 3,
                    fresh: false,
                },
                r#"{"op":"BranchWriteStarted","data":{"write_id":3,"fresh":false}}"#,
            ),
            (
                Operation::BranchWriteState {
                    write_id: 3,
                    state: WriteState::Running,
                },
                r#"{"op":"BranchWriteState","data":{"write_id":3,"state":"Running"}}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&operation).unwrap(), wire);
        }
        // The server's discard frames answer discard requests only, so a client
        // that never sends one, as without the flag, never receives one.
        let replies = [
            Operation::DiscardStarted {
                job_id: 1,
                fresh: true,
            },
            Operation::DiscardState {
                job_id: 1,
                state: DiscardJobState::Unknown,
            },
            Operation::DiscardPart {
                job_id: 1,
                part: 0,
                data: chunk(b"x"),
            },
            Operation::WriteRunning { running: None },
        ];
        for asked in [
            Operation::Attach { rows: 1, cols: 1 },
            Operation::Heartbeat,
            Operation::Close,
            Operation::BranchWriteStatus { write_id: 1 },
            Operation::GitRead {
                command: GitRead::Status,
            },
        ] {
            let asked = request(asked);
            for reply in &replies {
                assert_eq!(
                    response(&asked, reply.clone()).validate_reply(&asked),
                    Err(ProtocolError::UnexpectedResponse)
                );
            }
        }
    }
}

// ── Capability constructor and rendered documents (git-discard-and-rich-preview G0, G3, G5) ──

mod rendered_documents {
    use super::*;

    #[test]
    fn the_capability_constructor_claims_nothing_and_encodes_like_a_literal() {
        let built = Capabilities::new(RemoteTarget::LinuxArm64, "1.2.3");
        let literal = Capabilities {
            target: RemoteTarget::LinuxArm64,
            tmux: false,
            opencode: false,
            shell_cwd: false,
            helper_version: "1.2.3".into(),
            grok: false,
            codex: false,
            python3: false,
            watch_dirs: false,
            start_shell: false,
            browser: false,
            editing: false,
            media: false,
            file_ops: false,
            git_diff: false,
            git_branches: false,
            git_branch_delete: false,
            git_discard: false,
            git_history: false,
            git_worktrees: false,
            document_image: false,
            link_resolve: false,
            outside_read: false,
            tui_roots: Vec::new(),
            sync: false,
            chat: 0,
            leave: false,
        };
        assert_eq!(built, literal);
        assert_eq!(
            serde_json::to_string(&built).unwrap(),
            serde_json::to_string(&literal).unwrap()
        );
    }

    #[test]
    fn the_chat_is_absent_from_an_older_companion_and_from_what_it_is_sent() {
        let legacy = r#"{"target":"LinuxX64","tmux":false,"opencode":false,"shell_cwd":true,"helper_version":"0.9.1","browser":true}"#;
        let older: Capabilities = serde_json::from_str(legacy).unwrap();
        assert_eq!(older.chat, 0);
        let open = |chat| Operation::Open {
            directory: path("/work"),
            target: LaunchTarget::Claude,
            resume: None,
            rows: 24,
            cols: 80,
            chat,
        };
        let plain = serde_json::to_string(&open(false)).unwrap();
        assert!(!plain.contains("chat"), "{plain}");
        assert!(serde_json::from_str::<Operation>(&plain).unwrap() == open(false));
        let wire = serde_json::to_string(&open(true)).unwrap();
        assert!(serde_json::from_str::<Operation>(&wire).unwrap() == open(true));
        let piece = Operation::ChatLink {
            channel: 1,
            credit: 1,
            data: Chunk::new(b"private".to_vec()).unwrap(),
        };
        assert!(!format!("{piece:?}").contains("private"));
        assert!(request(piece).validate().is_ok());
    }

    #[test]
    fn the_rendered_document_flags_are_absent_from_an_older_companion() {
        let legacy = r#"{"target":"LinuxX64","tmux":false,"opencode":false,"shell_cwd":true,"helper_version":"0.2.0","editing":true,"media":true,"git_discard":true}"#;
        let older: Capabilities = serde_json::from_str(legacy).unwrap();
        assert!(!older.document_image && !older.link_resolve);
        for (image, link) in [(true, false), (false, true), (true, true)] {
            let stated = Capabilities {
                document_image: image,
                link_resolve: link,
                ..Capabilities::new(RemoteTarget::MacosArm64, "1")
            };
            let wire = serde_json::to_string(&stated).unwrap();
            assert_eq!(serde_json::from_str::<Capabilities>(&wire).unwrap(), stated);
        }
        assert_eq!(PROTOCOL_MAJOR, 1);
        // What an older client does with a newer helper: the frame with a flag
        // it does not know is malformed.
        let newer = legacy.replace('}', r#","a_later_flag":true}"#);
        assert!(serde_json::from_str::<Capabilities>(&newer).is_err());
        let asked = request(Operation::Capabilities);
        let mut answer = serde_json::to_value(response(
            &asked,
            Operation::CapabilitiesResult {
                capabilities: older,
            },
        ))
        .unwrap();
        answer["operation"]["data"]["capabilities"]["a_later_flag"] = true.into();
        let payload = serde_json::to_vec(&answer).unwrap();
        let mut bytes = (payload.len() as u32).to_be_bytes().to_vec();
        bytes.extend(payload);
        assert_eq!(
            FrameDecoder::new().push(&bytes),
            Err(ProtocolError::Malformed)
        );
    }

    fn owner(generation: u64, root: &str) -> Option<OwningRoot> {
        Some(OwningRoot {
            generation,
            path: path(root),
        })
    }

    fn image(
        asked: &WireEnvelope,
        state: MediaState,
        size: u64,
        offset: u64,
        data: &[u8],
        done: bool,
    ) -> WireEnvelope {
        response(
            asked,
            Operation::DocumentImageResult {
                document: path("/root/a.md"),
                target: bytes(b"badge"),
                state,
                size,
                offset,
                data: chunk(data),
                done,
            },
        )
    }

    #[test]
    fn a_document_image_is_read_by_any_name_inside_the_current_or_the_owning_root() {
        let root = path("/root");
        let read = |document: &str, target: &[u8], owner: Option<OwningRoot>| {
            request(Operation::DocumentImageRead {
                document: path(document),
                target: bytes(target),
                owner,
                grant: None,
            })
        };
        // Of a document of the current root, whatever the target says: that is
        // the server's to judge, and its name says nothing.
        for target in [
            &b"a.png"[..],
            b"badge",
            b"../logo.php",
            b"a\\b",
            b"caf\xe9.png",
        ] {
            let asked = read("/root/docs/a.md", target, None);
            asked.validate_request(&root, None).unwrap();
            let wire = encode(&asked).unwrap();
            let (_, decoded) = FrameDecoder::new().push(&wire).unwrap();
            assert_eq!(decoded.unwrap().operation, asked.operation);
        }
        for outside in ["/etc/a.md", "/rooted/a.md", "/"] {
            assert_eq!(
                read(outside, b"a.png", None).validate_request(&root, None),
                Err(ProtocolError::Path),
                "{outside}"
            );
        }
        // Of one of the owning root of a retained document, and only there.
        read("/old/a.md", b"a.png", owner(1, "/old"))
            .validate_request(&root, None)
            .unwrap();
        for outside in ["/root/a.md", "/older/a.md", "/a.md"] {
            assert_eq!(
                read(outside, b"a.png", owner(1, "/old")).validate_request(&root, None),
                Err(ProtocolError::Path),
                "{outside}"
            );
        }
        assert_eq!(
            read("/old/a.md", b"a.png", owner(0, "/old")).validate(),
            Err(ProtocolError::Identity)
        );
        // A document that climbs, a target that is none, a field unseen.
        for raw in [
            r#"{"op":"DocumentImageRead","data":{"document":[47,97,47,46,46,47,98],"target":"YQ==","owner":null}}"#,
            r#"{"op":"DocumentImageRead","data":{"document":[97],"target":"YQ==","owner":null}}"#,
            r#"{"op":"DocumentImageRead","data":{"document":[47,97],"target":"","owner":null}}"#,
            r#"{"op":"DocumentImageRead","data":{"document":[47,97],"target":"AA==","owner":null}}"#,
            r#"{"op":"DocumentImageRead","data":{"document":[47,97],"target":"YQ==","owner":null,"url":"https://x"}}"#,
            r#"{"op":"DocumentImageResult","data":{"document":[47,97],"target":"YQ==","state":"Loaded","size":0,"offset":0,"data":"","done":true,"kind":"png"}}"#,
        ] {
            assert!(serde_json::from_str::<Operation>(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn a_document_image_answer_is_bounded_in_order_and_for_its_request() {
        let asked = request(Operation::DocumentImageRead {
            document: path("/root/a.md"),
            target: bytes(b"badge"),
            owner: None,
            grant: None,
        });
        let loaded = |size, offset, data: &[u8], done| {
            image(&asked, MediaState::Loaded, size, offset, data, done)
        };
        let mut progress = ReplyProgress::new(asked.clone()).unwrap();
        progress.accept(&loaded(6, 0, b"abc", false)).unwrap();
        progress.accept(&loaded(6, 3, b"def", true)).unwrap();
        progress.finish().unwrap();
        assert_eq!(progress.received_bytes(), 6);
        // Cut short, restated, out of order, past its size.
        let refused = |frames: &[WireEnvelope]| {
            let mut progress = ReplyProgress::new(asked.clone()).unwrap();
            let last = frames.len() - 1;
            for frame in &frames[..last] {
                progress.accept(frame).unwrap();
            }
            progress.accept(&frames[last]).unwrap_err()
        };
        refused(&[loaded(6, 0, b"abc", false), loaded(6, 3, b"de", true)]);
        refused(&[loaded(6, 0, b"abc", false), loaded(9, 3, b"def", false)]);
        refused(&[
            loaded(6, 0, b"abc", false),
            image(&asked, MediaState::Missing, 0, 0, b"", true),
        ]);
        refused(&[loaded(6, 3, b"def", true)]);
        refused(&[loaded(6, 0, b"", false)]);
        refused(&[loaded(6, 0, b"abcdefg", true)]);
        // Nothing past the cap is loaded, and only the refusal of it travels.
        assert_eq!(
            loaded(MAX_MEDIA_BYTES + 1, 0, b"x", false).validate(),
            Err(ProtocolError::Limit)
        );
        for state in [
            MediaState::TooLarge,
            MediaState::Missing,
            MediaState::Unreadable,
            MediaState::NotRegular,
        ] {
            image(&asked, state, 20 << 20, 0, b"", true)
                .validate()
                .unwrap();
            for (data, done) in [(&b"x"[..], true), (b"", false)] {
                assert_eq!(
                    image(&asked, state, 20 << 20, 0, data, done).validate(),
                    Err(ProtocolError::Limit)
                );
            }
        }
        // Its name decides nothing, so it is never refused for it.
        assert_eq!(
            image(&asked, MediaState::NotMedia, 0, 0, b"", true).validate(),
            Err(ProtocolError::Malformed)
        );
        // The largest image arrives in parts that each fit a frame.
        let mut full = ReplyProgress::new(asked.clone()).unwrap();
        let part = vec![0xff; MAX_CHUNK_BYTES];
        let mut offset = 0;
        while offset < MAX_MEDIA_BYTES {
            let end = offset + MAX_CHUNK_BYTES as u64;
            let frame = loaded(MAX_MEDIA_BYTES, offset, &part, end == MAX_MEDIA_BYTES);
            assert!(encode(&frame).unwrap().len() <= MAX_FRAME_BYTES + 4);
            full.accept(&frame).unwrap();
            offset = end;
        }
        full.finish().unwrap();
        assert_eq!(
            Chunk::new(vec![0; MAX_CHUNK_BYTES + 1]),
            Err(ProtocolError::Limit)
        );
        // An answer about another file, to another request or of another kind.
        let good = loaded(0, 0, b"", true);
        good.validate_reply(&asked).unwrap();
        let mut other = good.clone();
        other.request_id += 1;
        assert_eq!(other.validate_reply(&asked), Err(ProtocolError::Identity));
        let mut other = good.clone();
        other.identity.generation += 1;
        assert_eq!(other.validate_reply(&asked), Err(ProtocolError::Identity));
        let mut other = good.clone();
        other.identity.epoch += 1;
        assert_eq!(other.validate_reply(&asked), Err(ProtocolError::Identity));
        for (document, target) in [("/root/b.md", b"badge"), ("/root/a.md", b"other")] {
            let mut elsewhere = asked.clone();
            elsewhere.operation = Operation::DocumentImageRead {
                document: path(document),
                target: bytes(target),
                owner: None,
                grant: None,
            };
            assert_eq!(
                good.validate_reply(&elsewhere),
                Err(ProtocolError::UnexpectedResponse)
            );
        }
        let mut media = asked.clone();
        media.operation = Operation::MediaRead {
            path: path("/root/badge"),
            grant: None,
        };
        assert_eq!(
            good.validate_reply(&media),
            Err(ProtocolError::UnexpectedResponse)
        );
        // An answer is never a request.
        assert_eq!(
            good.validate_request(&path("/root"), None),
            Err(ProtocolError::UnexpectedResponse)
        );
        assert!(ReplyProgress::new(good).is_err());
    }

    fn bytes(target: &[u8]) -> LinkBytes {
        LinkBytes::new(target.to_vec()).unwrap()
    }

    fn resolve(document: &str, target: &[u8], owner: Option<OwningRoot>) -> WireEnvelope {
        request(Operation::LinkResolve {
            document: path(document),
            target: bytes(target),
            owner,
            grant: None,
        })
    }

    #[test]
    fn a_link_target_is_bounded_bytes_carried_as_they_are() {
        assert_eq!(LinkBytes::new(Vec::new()), Err(ProtocolError::Path));
        assert_eq!(LinkBytes::new(b"a\0b".to_vec()), Err(ProtocolError::Path));
        LinkBytes::new(vec![b'a'; MAX_PATH_BYTES]).unwrap();
        assert_eq!(
            LinkBytes::new(vec![b'a'; MAX_PATH_BYTES + 1]),
            Err(ProtocolError::Limit)
        );
        for target in [
            &b"a\\b.md"[..],
            b"caf\xe9.md",
            b"\xff\xfe",
            b"../../x",
            b"/a",
            b"a\nb",
            b"--option",
        ] {
            let asked = resolve("/root/a.md", target, None);
            let wire = encode(&asked).unwrap();
            let (_, decoded) = FrameDecoder::new().push(&wire).unwrap();
            let Operation::LinkResolve { target: got, .. } = decoded.unwrap().operation else {
                panic!("LinkResolve")
            };
            assert_eq!(got.as_bytes(), target);
        }
        // The same bounds where it is decoded, before it is allocated.
        let raw = |target: &str| {
            format!(
                r#"{{"op":"LinkResolve","data":{{"document":[47,97],"target":"{target}","owner":null}}}}"#
            )
        };
        assert!(serde_json::from_str::<Operation>(&raw("YQ==")).is_ok());
        let long = String::from(Chunk::new(vec![b'a'; MAX_PATH_BYTES + 1]).unwrap());
        for refused in [
            "",
            "AA==",
            "YQA=",
            "not base64",
            &long,
            &"A".repeat(1 << 20),
        ] {
            assert!(serde_json::from_str::<Operation>(&raw(refused)).is_err());
        }
    }

    #[test]
    fn a_link_is_asked_for_a_document_of_the_current_or_the_owning_root() {
        let root = path("/root");
        // The target is the server's to judge, whatever it says.
        for target in [&b"b.md"[..], b"../../etc/passwd", b"/etc/passwd", b"."] {
            resolve("/root/docs/a.md", target, None)
                .validate_request(&root, None)
                .unwrap();
        }
        for outside in ["/etc/a.md", "/rooted/a.md"] {
            assert_eq!(
                resolve(outside, b"b.md", None).validate_request(&root, None),
                Err(ProtocolError::Path)
            );
        }
        resolve("/old/a.md", b"b.md", owner(1, "/old"))
            .validate_request(&root, None)
            .unwrap();
        for outside in ["/root/a.md", "/older/a.md"] {
            assert_eq!(
                resolve(outside, b"b.md", owner(1, "/old")).validate_request(&root, None),
                Err(ProtocolError::Path)
            );
        }
        assert_eq!(
            resolve("/old/a.md", b"b.md", owner(0, "/old")).validate(),
            Err(ProtocolError::Identity)
        );
        // The longest request and answer fit a frame.
        let long = [b"/root/".as_slice(), &[0xff; MAX_PATH_BYTES - 6]].concat();
        let asked = request(Operation::LinkResolve {
            document: RemotePath::new(long.clone()).unwrap(),
            target: bytes(&[0xff; MAX_PATH_BYTES]),
            owner: Some(OwningRoot {
                generation: u64::MAX,
                path: RemotePath::new(long.clone()).unwrap(),
            }),
            grant: None,
        });
        assert!(encode(&asked).unwrap().len() <= MAX_FRAME_BYTES);
        let answer = request(Operation::LinkResolved {
            document: RemotePath::new(long.clone()).unwrap(),
            target: bytes(&[0xff; MAX_PATH_BYTES]),
            answer: LinkAnswer::File {
                path: RemotePath::new(long).unwrap(),
            },
        });
        assert!(encode(&answer).unwrap().len() <= MAX_FRAME_BYTES);
    }

    #[test]
    fn a_link_answer_names_a_path_only_for_a_file_or_a_folder() {
        let asked = resolve("/root/a.md", b"b.md", None);
        for answer in [
            LinkAnswer::File {
                path: path("/root/b.md"),
            },
            LinkAnswer::Folder {
                path: path("/root/b.md"),
            },
            LinkAnswer::OutsideRoot,
            LinkAnswer::Missing,
            LinkAnswer::Unsupported,
        ] {
            let reply = response(
                &asked,
                Operation::LinkResolved {
                    document: path("/root/a.md"),
                    target: bytes(b"b.md"),
                    answer,
                },
            );
            let mut progress = ReplyProgress::new(asked.clone()).unwrap();
            progress.accept(&reply).unwrap();
            progress.finish().unwrap();
            let wire = serde_json::to_string(&reply.operation).unwrap();
            assert_eq!(
                serde_json::from_str::<Operation>(&wire).unwrap(),
                reply.operation
            );
            // One answer, to this request only, and never a request.
            assert!(progress.accept(&reply).is_err());
            let mut other = reply.clone();
            other.request_id += 1;
            assert_eq!(other.validate_reply(&asked), Err(ProtocolError::Identity));
            let mut other = reply.clone();
            other.identity.generation += 1;
            assert_eq!(other.validate_reply(&asked), Err(ProtocolError::Identity));
            let mut other = reply.clone();
            other.identity.epoch += 1;
            assert_eq!(other.validate_reply(&asked), Err(ProtocolError::Identity));
            let mut listing = asked.clone();
            listing.operation = Operation::List {
                path: path("/root"),
            };
            assert_eq!(
                reply.validate_reply(&listing),
                Err(ProtocolError::UnexpectedResponse)
            );
            assert_eq!(
                reply.validate_request(&path("/root"), None),
                Err(ProtocolError::UnexpectedResponse)
            );
            assert!(ReplyProgress::new(reply).is_err());
        }
        let raw = |answer: &str| {
            format!(
                r#"{{"op":"LinkResolved","data":{{"document":[47,97],"target":"YQ==","answer":{answer}}}}}"#
            )
        };
        for good in [
            r#""Missing""#,
            r#"{"File":{"path":[47,97]}}"#,
            r#"{"Folder":{"path":[47,97]}}"#,
        ] {
            assert!(
                serde_json::from_str::<Operation>(&raw(good)).is_ok(),
                "{good}"
            );
        }
        for bad in [
            r#"{"Missing":{"path":[47,97]}}"#,
            r#"{"OutsideRoot":{"path":[47,97]}}"#,
            r#"{"File":{}}"#,
            r#""File""#,
            r#"{"File":{"path":[97]}}"#,
            r#"{"File":{"path":[47,97,47,46,46]}}"#,
            r#"{"File":{"path":[47,97],"open":true}}"#,
            r#""Web""#,
            r#"null"#,
        ] {
            assert!(
                serde_json::from_str::<Operation>(&raw(bad)).is_err(),
                "{bad}"
            );
        }
        assert!(serde_json::from_str::<Operation>(
            r#"{"op":"LinkResolved","data":{"document":[47,97],"answer":"Missing"}}"#
        )
        .is_err());
    }
}

/// `StartShell` is a request (confined to no filesystem root: it reads
/// nothing) answered by exactly one `ShellStarted`, and its frames round-trip.
#[test]
fn start_shell_is_a_request_answered_by_shell_started_only() {
    let request = frame(Operation::StartShell {
        directory: path("/work/followed"),
        fallback: path("/work"),
    });
    request.validate().unwrap();
    // Outside the current root, like any shell the user starts.
    request
        .validate_request(&path("/elsewhere"), None)
        .expect("a shell start is not a path request");
    let mut decoder = FrameDecoder::new();
    let (_, parsed) = decoder.push(&encode(&request).unwrap()).unwrap();
    assert_eq!(parsed.unwrap().operation, request.operation);

    let mut progress = ReplyProgress::new(request.clone()).unwrap();
    progress
        .accept(&response(
            &request,
            Operation::ShellStarted {
                path: path("/work/followed"),
            },
        ))
        .unwrap();
    progress.finish().unwrap();
    // No other success reply answers it.
    for wrong in [Operation::Ack, Operation::Attached] {
        assert_eq!(
            response(&request, wrong).validate_reply(&request),
            Err(ProtocolError::UnexpectedResponse)
        );
    }
    // A reply is not a request.
    let reply = frame(Operation::ShellStarted {
        path: path("/work"),
    });
    assert_eq!(
        reply.validate_request(&path("/work"), None),
        Err(ProtocolError::UnexpectedResponse)
    );
    assert!(made_remote::supervisor::generation_exempt(
        &request.operation
    ));
    assert!(!request.operation.is_terminal());
    assert_eq!(PROTOCOL_MAJOR, 1, "an added operation, not a new major");
}

/// `WatchDir`, `UnwatchDir` and `GitChanged`: subscription verbs are confined
/// to the root like `Watch`, pair only with their replies, and a pre-existing
/// companion's `Capabilities` (no `watch_dirs`) reads as "not supported".
#[test]
fn directory_watch_verbs_are_confined_paired_and_additive() {
    let root = path("/project");
    let inside = path("/project/src");
    let outside = path("/other");
    for operation in [
        Operation::WatchDir {
            path: inside.clone(),
        },
        Operation::UnwatchDir {
            path: inside.clone(),
        },
    ] {
        frame(operation.clone())
            .validate_request(&root, None)
            .unwrap();
        let escaped = match operation {
            Operation::WatchDir { .. } => Operation::WatchDir {
                path: outside.clone(),
            },
            _ => Operation::UnwatchDir {
                path: outside.clone(),
            },
        };
        assert_eq!(
            frame(escaped).validate_request(&root, None),
            Err(ProtocolError::Path)
        );
        assert!(ReplyProgress::new(frame(operation)).is_ok());
    }
    // A notification is never a request.
    assert_eq!(
        frame(Operation::GitChanged).validate_request(&root, None),
        Err(ProtocolError::UnexpectedResponse)
    );

    let watch = frame(Operation::WatchDir {
        path: inside.clone(),
    });
    let answer = |request: &WireEnvelope, operation| {
        WireEnvelope::new(request.identity.clone(), request.request_id, operation)
    };
    let acknowledged = |operation| answer(&watch, operation).validate_reply(&watch);
    acknowledged(Operation::Changed {
        path: inside.clone(),
    })
    .unwrap();
    assert!(acknowledged(Operation::Changed { path: root.clone() }).is_err());
    assert!(acknowledged(Operation::GitChanged).is_err());
    acknowledged(Operation::Error {
        code: ErrorCode::Limit,
    })
    .unwrap();
    let unwatch = frame(Operation::UnwatchDir { path: inside });
    answer(&unwatch, Operation::Ack)
        .validate_reply(&unwatch)
        .unwrap();
    assert!(answer(&unwatch, Operation::Changed { path: root })
        .validate_reply(&unwatch)
        .is_err());

    // Additive within major 1: an older companion omits the field.
    let old = r#"{"target":"LinuxX64","tmux":false,"opencode":false,"shell_cwd":false,"helper_version":"0.2.0"}"#;
    let capabilities: Capabilities = serde_json::from_str(old).unwrap();
    assert!(!capabilities.watch_dirs);
    assert_eq!(PROTOCOL_MAJOR, 1);
}

#[test]
fn a_worktree_removal_reply_is_bounded_and_answers_only_its_own_worktree() {
    let identity = browse_identity();
    let request = browse(
        &identity,
        7,
        BrowseOperation::BrowseWorktreeRemove {
            path: path("/srv/app"),
            worktree: path("/srv/app-wt"),
        },
    );
    let reply = |worktree: &str, message: String| {
        browse(
            &identity,
            7,
            BrowseOperation::BrowseWorktreeRemoved {
                worktree: path(worktree),
                outcome: WorktreeRemoval::Refused { message },
            },
        )
    };
    reply("/srv/app-wt", "no".into())
        .validate_reply(&request)
        .unwrap();
    assert!(reply("/srv/other", "no".into())
        .validate_reply(&request)
        .is_err());
    assert!(reply("/srv/app-wt", "x".repeat(2000))
        .validate_reply(&request)
        .is_err());
}

#[test]
fn a_worktree_addition_and_its_branch_list_are_bounded_and_routed() {
    use made_remote::git_worktree::{WorktreeAddition, WorktreeBase};
    let identity = browse_identity();
    let base = WorktreeBase::Remote {
        remote: "origin".into(),
        name: "dev".into(),
    };
    let request = browse(
        &identity,
        8,
        BrowseOperation::BrowseWorktreeAdd {
            path: path("/srv/app"),
            name: "feat/x".into(),
            base: base.clone(),
        },
    );
    request.validate_request().unwrap();
    let added = |name: &str, outcome: WorktreeAddition| {
        browse(
            &identity,
            8,
            BrowseOperation::BrowseWorktreeAdded {
                name: name.into(),
                outcome,
            },
        )
    };
    added(
        "feat/x",
        WorktreeAddition::Added {
            path: "/srv/worktrees/app/feat-x".into(),
        },
    )
    .validate_reply(&request)
    .unwrap();
    assert!(added(
        "other",
        WorktreeAddition::Refused {
            message: "no".into()
        }
    )
    .validate_reply(&request)
    .is_err());
    assert!(added(
        "feat/x",
        WorktreeAddition::Refused {
            message: "x".repeat(2000)
        }
    )
    .validate_reply(&request)
    .is_err());
    assert!(browse(
        &identity,
        9,
        BrowseOperation::BrowseWorktreeAdd {
            path: path("/srv/app"),
            name: "x".repeat(2000),
            base,
        },
    )
    .validate_request()
    .is_err());

    // The branch list arrives in contiguous chunks under its own bound.
    let list = browse(
        &identity,
        10,
        BrowseOperation::BrowseBranchList {
            path: path("/srv/app"),
        },
    );
    let chunk = |offset: u64, bytes: &[u8], done: bool| {
        browse(
            &identity,
            10,
            BrowseOperation::BrowseBranchListResult {
                path: path("/srv/app"),
                offset,
                data: Chunk::new(bytes.to_vec()).unwrap(),
                done,
            },
        )
    };
    let mut progress = BrowseReplyProgress::new(list.clone()).unwrap();
    progress.accept(&chunk(0, b"ab", false)).unwrap();
    progress.accept(&chunk(2, b"c", true)).unwrap();
    progress.finish().unwrap();
    let mut gap = BrowseReplyProgress::new(list.clone()).unwrap();
    gap.accept(&chunk(0, b"ab", false)).unwrap();
    assert!(gap.accept(&chunk(5, b"c", true)).is_err());
    assert!(chunk(MAX_BRANCH_WIRE_BYTES, b"c", true).validate().is_err());
}

// ---------------------------------------------------------------- sync (SSH-04)

#[test]
fn sync_capability_defaults_to_false_for_an_older_companion() {
    // A companion that predates sync omits the field: the client sends it no
    // sync operation, shows the strip disabled and runs no automatic fetch.
    let legacy: Capabilities = serde_json::from_str(
        r#"{"target":"LinuxX64","tmux":false,"opencode":false,"shell_cwd":true,"helper_version":"0.2.0","editing":true,"git_branches":true,"git_discard":true}"#,
    )
    .unwrap();
    assert!(!legacy.sync);
    assert!(!Capabilities::new(RemoteTarget::LinuxX64, "1").sync);
    let current: Capabilities = serde_json::from_str(
        r#"{"target":"LinuxX64","tmux":false,"opencode":false,"shell_cwd":true,"helper_version":"0.2.0","sync":true}"#,
    )
    .unwrap();
    assert!(current.sync);
    assert_eq!(PROTOCOL_MAJOR, 1);
}

#[test]
fn a_sync_is_a_start_request_acknowledged_at_once_and_polled_for_its_result() {
    use made_remote::git_sync::{SyncFailureKind, SyncOp, SyncOutcome, SyncRefusal};
    let root = path("/root");
    for (op, bound) in [
        (SyncOp::Fetch, None),
        (SyncOp::Fetch, Some(120)),
        (SyncOp::Fetch, Some(1)),
        (SyncOp::Pull, None),
        (SyncOp::Push, None),
        (
            SyncOp::Publish {
                remote: "origin".into(),
            },
            None,
        ),
    ] {
        let start = request(Operation::SyncStart {
            op,
            automatic_bound_secs: bound,
        });
        start.validate_request(&root, None).unwrap();
        response(
            &start,
            Operation::SyncStarted {
                sync_id: 3,
                fresh: true,
            },
        )
        .validate_reply(&start)
        .unwrap();
        // The start is never answered by a result: that is a later status read.
        assert_eq!(
            response(
                &start,
                Operation::SyncProgress {
                    sync_id: 3,
                    state: SyncState::Running,
                },
            )
            .validate_reply(&start),
            Err(ProtocolError::UnexpectedResponse)
        );
        assert_eq!(
            response(
                &start,
                Operation::BranchWriteStarted {
                    write_id: 3,
                    fresh: true,
                },
            )
            .validate_reply(&start),
            Err(ProtocolError::UnexpectedResponse)
        );
    }
    let start = request(Operation::SyncStart {
        op: SyncOp::Fetch,
        automatic_bound_secs: None,
    });
    assert_eq!(
        response(
            &start,
            Operation::SyncStarted {
                sync_id: 0,
                fresh: true,
            },
        )
        .validate(),
        Err(ProtocolError::Identity)
    );
    let status = request(Operation::SyncStatus { sync_id: 3 });
    status.validate_request(&root, None).unwrap();
    assert_eq!(
        request(Operation::SyncStatus { sync_id: 0 }).validate(),
        Err(ProtocolError::Identity)
    );
    for state in [
        SyncState::Running,
        SyncState::Unknown,
        SyncState::Finished {
            outcome: SyncOutcome::Done,
            quiet: true,
        },
        SyncState::Finished {
            outcome: SyncOutcome::Refused(SyncRefusal::NoUpstream),
            quiet: false,
        },
        SyncState::Finished {
            outcome: SyncOutcome::Failed {
                kind: SyncFailureKind::Credential,
                message: "Permission denied (publickey).".into(),
            },
            quiet: false,
        },
    ] {
        response(&status, Operation::SyncProgress { sync_id: 3, state })
            .validate_reply(&status)
            .unwrap();
    }
    // The answer for another sync is not this one's.
    assert_eq!(
        response(
            &status,
            Operation::SyncProgress {
                sync_id: 4,
                state: SyncState::Running,
            },
        )
        .validate_reply(&status),
        Err(ProtocolError::UnexpectedResponse)
    );
    assert_eq!(
        response(
            &status,
            Operation::BranchWriteState {
                write_id: 3,
                state: WriteState::Running,
            },
        )
        .validate_reply(&status),
        Err(ProtocolError::UnexpectedResponse)
    );
    // A server never asks the client to sync.
    for server_side in [
        Operation::SyncStarted {
            sync_id: 1,
            fresh: true,
        },
        Operation::SyncProgress {
            sync_id: 1,
            state: SyncState::Unknown,
        },
    ] {
        assert!(request(server_side).validate_request(&root, None).is_err());
    }
    // The one write slot of a tab names a running sync.
    let query = request(Operation::WriteQuery);
    response(
        &query,
        Operation::WriteRunning {
            running: Some(made_remote::discard_protocol::RunningWrite {
                write_id: 3,
                kind: made_remote::discard_protocol::WriteKind::Sync,
            }),
        },
    )
    .validate_reply(&query)
    .unwrap();
}

#[test]
fn sync_frames_are_bounded_and_malformed_ones_are_refused() {
    use made_remote::git_sync::{SyncFailureKind, SyncOp, SyncOutcome, AUTOMATIC_FETCH_BOUND};
    assert_eq!(AUTOMATIC_FETCH_BOUND.as_secs(), 120);
    let start = |op, automatic_bound_secs| {
        request(Operation::SyncStart {
            op,
            automatic_bound_secs,
        })
        .validate()
    };
    // The bound is the automatic fetch's: at most 120 seconds, never zero.
    assert_eq!(start(SyncOp::Fetch, Some(0)), Err(ProtocolError::Limit));
    assert_eq!(start(SyncOp::Fetch, Some(121)), Err(ProtocolError::Limit));
    assert_eq!(
        start(SyncOp::Fetch, Some(u32::MAX)),
        Err(ProtocolError::Limit)
    );
    // Only a fetch runs automatically: a bounded pull, push or publish is not
    // an operation the client may ask for.
    for op in [
        SyncOp::Pull,
        SyncOp::Push,
        SyncOp::Publish {
            remote: "origin".into(),
        },
    ] {
        assert_eq!(start(op, Some(120)), Err(ProtocolError::Malformed));
    }
    // Names ride bounded.
    assert_eq!(
        start(
            SyncOp::Publish {
                remote: "r".repeat(MAX_WIRE_TEXT_BYTES + 1),
            },
            None,
        ),
        Err(ProtocolError::Limit)
    );
    start(
        SyncOp::Publish {
            remote: "r".repeat(MAX_WIRE_TEXT_BYTES),
        },
        None,
    )
    .unwrap();
    let status = request(Operation::SyncStatus { sync_id: 2 });
    let progress = |message: String| {
        response(
            &status,
            Operation::SyncProgress {
                sync_id: 2,
                state: SyncState::Finished {
                    outcome: SyncOutcome::Failed {
                        kind: SyncFailureKind::Other,
                        message,
                    },
                    quiet: false,
                },
            },
        )
        .validate()
    };
    progress("m".repeat(MAX_WIRE_TEXT_BYTES)).unwrap();
    assert_eq!(
        progress("m".repeat(MAX_WIRE_TEXT_BYTES + 1)),
        Err(ProtocolError::Limit)
    );
    // Unknown fields, unknown operations and states are refused when decoded.
    for wire in [
        r#"{"op":"SyncStart","data":{"op":"Fetch","automatic_bound_secs":null,"argv":["--upload-pack=x"]}}"#,
        r#"{"op":"SyncStart","data":{"op":"Prune","automatic_bound_secs":null}}"#,
        r#"{"op":"SyncStart","data":{"op":{"Push":{"force":true}},"automatic_bound_secs":null}}"#,
        r#"{"op":"SyncStart","data":{"op":"Fetch","automatic_bound_secs":-1}}"#,
        r#"{"op":"SyncStart","data":{"op":{"Publish":{"remote":"origin","force":true}},"automatic_bound_secs":null}}"#,
        r#"{"op":"SyncProgress","data":{"sync_id":1,"state":{"Finished":{"outcome":{"Failed":{"kind":"Other","message":"m","log":"x"}},"quiet":false}}}}"#,
        r#"{"op":"SyncStarted","data":{"sync_id":1,"fresh":true,"extra":1}}"#,
        r#"{"op":"SyncProgress","data":{"sync_id":1,"state":"Retried"}}"#,
        r#"{"op":"SyncProgress","data":{"sync_id":1,"state":{"Finished":{"outcome":"Done"}}}}"#,
    ] {
        assert!(
            serde_json::from_str::<Operation>(wire).is_err(),
            "decoded: {wire}"
        );
    }
    // A request without the bound is a manual operation.
    assert_eq!(
        serde_json::from_str::<Operation>(r#"{"op":"SyncStart","data":{"op":"Push"}}"#).unwrap(),
        Operation::SyncStart {
            op: SyncOp::Push,
            automatic_bound_secs: None,
        }
    );
    // A hostile name stays data in a typed operation, never an argument.
    let hostile = Operation::SyncStart {
        op: SyncOp::Publish {
            remote: "--receive-pack=touch /tmp/pwned; origin".into(),
        },
        automatic_bound_secs: None,
    };
    let wire = serde_json::to_string(&hostile).unwrap();
    assert_eq!(serde_json::from_str::<Operation>(&wire).unwrap(), hostile);
    // An oversized frame never decodes.
    let mut oversized = Vec::new();
    oversized.extend_from_slice(&((MAX_FRAME_BYTES as u32) + 1).to_be_bytes());
    oversized.extend_from_slice(&[b'{'; 16]);
    assert!(FrameDecoder::new().push(&oversized).is_err());
}

#[test]
fn a_sync_start_is_scoped_to_the_root_generation_and_its_status_is_not() {
    use made_remote::client::confirmed_write;
    use made_remote::git_sync::SyncOp;
    use made_remote::supervisor::generation_exempt;
    let manual = Operation::SyncStart {
        op: SyncOp::Push,
        automatic_bound_secs: None,
    };
    let automatic = Operation::SyncStart {
        op: SyncOp::Fetch,
        automatic_bound_secs: Some(120),
    };
    // A start runs on the root the tab shows now: a request of an older root
    // generation is stale on the server.
    assert!(!generation_exempt(&manual));
    assert!(!generation_exempt(&automatic));
    // A sync belongs to the repository: a root change does not make a running
    // one look unknown.
    assert!(generation_exempt(&Operation::SyncStatus { sync_id: 1 }));
    // A manual operation the user started goes out before a close; an
    // automatic fetch is not the user's and is dropped with the tab.
    assert!(confirmed_write(&manual));
    assert!(!confirmed_write(&automatic));
    assert!(!confirmed_write(&Operation::SyncStatus { sync_id: 1 }));
}

#[test]
fn codex_state_is_additive_and_rejects_unsanitized_session_metadata() {
    let mut legacy =
        serde_json::to_value(Capabilities::new(RemoteTarget::MacosArm64, "1")).unwrap();
    legacy.as_object_mut().unwrap().remove("codex");
    assert!(
        !serde_json::from_value::<Capabilities>(legacy)
            .unwrap()
            .codex
    );

    let asked = request(Operation::CodexState);
    let mut snapshot = CodexSessionSnapshot {
        revision: 1,
        setup: CodexSetup::Available,
        session: Some(CodexSessionInfo {
            hooks_observed: true,
            cwd: RemotePath::new(b"/workspace".to_vec()).unwrap(),
            title: Some("Session title".into()),
            working: true,
        }),
        session_id: Some("thread-1".into()),
    };
    let reply = response(
        &asked,
        Operation::CodexSnapshot {
            snapshot: snapshot.clone(),
        },
    );
    assert!(reply.validate_reply(&asked).is_ok());
    assert!(reply.validate().is_ok());
    snapshot.session.as_mut().unwrap().title = Some("invalid\ntitle".into());
    assert!(response(&asked, Operation::CodexSnapshot { snapshot })
        .validate()
        .is_err());
}

// ── Recent sessions (open-workspace-recent-sessions) ──

mod recent_sessions {
    use super::*;
    use made_remote::sessions::SessionProgram;

    fn grant() -> BrowseIdentity {
        BrowseIdentity {
            authority: AuthorityId([5; 16]),
            grant: BrowseGrant::random().unwrap(),
            epoch: 1,
        }
    }

    fn open(target: LaunchTarget, resume: Option<&str>) -> WireEnvelope {
        frame(Operation::Open {
            directory: path("/project"),
            target,
            resume: resume.map(|id| SessionResume {
                id: id.to_owned(),
                attach: None,
            }),
            rows: 24,
            cols: 80,
            chat: false,
        })
    }

    #[test]
    fn a_plain_open_is_unchanged() {
        let plain = encode(&open(LaunchTarget::Claude, None)).unwrap();
        assert!(!plain.windows(6).any(|window| window == b"resume"));
    }

    #[test]
    fn a_resume_names_one_valid_session_of_a_program() {
        for target in [
            LaunchTarget::Claude,
            LaunchTarget::Codex,
            LaunchTarget::Grok,
            LaunchTarget::OpenCode,
            LaunchTarget::Antigravity,
        ] {
            let request = open(target, Some("ses_01-ab"));
            let bytes = encode(&request).unwrap();
            let (_, decoded) = FrameDecoder::new().push(&bytes).unwrap();
            assert_eq!(decoded, Some(request));
        }
        let long = "a".repeat(129);
        for id in ["", "--help", "a b", "../x", "a;b", "a\n", long.as_str()] {
            assert!(open(LaunchTarget::Claude, Some(id)).validate().is_err());
        }
        assert!(open(LaunchTarget::Shell, Some("ses_01"))
            .validate()
            .is_err());
    }

    #[test]
    fn what_a_program_attaches_to_is_checked_like_a_session() {
        for (attach, valid) in [("1a2b3c4d", true), ("--help", false), ("a b", false)] {
            let mut request = open(LaunchTarget::Claude, Some("ses_01"));
            let Operation::Open {
                resume: Some(resume),
                ..
            } = &mut request.operation
            else {
                panic!("an open");
            };
            resume.attach = Some(attach.to_owned());
            assert_eq!(request.validate().is_ok(), valid, "{attach:?}");
        }
    }

    #[test]
    fn session_requests_round_trip_and_replies_match_them() {
        let identity = grant();
        let list = browse(
            &identity,
            2,
            BrowseOperation::BrowseSessions {
                programs: vec![SessionProgram::Claude, SessionProgram::Codex],
                chats: Vec::new(),
            },
        );
        let named = browse(
            &identity,
            2,
            BrowseOperation::BrowseSessions {
                programs: vec![SessionProgram::Codex],
                chats: vec![(SessionProgram::Codex, "a-1".to_owned())],
            },
        );
        assert!(named.validate_request().is_ok());
        let wire = serde_json::to_string(&named).unwrap();
        assert_eq!(
            serde_json::from_str::<BrowseEnvelope>(&wire).unwrap(),
            named
        );
        // An older companion does not know the field.
        assert!(!serde_json::to_string(&list).unwrap().contains("chats"));
        let check = browse(
            &identity,
            3,
            BrowseOperation::BrowseResumeCheck {
                program: SessionProgram::Codex,
                path: path("/project"),
            },
        );
        let active = browse(
            &identity,
            2,
            BrowseOperation::BrowseActiveSessions {
                program: SessionProgram::Claude,
            },
        );
        let answer = browse(
            &identity,
            2,
            BrowseOperation::BrowseSessionsResult {
                offset: 0,
                data: Chunk::new(b"{}".to_vec()).unwrap(),
                done: true,
            },
        );
        for request in [&list, &active] {
            answer.validate_reply(request).unwrap();
        }
        for request in [&list, &active, &check] {
            request.validate_request().unwrap();
            assert_eq!(
                &decode_browse(&encode_browse(request).unwrap()).unwrap(),
                request
            );
        }
        for (program, folder, valid) in [
            (SessionProgram::Codex, "/project", true),
            (SessionProgram::Claude, "/project", false),
            (SessionProgram::Codex, "/other", false),
        ] {
            let reply = browse(
                &identity,
                3,
                BrowseOperation::BrowseResumeChecked {
                    program,
                    path: path(folder),
                    result: ResumeCheck::Ready,
                },
            );
            assert_eq!(reply.validate_reply(&check).is_ok(), valid);
            assert!(reply.validate_reply(&list).is_err());
        }
        for programs in [vec![], vec![SessionProgram::Claude, SessionProgram::Claude]] {
            assert!(browse(
                &identity,
                4,
                BrowseOperation::BrowseSessions {
                    programs,
                    chats: Vec::new()
                }
            )
            .validate_request()
            .is_err());
        }
    }

    #[test]
    fn a_session_deletion_names_one_valid_session_and_its_answer_the_same() {
        use made_remote::sessions::{DeletionStart, SessionDeletion};
        let identity = grant();
        let request = |id: &str| {
            browse(
                &identity,
                2,
                BrowseOperation::BrowseSessionDelete {
                    program: SessionProgram::Codex,
                    id: id.to_owned(),
                    start: DeletionStart::Background,
                },
            )
        };
        let answer = |program, id: &str| {
            browse(
                &identity,
                2,
                BrowseOperation::BrowseSessionDeleted {
                    program,
                    id: id.to_owned(),
                    outcome: SessionDeletion::Deleted,
                },
            )
        };
        let asked = request("one");
        asked.validate_request().unwrap();
        for id in ["", "--force", "../x", "a b"] {
            assert!(request(id).validate_request().is_err(), "{id:?}");
        }
        answer(SessionProgram::Codex, "one")
            .validate_reply(&asked)
            .unwrap();
        for other in [
            answer(SessionProgram::Codex, "two"),
            answer(SessionProgram::Claude, "one"),
        ] {
            assert!(other.validate_reply(&asked).is_err());
        }
        assert!(answer(SessionProgram::Codex, "one")
            .validate_request()
            .is_err());
    }

    #[test]
    fn a_session_list_stream_is_contiguous_and_bounded() {
        let identity = grant();
        let request = browse(
            &identity,
            2,
            BrowseOperation::BrowseSessions {
                programs: vec![SessionProgram::Claude],
                chats: Vec::new(),
            },
        );
        let part = |offset, size, done| {
            browse(
                &identity,
                2,
                BrowseOperation::BrowseSessionsResult {
                    offset,
                    data: Chunk::new(vec![b' '; size]).unwrap(),
                    done,
                },
            )
        };
        let mut progress = BrowseReplyProgress::new(request.clone()).unwrap();
        progress.accept(&part(0, 10, false)).unwrap();
        assert!(progress.finish().is_err());
        progress.accept(&part(10, 0, true)).unwrap();
        progress.finish().unwrap();

        let mut gap = BrowseReplyProgress::new(request.clone()).unwrap();
        gap.accept(&part(0, 10, false)).unwrap();
        assert!(gap.accept(&part(11, 1, true)).is_err());

        let mut idle = BrowseReplyProgress::new(request.clone()).unwrap();
        assert!(idle.accept(&part(0, 0, false)).is_err());

        let mut endless = BrowseReplyProgress::new(request).unwrap();
        let mut offset = 0;
        while offset < MAX_SESSIONS_WIRE_BYTES {
            endless
                .accept(&part(offset, MAX_CHUNK_BYTES, false))
                .unwrap();
            offset += MAX_CHUNK_BYTES as u64;
        }
        assert!(endless.accept(&part(offset, 1, true)).is_err());
    }
}

#[test]
fn worktree_counts_capability_and_wire_roundtrip() {
    use made_remote::git::ChangeCounts;

    // Older helpers omit `git_worktrees`, which must default to false.
    let legacy: Capabilities = serde_json::from_str(
        r#"{"target":"LinuxX64","tmux":false,"opencode":false,"shell_cwd":true,"helper_version":"0.9.0","git_history":true}"#,
    )
    .unwrap();
    assert!(!legacy.git_worktrees);
    assert!(!Capabilities::new(RemoteTarget::LinuxX64, "1.0.0").git_worktrees);

    let advertised = Capabilities {
        git_worktrees: true,
        ..Capabilities::new(RemoteTarget::MacosArm64, "1.0.0")
    };
    let wire_caps = serde_json::to_string(&advertised).unwrap();
    assert_eq!(
        serde_json::from_str::<Capabilities>(&wire_caps).unwrap(),
        advertised
    );

    // WorktreeCountsRead takes no path operand: injecting any field fails decode.
    assert!(serde_json::from_str::<Operation>(
        r#"{"op":"WorktreeCountsRead","data":{"path":"/etc"}}"#
    )
    .is_err());

    let root = path("/root");
    let read = request(Operation::WorktreeCountsRead);
    read.validate_request(&root, None).unwrap();

    let entries = vec![
        WorktreeCountEntry {
            path: path("/root"),
            counts: Some(ChangeCounts {
                conflicted: 1,
                staged: 2,
                modified: 3,
                untracked: 4,
            }),
        },
        WorktreeCountEntry {
            path: path("/worktrees/clean"),
            counts: Some(ChangeCounts::default()),
        },
        WorktreeCountEntry {
            path: path("/worktrees/failed"),
            counts: None,
        },
    ];
    for truncated in [false, true] {
        let reply = response(
            &read,
            Operation::WorktreeCountsResult {
                entries: entries.clone(),
                truncated,
            },
        );
        assert_eq!(
            reply.validate_request(&root, None),
            Err(ProtocolError::UnexpectedResponse)
        );
        reply.validate_reply(&read).unwrap();
        assert_eq!(
            response(&read, Operation::Ack).validate_reply(&read),
            Err(ProtocolError::UnexpectedResponse)
        );
        assert_eq!(
            reply.validate_reply(&WireEnvelope::new(
                read.identity.clone(),
                read.request_id,
                Operation::BranchRead,
            )),
            Err(ProtocolError::UnexpectedResponse)
        );

        let encoded = encode(&reply).unwrap();
        let mut decoder = FrameDecoder::new();
        let (consumed, decoded) = decoder.push(&encoded).unwrap();
        assert_eq!(consumed, encoded.len());
        assert_eq!(decoded.as_ref(), Some(&reply));
        decoder.finish().unwrap();

        let mut progress = ReplyProgress::new(read.clone()).unwrap();
        progress.accept(&reply).unwrap();
        progress.finish().unwrap();
        assert_eq!(progress.accept(&reply), Err(ProtocolError::Transfer));
    }
}

#[test]
fn worktree_counts_result_enforces_entry_cap_uniqueness_and_frame_budget() {
    use made_remote::git::ChangeCounts;

    assert_eq!(MAX_WORKTREE_COUNTS, 64);
    assert_eq!(WORKTREE_COUNTS_BUDGET, std::time::Duration::from_secs(7));
    assert!(WORKTREE_COUNTS_BUDGET < RPC_BOUND);

    let read = request(Operation::WorktreeCountsRead);
    let make_entries = |count: usize| -> Vec<WorktreeCountEntry> {
        (0..count)
            .map(|i| WorktreeCountEntry {
                path: path(&format!("/worktrees/wt-{i}")),
                counts: Some(ChangeCounts {
                    conflicted: 0,
                    staged: i,
                    modified: 1,
                    untracked: 0,
                }),
            })
            .collect()
    };

    // Exactly MAX_WORKTREE_COUNTS entries validate; one more is rejected.
    response(
        &read,
        Operation::WorktreeCountsResult {
            entries: make_entries(MAX_WORKTREE_COUNTS),
            truncated: false,
        },
    )
    .validate()
    .unwrap();
    assert_eq!(
        response(
            &read,
            Operation::WorktreeCountsResult {
                entries: make_entries(MAX_WORKTREE_COUNTS + 1),
                truncated: true,
            },
        )
        .validate(),
        Err(ProtocolError::Limit)
    );

    // Duplicate worktree paths are rejected.
    let dup = WorktreeCountEntry {
        path: path("/worktrees/same"),
        counts: Some(ChangeCounts::default()),
    };
    assert_eq!(
        response(
            &read,
            Operation::WorktreeCountsResult {
                entries: vec![dup.clone(), dup],
                truncated: false,
            },
        )
        .validate(),
        Err(ProtocolError::Path)
    );

    // Frame-size guard: 64 entries with long valid RemotePaths (~3500 bytes each)
    // exceed MAX_FRAME_BYTES (256 KiB) when serialized as JSON u8 arrays.
    let segment = "a".repeat(200);
    let long_entries: Vec<WorktreeCountEntry> = (0..MAX_WORKTREE_COUNTS)
        .map(|i| {
            let mut full = String::new();
            for _ in 0..17 {
                full.push('/');
                full.push_str(&segment);
            }
            full.push_str(&format!("/wt-{i:02}"));
            WorktreeCountEntry {
                path: path(&full),
                counts: Some(ChangeCounts {
                    conflicted: 0,
                    staged: 1,
                    modified: 2,
                    untracked: 3,
                }),
            }
        })
        .collect();
    let unguarded = response(
        &read,
        Operation::WorktreeCountsResult {
            entries: long_entries.clone(),
            truncated: false,
        },
    );
    assert_eq!(encode(&unguarded), Err(ProtocolError::Limit));

    let mut budget = WorktreeCountsFrameBudget::new(MAX_WORKTREE_COUNTS_PAYLOAD_BYTES);
    let mut kept = Vec::new();
    let mut truncated = false;
    for entry in long_entries {
        if budget.try_push(&entry) {
            kept.push(entry);
        } else {
            truncated = true;
            break;
        }
    }
    assert!(truncated, "long paths must trigger frame-size truncation");
    assert!(!kept.is_empty() && kept.len() < MAX_WORKTREE_COUNTS);
    let guarded = response(
        &read,
        Operation::WorktreeCountsResult {
            entries: kept,
            truncated,
        },
    );
    let encoded = encode(&guarded).unwrap();
    assert!(encoded.len() - 4 <= MAX_FRAME_BYTES);
    let mut decoder = FrameDecoder::new();
    let (consumed, decoded) = decoder.push(&encoded).unwrap();
    assert_eq!(consumed, encoded.len());
    assert_eq!(decoded.as_ref(), Some(&guarded));
}

#[test]
fn a_read_grant_allows_only_paths_under_its_folder_and_never_saves() {
    let root = path("/root");
    let folder = path("/elsewhere");
    let ok = frame(Operation::Preview {
        path: path("/elsewhere/a.png"),
        grant: Some(folder.clone()),
    });
    ok.validate_request(&root, None).unwrap();
    let media = frame(Operation::MediaRead {
        path: path("/elsewhere/a.png"),
        grant: Some(folder.clone()),
    });
    media.validate_request(&root, None).unwrap();
    let document = frame(Operation::DocumentOpen {
        path: path("/elsewhere/a.txt"),
        grant: Some(folder.clone()),
    });
    document.validate_request(&root, None).unwrap();
    // A grant for another folder, the folder itself, or no grant is refused.
    for bad in [
        Operation::Preview {
            path: path("/other/a.png"),
            grant: Some(folder.clone()),
        },
        Operation::Preview {
            path: folder.clone(),
            grant: Some(folder.clone()),
        },
        Operation::MediaRead {
            path: path("/elsewhere/a.png"),
            grant: None,
        },
    ] {
        assert_eq!(
            frame(bad).validate_request(&root, None),
            Err(ProtocolError::Path)
        );
    }
    // Saving outside the root is never granted by a read op.
    let outside = frame(Operation::SaveBegin {
        save_id: 1,
        path: path("/elsewhere/a.txt"),
        expected: FileVersionWire::from_version(&made_explorer::save::FileVersion::of_contents(
            b"x", None,
        )),
        overwrite: true,
        owner: None,
        total: 1,
    });
    assert_eq!(
        outside.validate_request(&root, None),
        Err(ProtocolError::Path)
    );
}
