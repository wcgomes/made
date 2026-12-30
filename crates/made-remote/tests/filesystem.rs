//! Unix path and private-root operations. Windows remotes are unsupported.
#![cfg(unix)]
#[path = "../../made-app/tests/isolated_home/mod.rs"]
mod isolated_home;

use made_remote::{
    filesystem::{remote, Filesystem},
    protocol::*,
};
use std::{
    ffi::OsString,
    fs,
    os::unix::{
        ffi::OsStringExt,
        fs::{symlink, PermissionsExt},
        net::UnixListener,
    },
    path::Path,
    time::{Duration, Instant},
};

/// macOS FSEvents can lag well beyond the watcher's 150 ms debounce. Negative
/// assertions poll for this long so they cannot pass merely because the event
/// had not arrived yet. Positive controls on the same subscription prove the
/// watcher was live around each negative window.
const SETTLE: Duration = Duration::from_secs(2);
/// Generous upper bound for a condition-based positive wait under parallel CI.
const CHANGE_DEADLINE: Duration = Duration::from_secs(5);

#[test]
fn guarded_list_preview_and_generation_are_server_scoped() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("unicode.txt"), "é".repeat(MAX_CHUNK_BYTES)).unwrap();
    fs::write(temp.path().join("binary"), b"hello\0world").unwrap();
    let root = remote(&fs::canonicalize(temp.path()).unwrap()).unwrap();
    let mut service = Filesystem::new(&root, 1).unwrap();
    let listings = service.list(&root).unwrap();
    assert!(matches!(
        listings.last(),
        Some(Operation::Listed { done: true, .. })
    ));
    for op in &listings {
        op.validate().unwrap();
    }
    let path = remote(&service.root().join("unicode.txt")).unwrap();
    let previews = service.preview(&path).unwrap();
    assert!(previews.len() > 1);
    for op in &previews {
        op.validate().unwrap();
    }
    let binary = remote(&service.root().join("binary")).unwrap();
    assert!(matches!(
        service.preview(&binary).unwrap()[0],
        Operation::PreviewResult {
            kind: PreviewKind::Binary,
            ..
        }
    ));
    service.select(&root).unwrap();
    assert_eq!(service.check(1), Err(ErrorCode::Stale));
}
#[test]
fn outside_root_never_reaches_a_preview() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    fs::create_dir(&root).unwrap();
    fs::write(temp.path().join("secret"), "not allowed").unwrap();
    let root = remote(&fs::canonicalize(root).unwrap()).unwrap();
    let service = Filesystem::new(&root, 1).unwrap();
    let outside = remote(&fs::canonicalize(temp.path()).unwrap().join("secret")).unwrap();
    assert_eq!(service.preview(&outside), Err(ErrorCode::Unauthorized));
}
/// A home that is a symlink: the grant is told as the home is named, and what
/// leads out of it stays refused.
#[test]
fn a_grant_named_through_a_symlink_covers_the_links_and_images_of_its_documents() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let plans = base.join("real/.claude/plans");
    fs::create_dir_all(&plans).unwrap();
    fs::create_dir_all(base.join("root")).unwrap();
    symlink(base.join("real"), base.join("home")).unwrap();
    for file in ["a.md", "b.md", "p.png"] {
        fs::write(plans.join(file), file).unwrap();
    }
    fs::write(base.join("real/.claude/top.md"), "top").unwrap();
    fs::write(base.join("real/secret.md"), "secret").unwrap();
    symlink(base.join("real/secret.md"), plans.join("escape.md")).unwrap();
    let service = Filesystem::new(&canonical_remote(&base.join("root")), 1).unwrap();
    for home in ["home", "real"] {
        let at = |path: &str| remote(&base.join(home).join(path)).unwrap();
        let grant = at(".claude");
        let document = at(".claude/plans/a.md");
        let link = |target: &str| {
            let target = LinkBytes::new(target.as_bytes().to_vec()).unwrap();
            let answer = service.resolve_link_with_grant(&document, &target, None, Some(&grant));
            let Operation::LinkResolved { answer, .. } = answer.unwrap() else {
                panic!("LinkResolved");
            };
            answer
        };
        let file = |path: &str| LinkAnswer::File { path: at(path) };
        assert_eq!(link("b.md"), file(".claude/plans/b.md"), "{home}");
        assert_eq!(link("../top.md"), file(".claude/top.md"), "{home}");
        assert_eq!(
            link(".."),
            LinkAnswer::Folder {
                path: grant.clone()
            }
        );
        for outside in ["../../secret.md", "../../gone.md", "escape.md"] {
            assert_eq!(link(outside), LinkAnswer::OutsideRoot, "{home} {outside}");
        }

        let image = |target: &str| {
            let target = LinkBytes::new(target.as_bytes().to_vec()).unwrap();
            service.document_image_with_grant(&document, &target, None, Some(&grant))
        };
        for named in ["p.png", "../plans/p.png"] {
            let read = image(named).unwrap();
            assert!(
                matches!(&read[..], [Operation::DocumentImageResult { state: MediaState::Loaded, data, .. }]
                    if data.as_bytes() == b"p.png"),
                "{home} {named}"
            );
        }
        for outside in ["../../secret.md", "escape.md"] {
            assert_eq!(image(outside), Err(ErrorCode::Unauthorized), "{home}");
        }
    }
}
#[test]
fn a_granted_outside_folder_reads_read_only_and_never_saves() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("note.txt"), "outside\n").unwrap();
    let root = canonical_remote(&root);
    let folder = canonical_remote(&outside);
    let note = remote(&fs::canonicalize(outside.join("note.txt")).unwrap()).unwrap();
    let service = Filesystem::new(&root, 1).unwrap();
    assert_eq!(
        service.preview_with_grant(&note, Some(&folder)).unwrap()[0],
        Operation::PreviewResult {
            path: note.clone(),
            kind: PreviewKind::Text,
            offset: 0,
            data: Chunk::new(b"outside\n".to_vec()).unwrap(),
            done: true,
        }
    );
    let document = service.document_with_grant(&note, Some(&folder)).unwrap();
    let Operation::DocumentResult {
        version, writable, ..
    } = &document[0]
    else {
        panic!("a document result");
    };
    assert!(!writable, "an outside file is read-only");
    let save = made_remote::filesystem::PendingSave {
        path: note.clone(),
        expected: version.unwrap(),
        overwrite: true,
        owner: None,
        total: 6,
        bytes: b"changed".to_vec(),
    };
    assert!(matches!(
        service.save(&save),
        SaveWire::Failed {
            reason: SaveFailure::OutsideRoot
        }
    ));
    assert_eq!(
        fs::read_to_string(outside.join("note.txt")).unwrap(),
        "outside\n"
    );
    // The grant belongs only to this request; a later read without it is
    // still refused.
    assert_eq!(service.preview(&note), Err(ErrorCode::Unauthorized));
}

fn canonical_remote(path: &Path) -> RemotePath {
    remote(&fs::canonicalize(path).unwrap()).unwrap()
}

fn listings(operations: &[Operation]) -> Vec<&DirectoryEntry> {
    operations
        .iter()
        .flat_map(|operation| match operation {
            Operation::Listed { entries, .. } => entries.iter().collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect()
}

fn wait_for_change(service: &mut Filesystem, expected: &RemotePath) {
    let deadline = Instant::now() + CHANGE_DEADLINE;
    loop {
        if let Some(operation) = service.poll_change() {
            assert_eq!(
                operation,
                Operation::Changed {
                    path: expected.clone()
                }
            );
            // A burst may queue more than one coalesced change; clear them so
            // the following negative window observes only new activity.
            drain_changes(service);
            return;
        }
        assert!(Instant::now() < deadline, "watch deadline");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn drain_changes(service: &mut Filesystem) {
    while service.poll_change().is_some() {}
}

/// Asserts no change is delivered during `settle`, while polling continuously.
/// This is deliberately a bounded condition wait, not an immediate `None`
/// check: macOS FSEvents delivery can lag by more than a second.
fn assert_no_change_for(service: &mut Filesystem, settle: Duration) {
    let deadline = Instant::now() + settle;
    loop {
        if let Some(operation) = service.poll_change() {
            panic!("unexpected watch change during a negative window: {operation:?}");
        }
        if Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Polls a real filesystem condition after draining pending changes. This
/// tolerates macOS splitting one logical operation into several FSEvents
/// notifications without weakening the assertion to a single early sample.
fn wait_until(
    service: &mut Filesystem,
    timeout: Duration,
    mut ready: impl FnMut(&Filesystem) -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let _ = service.poll_change();
        if ready(service) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn has_entry(service: &Filesystem, root: &RemotePath, name: &str) -> bool {
    listings(&service.list(root).unwrap())
        .iter()
        .any(|entry| entry.path.as_bytes().ends_with(name.as_bytes()))
}

fn preview_text(service: &Filesystem, path: &RemotePath) -> Vec<u8> {
    service
        .preview(path)
        .unwrap()
        .iter()
        .flat_map(|operation| match operation {
            Operation::PreviewResult { data, .. } => data.as_bytes().to_vec(),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn listing_streams_eight_entry_batches_and_preserves_non_utf8_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let root_path = temp.path().join("root");
    fs::create_dir(&root_path).unwrap();
    for index in 0..17 {
        fs::write(root_path.join(format!("file-{index:02}.txt")), b"").unwrap();
    }
    let raw_name = OsString::from_vec(b"raw-\xff.txt".to_vec());
    // macOS APFS rejects invalid UTF-8 file names with EILSEQ; Linux accepts
    // arbitrary POSIX path bytes. The wire conversion is exercised on both.
    let raw_created = fs::write(root_path.join(&raw_name), "raw text").is_ok();
    let root = canonical_remote(&root_path);
    let service = Filesystem::new(&root, 1).unwrap();

    let operations = service.list(&root).unwrap();
    assert_eq!(operations.len(), 3, "8 + 8 + the remaining 1 or 2 entries");
    let mut entries = Vec::new();
    for (index, operation) in operations.iter().enumerate() {
        operation.validate().unwrap();
        let Operation::Listed {
            path,
            entries: batch,
            truncated,
            done,
        } = operation
        else {
            panic!("list returned a non-listing operation");
        };
        assert_eq!(path, &root);
        assert!(!truncated);
        assert!(batch.len() <= 8);
        assert_eq!(*done, index + 1 == operations.len());
        entries.extend(batch.iter().cloned());
    }
    assert_eq!(entries.len(), if raw_created { 18 } else { 17 });

    let mut raw_bytes = root.as_bytes().to_vec();
    raw_bytes.push(b'/');
    raw_bytes.extend_from_slice(b"raw-\xff.txt");
    let raw_path = remote(&service.root().join(&raw_name)).unwrap();
    assert_eq!(raw_path.as_bytes(), raw_bytes);
    assert!(raw_path.to_utf8().is_err());
    if let Some(raw_entry) = entries
        .iter()
        .find(|entry| entry.path.as_bytes() == raw_bytes)
    {
        assert_eq!(raw_entry.kind, EntryKind::File);
        let previews = service.preview(&raw_entry.path).unwrap();
        let content: Vec<u8> = previews
            .iter()
            .flat_map(|operation| match operation {
                Operation::PreviewResult { data, .. } => data.as_bytes().to_vec(),
                _ => Vec::new(),
            })
            .collect();
        assert_eq!(content, b"raw text");
    } else {
        assert!(!raw_created, "a host that accepts the name must list it");
        let previews = service.preview(&raw_path).unwrap();
        assert!(matches!(
            &previews[0],
            Operation::PreviewResult {
                kind: PreviewKind::Missing,
                ..
            }
        ));
    }
}

#[test]
fn directory_entry_cap_is_visible_without_a_synthetic_error_path() {
    let temp = tempfile::tempdir().unwrap();
    let root_path = temp.path().join("root");
    fs::create_dir(&root_path).unwrap();
    for index in 0..=MAX_DIRECTORY_ENTRIES {
        fs::write(root_path.join(format!("f-{index:05}")), b"").unwrap();
    }
    let root = canonical_remote(&root_path);
    let service = Filesystem::new(&root, 1).unwrap();

    let operations = service.list(&root).unwrap();
    assert_eq!(MAX_DIRECTORY_ENTRIES, 10_000);
    assert_eq!(
        operations.len(),
        MAX_DIRECTORY_ENTRIES.div_ceil(8),
        "only the 10,000 real entries are streamed"
    );
    let mut count = 0;
    for (index, operation) in operations.iter().enumerate() {
        operation.validate().unwrap();
        let Operation::Listed {
            entries,
            truncated,
            done,
            ..
        } = operation
        else {
            panic!("list returned a non-listing operation");
        };
        // The client rejects `truncated` on a non-final frame.
        assert_eq!(
            *truncated,
            index + 1 == operations.len(),
            "truncation rides on the final batch"
        );
        assert!(entries.len() <= 8);
        assert!(entries.iter().all(|entry| entry.kind == EntryKind::File));
        assert_eq!(*done, index + 1 == operations.len());
        count += entries.len();
    }
    assert_eq!(count, MAX_DIRECTORY_ENTRIES);
}

#[test]
fn preview_caps_classify_exact_chunks_oversize_invalid_utf8_and_missing() {
    let temp = tempfile::tempdir().unwrap();
    let root_path = temp.path().join("root");
    fs::create_dir(&root_path).unwrap();
    fs::write(root_path.join("empty"), b"").unwrap();
    fs::write(root_path.join("chunked"), vec![b'a'; MAX_CHUNK_BYTES * 2]).unwrap();
    fs::write(
        root_path.join("too-large"),
        vec![b'a'; MAX_PREVIEW_BYTES as usize + 1],
    )
    .unwrap();
    fs::write(root_path.join("invalid"), [0xff, 0xfe]).unwrap();
    fs::create_dir(root_path.join("directory")).unwrap();
    let root = canonical_remote(&root_path);
    let service = Filesystem::new(&root, 1).unwrap();
    let path = |name: &str| remote(&fs::canonicalize(root_path.join(name)).unwrap()).unwrap();

    let empty = service.preview(&path("empty")).unwrap();
    assert_eq!(empty.len(), 1);
    assert!(matches!(
        &empty[0],
        Operation::PreviewResult {
            kind: PreviewKind::Text,
            offset: 0,
            data,
            done: true,
            ..
        } if data.as_bytes().is_empty()
    ));

    let chunked = service.preview(&path("chunked")).unwrap();
    assert_eq!(chunked.len(), 2);
    for (index, operation) in chunked.iter().enumerate() {
        operation.validate().unwrap();
        let Operation::PreviewResult {
            kind,
            offset,
            data,
            done,
            ..
        } = operation
        else {
            panic!("preview returned a non-preview operation");
        };
        assert_eq!(*kind, PreviewKind::Text);
        assert_eq!(*offset, (index * MAX_CHUNK_BYTES) as u64);
        assert_eq!(data.as_bytes().len(), MAX_CHUNK_BYTES);
        assert_eq!(*done, index == 1);
    }

    let too_large = service.preview(&path("too-large")).unwrap();
    assert!(matches!(
        &too_large[0],
        Operation::PreviewResult {
            kind: PreviewKind::TooLarge,
            done: true,
            data,
            ..
        } if data.as_bytes().is_empty()
    ));
    let invalid = service.preview(&path("invalid")).unwrap();
    assert!(matches!(
        &invalid[0],
        Operation::PreviewResult {
            kind: PreviewKind::InvalidUtf8,
            done: true,
            data,
            ..
        } if data.as_bytes().is_empty()
    ));
    let directory = service.preview(&path("directory")).unwrap();
    assert!(matches!(
        &directory[0],
        Operation::PreviewResult {
            kind: PreviewKind::NotRegular,
            ..
        }
    ));
    let missing = service
        .preview(&remote(&root_path.join("missing")).unwrap())
        .unwrap();
    assert!(matches!(
        &missing[0],
        Operation::PreviewResult {
            kind: PreviewKind::Missing,
            ..
        }
    ));
    assert_eq!(
        service.list(&path("empty")),
        Err(ErrorCode::Unavailable),
        "a file is never listed as a directory"
    );
}

#[test]
fn unreadable_child_directory_is_typed_unavailable_without_hiding_siblings() {
    let temp = tempfile::tempdir().unwrap();
    let root_path = temp.path().join("root");
    fs::create_dir(&root_path).unwrap();
    fs::write(root_path.join("visible.txt"), "visible").unwrap();
    let locked_path = root_path.join("locked");
    fs::create_dir(&locked_path).unwrap();
    fs::write(locked_path.join("hidden.txt"), "hidden").unwrap();
    fs::set_permissions(&locked_path, fs::Permissions::from_mode(0o000)).unwrap();

    if fs::read_dir(&locked_path).is_ok() {
        fs::set_permissions(&locked_path, fs::Permissions::from_mode(0o755)).unwrap();
        eprintln!("skipping unreadable-child assertion when running as root");
        return;
    }

    let root = canonical_remote(&root_path);
    let locked = canonical_remote(&locked_path);
    let service = Filesystem::new(&root, 1).unwrap();

    let operations = service.list(&root).unwrap();
    let entries = listings(&operations);
    assert!(
        entries.iter().any(|entry| {
            entry.path.as_bytes().ends_with(b"/locked") && entry.kind == EntryKind::Directory
        }),
        "the unreadable directory remains visible as a directory entry"
    );
    assert!(
        entries
            .iter()
            .any(|entry| entry.path.as_bytes().ends_with(b"/visible.txt")),
        "an unreadable child never hides its readable siblings"
    );

    let unreadable = service.list(&locked);
    let preview = service.preview(&locked).unwrap();
    fs::set_permissions(&locked_path, fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(
        unreadable,
        Err(ErrorCode::Unavailable),
        "the server reports an unreadable child instead of an empty listing"
    );
    assert!(
        matches!(
            &preview[0],
            Operation::PreviewResult {
                kind: PreviewKind::NotRegular,
                ..
            }
        ),
        "a directory preview never opens the unreadable child"
    );
    assert!(
        service.list(&locked).is_ok(),
        "restoring permissions proves the failure came from the child's mode"
    );
}

#[test]
fn symlink_escape_is_listed_but_outside_root_following_is_forbidden() {
    let temp = tempfile::tempdir().unwrap();
    let root_path = temp.path().join("root");
    fs::create_dir(&root_path).unwrap();
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, "outside secret").unwrap();
    fs::write(root_path.join("inside.txt"), "inside").unwrap();
    fs::create_dir(root_path.join("directory")).unwrap();
    symlink(&outside, root_path.join("escape")).unwrap();
    symlink(root_path.join("inside.txt"), root_path.join("inside-link")).unwrap();
    let _socket = UnixListener::bind(root_path.join("socket")).unwrap();
    let root = canonical_remote(&root_path);
    let service = Filesystem::new(&root, 1).unwrap();

    let operations = service.list(&root).unwrap();
    let entries = listings(&operations);
    let kind = |name: &str| {
        entries
            .iter()
            .find(|entry| {
                entry
                    .path
                    .as_bytes()
                    .ends_with(format!("/{name}").as_bytes())
            })
            .map(|entry| entry.kind)
            .unwrap()
    };
    assert_eq!(kind("escape"), EntryKind::Symlink);
    assert_eq!(kind("inside-link"), EntryKind::Symlink);
    assert_eq!(kind("socket"), EntryKind::Other);
    assert_eq!(kind("directory"), EntryKind::Directory);

    let escape = remote(&root_path.join("escape")).unwrap();
    assert_eq!(service.preview(&escape), Err(ErrorCode::Unauthorized));
    let socket = remote(&root_path.join("socket")).unwrap();
    let preview = service.preview(&socket).unwrap();
    assert!(matches!(
        &preview[0],
        Operation::PreviewResult {
            kind: PreviewKind::NotRegular,
            ..
        }
    ));
    let inside_link = remote(&root_path.join("inside-link")).unwrap();
    let preview = service.preview(&inside_link).unwrap();
    assert!(matches!(
        &preview[0],
        Operation::PreviewResult {
            kind: PreviewKind::Text,
            ..
        }
    ));

    let outside_remote = remote(&fs::canonicalize(&outside).unwrap()).unwrap();
    assert_eq!(service.list(&outside_remote), Err(ErrorCode::Unauthorized));
    let mut service = service;
    assert_eq!(service.watch(&outside_remote), Err(ErrorCode::Unauthorized));
    assert_eq!(
        RemotePath::new([root.as_bytes(), b"/../outside.txt"].concat()),
        Err(ProtocolError::Path),
        "lexical traversal cannot even be represented on the wire"
    );
    assert!(
        matches!(
            Filesystem::new(&remote(&outside).unwrap(), 1),
            Err(ErrorCode::Unavailable)
        ),
        "a file cannot become a trusted root"
    );
    assert!(matches!(
        Filesystem::new(&root, 0),
        Err(ErrorCode::InvalidRequest)
    ));
}

#[test]
fn watch_is_non_recursive_and_cancel_or_root_switch_drops_delivery() {
    let temp = tempfile::tempdir().unwrap();
    let root_path = temp.path().join("root");
    let sub_path = root_path.join("sub");
    let nested_path = sub_path.join("nested");
    fs::create_dir_all(&nested_path).unwrap();
    let root = canonical_remote(&root_path);
    let sub = canonical_remote(&sub_path);
    let mut service = Filesystem::new(&root, 1).unwrap();

    // Positive control: this exact subscription is live before the negative.
    service.watch(&sub).unwrap();
    fs::write(sub_path.join("direct.txt"), "direct").unwrap();
    wait_for_change(&mut service, &sub);

    // A non-recursive subscription never reports a nested write. The settle
    // window covers macOS FSEvents coalescing latency; the positive control
    // above and below proves the watcher is otherwise live.
    fs::write(nested_path.join("nested.txt"), "nested").unwrap();
    assert_no_change_for(&mut service, SETTLE);

    service.cancel_watch();
    fs::write(sub_path.join("after-cancel.txt"), "cancelled").unwrap();
    assert_no_change_for(&mut service, SETTLE);

    // Root switch: prove the root subscription was live, then select a new
    // root and verify writes under the old root produce nothing.
    service.watch(&root).unwrap();
    fs::write(root_path.join("root-direct.txt"), "root").unwrap();
    wait_for_change(&mut service, &root);
    let selected = service.select(&sub).unwrap();
    assert!(matches!(
        selected,
        Operation::RootResult {
            ref requested,
            ref path,
            generation: 2,
        } if requested == &sub && path == &sub
    ));
    assert_eq!(service.check(1), Err(ErrorCode::Stale));
    assert_eq!(service.check(2), Ok(()));
    fs::write(sub_path.join("while-unwatched.txt"), "ignored").unwrap();
    assert_no_change_for(&mut service, SETTLE);

    // A fresh subscription after the switch is live again.
    service.watch(&sub).unwrap();
    fs::write(sub_path.join("watched.txt"), "watched").unwrap();
    wait_for_change(&mut service, &sub);

    let missing = remote(&root_path.join("missing")).unwrap();
    assert_eq!(service.select(&missing), Err(ErrorCode::Unavailable));
    assert_eq!(service.check(2), Ok(()), "failed roots never advance");
    let validated = service.validate_root(&root).unwrap();
    assert!(matches!(
        validated,
        Operation::RootResult { generation: 2, .. }
    ));
    assert_eq!(service.check(2), Ok(()), "validation is read-only");

    let mut max = Filesystem::new(&root, u64::MAX).unwrap();
    assert_eq!(max.select(&root), Err(ErrorCode::Limit));
    assert_eq!(max.generation(), u64::MAX);
    assert_eq!(max.check(u64::MAX), Ok(()));
}

#[test]
fn watch_change_is_a_rescan_signal_for_listing_and_preview() {
    let temp = tempfile::tempdir().unwrap();
    let root_path = temp.path().join("root");
    fs::create_dir(&root_path).unwrap();
    let existing = root_path.join("existing.txt");
    fs::write(&existing, "before").unwrap();
    let root = canonical_remote(&root_path);
    let mut service = Filesystem::new(&root, 1).unwrap();
    service.watch(&root).unwrap();

    // Create: Changed is the rescan signal, and a reload sees the new entry.
    let created = root_path.join("created.txt");
    fs::write(&created, "created").unwrap();
    wait_for_change(&mut service, &root);
    assert!(
        wait_until(&mut service, CHANGE_DEADLINE, |service| has_entry(
            service,
            &root,
            "/created.txt"
        )),
        "a rescan reloads the listing with the created entry"
    );

    // Modify: reloading the affected preview returns the new content.
    fs::write(&existing, "after").unwrap();
    wait_for_change(&mut service, &root);
    assert!(
        wait_until(&mut service, CHANGE_DEADLINE, |service| {
            preview_text(service, &canonical_remote(&existing)) == b"after"
        }),
        "a rescan reloads the affected preview"
    );

    // Rename: a rescan reports the new name and no stale old name.
    let renamed = root_path.join("renamed.txt");
    fs::rename(&created, &renamed).unwrap();
    wait_for_change(&mut service, &root);
    assert!(
        wait_until(&mut service, CHANGE_DEADLINE, |service| {
            has_entry(service, &root, "/renamed.txt") && !has_entry(service, &root, "/created.txt")
        }),
        "a rescan replaces the renamed entry without a stale old name"
    );

    // Delete: a rescan removes the entry instead of serving stale metadata.
    fs::remove_file(&renamed).unwrap();
    wait_for_change(&mut service, &root);
    assert!(
        wait_until(&mut service, CHANGE_DEADLINE, |service| !has_entry(
            service,
            &root,
            "/renamed.txt"
        )),
        "a rescan removes a deleted entry from the listing"
    );
}

// Screen-scoped remote browse grant (SSH-12), exercised end to end through the
// companion's `--stdio` entry point exactly as the SSH channel reaches it.

use made_remote::{
    git::{is_read_only_git_args, GitCommand},
    sanitize::sanitize_display,
};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    process::{Command, ExitStatus, Stdio},
};

struct BrowseRun {
    status: ExitStatus,
    replies: Vec<BrowseEnvelope>,
    raw: Vec<u8>,
    home: tempfile::TempDir,
    cwd: tempfile::TempDir,
}

impl BrowseRun {
    fn replies_to(&self, request_id: u64) -> Vec<&BrowseOperation> {
        self.replies
            .iter()
            .filter(|reply| reply.request_id == request_id)
            .map(|reply| &reply.operation)
            .collect()
    }
    /// The grant writes nothing: no runtime, data or state directory under
    /// the remote user's home, and nothing in the helper's working directory.
    fn assert_wrote_nothing(&self) {
        assert_eq!(fs::read_dir(self.home.path()).unwrap().count(), 0);
        assert_eq!(fs::read_dir(self.cwd.path()).unwrap().count(), 0);
    }
}

fn browse_grant() -> BrowseIdentity {
    BrowseIdentity {
        authority: AuthorityId([5; 16]),
        grant: BrowseGrant::random().unwrap(),
        epoch: 1,
    }
}

fn browse_frames(identity: &BrowseIdentity, operations: Vec<BrowseOperation>) -> Vec<u8> {
    operations
        .into_iter()
        .enumerate()
        .flat_map(|(index, operation)| {
            encode_browse(&BrowseEnvelope::new(
                identity.clone(),
                index as u64 + 1,
                operation,
            ))
            .unwrap()
        })
        .collect()
}

fn raw_frame(value: &serde_json::Value) -> Vec<u8> {
    let payload = serde_json::to_vec(value).unwrap();
    let mut bytes = (payload.len() as u32).to_be_bytes().to_vec();
    bytes.extend(payload);
    bytes
}

/// Run one companion `--stdio` session with an isolated, empty home and
/// working directory. The session must end within bounded time.
fn run_browse(input: &[u8]) -> BrowseRun {
    run_browse_with_home(input, HomeEnv::Isolated)
}

/// What the helper process's own `HOME` is for one session.
enum HomeEnv<'a> {
    Isolated,
    Set(&'a Path),
    Unset,
}

fn run_browse_with_home(input: &[u8], home_env: HomeEnv<'_>) -> BrowseRun {
    run_browse_with_env(input, home_env, &[])
}

/// One session with extra variables in the helper's environment.
fn run_browse_with_env(
    input: &[u8],
    home_env: HomeEnv<'_>,
    extra: &[(&str, &std::ffi::OsStr)],
) -> BrowseRun {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_made-remote"));
    command.arg("--stdio").env_clear();
    command.envs(extra.iter().copied());
    match home_env {
        HomeEnv::Isolated => {
            command.env("HOME", home.path());
        }
        HomeEnv::Set(path) => {
            command.env("HOME", path);
        }
        HomeEnv::Unset => {}
    }
    let mut child = command
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .current_dir(cwd.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).unwrap();
        bytes
    });
    {
        // The helper may end the grant before reading everything.
        let mut stdin = child.stdin.take().unwrap();
        let _ = stdin.write_all(input);
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("the browse helper did not finish within bounded time");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let raw = reader.join().unwrap();
    let mut decoder = BrowseFrameDecoder::new();
    let mut rest = raw.as_slice();
    let mut replies = Vec::new();
    while !rest.is_empty() {
        let (consumed, frame) = decoder.push(rest).unwrap();
        rest = &rest[consumed..];
        replies.extend(frame);
    }
    decoder.finish().unwrap();
    BrowseRun {
        status,
        replies,
        raw,
        home,
        cwd,
    }
}

fn checked(run: &BrowseRun, request_id: u64) -> DirectoryCheck {
    match run.replies_to(request_id).as_slice() {
        [BrowseOperation::BrowseChecked { result, .. }] => result.clone(),
        other => panic!("request {request_id}: unexpected replies {}", other.len()),
    }
}

/// Every frame of one listing passes the client's bounded progress check.
fn browse_listing(
    run: &BrowseRun,
    identity: &BrowseIdentity,
    request_id: u64,
    path: &RemotePath,
) -> (Vec<DirectoryEntry>, bool) {
    let mut progress = BrowseReplyProgress::new(BrowseEnvelope::new(
        identity.clone(),
        request_id,
        BrowseOperation::BrowseList { path: path.clone() },
    ))
    .unwrap();
    let mut entries = Vec::new();
    for reply in run.replies.iter().filter(|r| r.request_id == request_id) {
        progress.accept(reply).unwrap();
        match &reply.operation {
            BrowseOperation::BrowseListed { entries: batch, .. } => {
                entries.extend(batch.iter().cloned())
            }
            _ => panic!("request {request_id}: listing failed"),
        }
    }
    progress.finish().unwrap();
    (entries, progress.is_truncated())
}

fn entry_kind(entries: &[DirectoryEntry], name: &[u8]) -> Option<EntryKind> {
    entries
        .iter()
        .find(|entry| entry.path.as_bytes().rsplit(|b| *b == b'/').next() == Some(name))
        .map(|entry| entry.kind)
}

fn native_remote(path: &Path) -> RemotePath {
    remote(path).unwrap()
}

#[test]
fn browse_grant_checks_absolute_directories_on_the_server() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    fs::create_dir(base.join("project")).unwrap();
    fs::write(base.join("notes.txt"), "notes").unwrap();
    symlink(base.join("project"), base.join("linked")).unwrap();
    symlink(base.join("gone"), base.join("dangling")).unwrap();
    fs::create_dir(base.join("locked")).unwrap();
    fs::set_permissions(base.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
    let root_bypasses_modes = fs::read_dir(base.join("locked")).is_ok();

    let identity = browse_grant();
    let check = |name: &str| BrowseOperation::BrowseCheck {
        path: native_remote(&base.join(name)),
    };
    let run = run_browse(&browse_frames(
        &identity,
        vec![
            BrowseOperation::BrowseOpen,
            check("project"),
            check("notes.txt"),
            check("missing"),
            check("linked"),
            check("dangling"),
            check("locked"),
            check("notes.txt/child"),
            BrowseOperation::BrowseClose,
        ],
    ));
    fs::set_permissions(base.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();

    assert!(run.status.success());
    assert_eq!(
        run.replies_to(1),
        [&BrowseOperation::BrowseOpened {
            home: Some(native_remote(&fs::canonicalize(run.home.path()).unwrap())),
        }],
        "the open reply carries the helper user's canonical home"
    );
    let project = native_remote(&base.join("project"));
    assert_eq!(
        checked(&run, 2),
        DirectoryCheck::Directory {
            path: project.clone()
        }
    );
    assert_eq!(checked(&run, 3), DirectoryCheck::NotDirectory);
    assert_eq!(checked(&run, 4), DirectoryCheck::Missing);
    assert_eq!(
        checked(&run, 5),
        DirectoryCheck::Directory { path: project },
        "a symlinked directory resolves to the server's canonical path"
    );
    assert_eq!(checked(&run, 6), DirectoryCheck::Missing);
    if root_bypasses_modes {
        eprintln!("skipping unreadable-directory assertion when running as root");
    } else {
        assert_eq!(checked(&run, 7), DirectoryCheck::Unreadable);
    }
    assert_eq!(checked(&run, 8), DirectoryCheck::Missing);
    assert_eq!(run.replies_to(9), [&BrowseOperation::BrowseClosed]);
    for reply in &run.replies {
        assert!(reply.identity.matches(&identity));
    }
    run.assert_wrote_nothing();

    // Absolute-path validation happens on the server too: a relative or
    // traversing path is a malformed frame that ends the grant unanswered.
    let request = serde_json::to_value(BrowseEnvelope::new(
        identity.clone(),
        2,
        BrowseOperation::BrowseCheck {
            path: native_remote(&base),
        },
    ))
    .unwrap();
    for hostile in [
        b"project".to_vec(),
        [base.to_str().unwrap().as_bytes(), b"/../etc"].concat(),
        [base.to_str().unwrap().as_bytes(), b"/./project"].concat(),
        b"".to_vec(),
    ] {
        let mut frame = request.clone();
        frame["operation"]["data"]["path"] = serde_json::json!(hostile);
        let mut input = browse_frames(&identity, vec![BrowseOperation::BrowseOpen]);
        input.extend(raw_frame(&frame));
        let run = run_browse(&input);
        assert!(!run.status.success());
        assert_eq!(run.replies.len(), 1, "only the open is answered");
        assert!(run.replies_to(2).is_empty());
        run.assert_wrote_nothing();
    }
}

#[test]
fn browse_listing_is_capped_at_1000_entries_with_folders_kept() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let big = base.join("big");
    fs::create_dir(&big).unwrap();
    for i in 0..1100 {
        fs::write(big.join(format!("file-{i:04}")), "").unwrap();
    }
    for i in 0..5 {
        fs::create_dir(big.join(format!("zz-folder-{i}"))).unwrap();
    }
    let small = base.join("small");
    fs::create_dir(&small).unwrap();
    fs::create_dir(small.join("one")).unwrap();

    let identity = browse_grant();
    let big_path = native_remote(&big);
    let small_path = native_remote(&small);
    let run = run_browse(&browse_frames(
        &identity,
        vec![
            BrowseOperation::BrowseOpen,
            BrowseOperation::BrowseList {
                path: big_path.clone(),
            },
            BrowseOperation::BrowseList {
                path: small_path.clone(),
            },
            BrowseOperation::BrowseClose,
        ],
    ));
    assert!(run.status.success());
    let (entries, truncated) = browse_listing(&run, &identity, 2, &big_path);
    assert_eq!(entries.len(), MAX_BROWSE_ENTRIES);
    assert!(truncated, "the cap is reported, never silent");
    for i in 0..5 {
        assert_eq!(
            entry_kind(&entries, format!("zz-folder-{i}").as_bytes()),
            Some(EntryKind::Directory),
            "folders survive the cap"
        );
    }
    assert!(entries.iter().all(|e| e.path.is_direct_child_of(&big_path)));
    let (entries, truncated) = browse_listing(&run, &identity, 3, &small_path);
    assert!(!truncated);
    assert_eq!(entries.len(), 1);
    assert_eq!(entry_kind(&entries, b"one"), Some(EntryKind::Directory));
    run.assert_wrote_nothing();
}

#[test]
fn browse_listing_reports_symlinks_without_following_them() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let root = base.join("root");
    let outside = base.join("outside");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::create_dir(outside.join("inner")).unwrap();
    fs::write(base.join("secret.txt"), "outside secret bytes").unwrap();
    fs::create_dir(root.join("real")).unwrap();
    symlink(base.join("secret.txt"), root.join("escape")).unwrap();
    symlink(&outside, root.join("outside-dir")).unwrap();

    let identity = browse_grant();
    let root_path = native_remote(&root);
    let through_link = native_remote(&root.join("outside-dir"));
    let run = run_browse(&browse_frames(
        &identity,
        vec![
            BrowseOperation::BrowseOpen,
            BrowseOperation::BrowseList {
                path: root_path.clone(),
            },
            BrowseOperation::BrowseList {
                path: through_link.clone(),
            },
            BrowseOperation::BrowseCheck {
                path: native_remote(&root.join("escape")),
            },
            BrowseOperation::BrowseList {
                path: native_remote(&root.join("escape")),
            },
            BrowseOperation::BrowseGitRead {
                path: native_remote(&root.join("escape")),
                command: GitRead::Status,
            },
            BrowseOperation::BrowseClose,
        ],
    ));
    assert!(run.status.success());
    let (entries, _) = browse_listing(&run, &identity, 2, &root_path);
    assert_eq!(entry_kind(&entries, b"escape"), Some(EntryKind::Symlink));
    assert_eq!(
        entry_kind(&entries, b"outside-dir"),
        Some(EntryKind::Symlink)
    );
    assert_eq!(entry_kind(&entries, b"real"), Some(EntryKind::Directory));
    // Navigating through a link lists its target's children under the
    // requested spelling, so every entry stays a direct child of the request.
    let (entries, _) = browse_listing(&run, &identity, 3, &through_link);
    assert_eq!(entry_kind(&entries, b"inner"), Some(EntryKind::Directory));
    assert!(entries
        .iter()
        .all(|e| e.path.is_direct_child_of(&through_link)));
    assert_eq!(checked(&run, 4), DirectoryCheck::NotDirectory);
    assert!(matches!(
        run.replies_to(5).as_slice(),
        [BrowseOperation::Error { .. }]
    ));
    assert!(matches!(
        run.replies_to(6).as_slice(),
        [BrowseOperation::Error { .. }]
    ));
    assert!(!run
        .raw
        .windows(b"outside secret".len())
        .any(|w| w == b"outside secret"));
    run.assert_wrote_nothing();
}

#[test]
fn browse_never_reads_contents_executes_names_or_accepts_other_verbs() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let dir = base.join("hostile");
    fs::create_dir(&dir).unwrap();
    let names = [
        "$(touch PWNED)",
        "-rf",
        "; touch PWNED2",
        "--upload-pack=touch PWNED3",
        "line\nbreak",
        "bidi\u{202E}txt",
        "`touch PWNED4`",
    ];
    for name in names {
        fs::create_dir(dir.join(name)).unwrap();
    }
    // Opening a FIFO for reading would block: the helper must only stat it.
    let fifo = dir.join("pipe");
    let has_fifo = Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|s| s.success());
    fs::write(dir.join("secret"), "never read").unwrap();
    fs::set_permissions(dir.join("secret"), fs::Permissions::from_mode(0o000)).unwrap();

    let identity = browse_grant();
    let dir_path = native_remote(&dir);
    let mut operations = vec![
        BrowseOperation::BrowseOpen,
        BrowseOperation::BrowseList {
            path: dir_path.clone(),
        },
        BrowseOperation::BrowseCheck {
            path: native_remote(&dir.join("secret")),
        },
        BrowseOperation::BrowseCheck {
            path: native_remote(&fifo),
        },
    ];
    for name in names {
        operations.push(BrowseOperation::BrowseGitRead {
            path: native_remote(&dir.join(name)),
            command: GitRead::ShowToplevel,
        });
    }
    operations.push(BrowseOperation::BrowseClose);
    let run = run_browse(&browse_frames(&identity, operations));
    fs::set_permissions(dir.join("secret"), fs::Permissions::from_mode(0o600)).unwrap();
    assert!(run.status.success());

    let (entries, _) = browse_listing(&run, &identity, 2, &dir_path);
    for name in names {
        assert_eq!(
            entry_kind(&entries, name.as_bytes()),
            Some(EntryKind::Directory),
            "names travel as exact bytes"
        );
        let shown = sanitize_display(name, 255);
        assert!(!shown
            .chars()
            .any(|c| c.is_control() || made_remote::sanitize::is_format_control(c)));
    }
    if has_fifo {
        assert_eq!(entry_kind(&entries, b"pipe"), Some(EntryKind::Other));
        assert_eq!(checked(&run, 4), DirectoryCheck::NotDirectory);
    }
    assert_eq!(checked(&run, 3), DirectoryCheck::NotDirectory);
    assert!(!run.raw.windows(10).any(|w| w == b"never read"));
    for (base_dir, label) in [
        (dir.as_path(), "workspace"),
        (run.cwd.path(), "cwd"),
        (run.home.path(), "home"),
    ] {
        for pwned in ["PWNED", "PWNED2", "PWNED3", "PWNED4"] {
            assert!(
                !base_dir.join(pwned).exists(),
                "{label}: a name was executed"
            );
        }
    }
    run.assert_wrote_nothing();

    // No content-reading, watching, terminal or upload verb exists for the
    // browse grant: such a frame ends the grant unanswered.
    let template = serde_json::to_value(BrowseEnvelope::new(
        identity.clone(),
        2,
        BrowseOperation::BrowseList {
            path: native_remote(&dir.join("secret")),
        },
    ))
    .unwrap();
    for op in [
        "Preview",
        "Refresh",
        "Watch",
        "Open",
        "TerminalInput",
        "UploadBegin",
        "RootSelect",
        "BrowseRead",
    ] {
        let mut frame = template.clone();
        frame["operation"]["op"] = serde_json::json!(op);
        let mut input = browse_frames(&identity, vec![BrowseOperation::BrowseOpen]);
        input.extend(raw_frame(&frame));
        let run = run_browse(&input);
        assert!(!run.status.success(), "{op}");
        assert!(run.replies_to(2).is_empty(), "{op}");
        run.assert_wrote_nothing();
    }
}

fn git(directory: &Path, args: &[&str]) {
    let status = Command::new("git")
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
            "init.defaultBranch=main",
        ])
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn tree_snapshot(path: &Path, into: &mut BTreeMap<std::path::PathBuf, Vec<u8>>) {
    for entry in fs::read_dir(path).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            tree_snapshot(&entry.path(), into);
        } else {
            let bytes = if kind.is_file() {
                fs::read(entry.path()).unwrap()
            } else {
                Vec::new()
            };
            into.insert(entry.path(), bytes);
        }
    }
}

#[test]
fn browse_git_reads_are_the_existing_read_only_set() {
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
        assert!(is_read_only_git_args(GitCommand::from(command).args()));
    }

    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repo = base.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    fs::write(repo.join("tracked.txt"), "one").unwrap();
    git(&repo, &["add", "tracked.txt"]);
    git(&repo, &["commit", "-q", "-m", "first subject"]);
    git(&repo, &["worktree", "add", "-q", "../linked", "-b", "side"]);
    fs::write(repo.join("tracked.txt"), "two").unwrap();
    fs::write(repo.join("untracked.txt"), "new").unwrap();
    let mut before = BTreeMap::new();
    tree_snapshot(&base, &mut before);

    let identity = browse_grant();
    let repo_path = native_remote(&repo);
    let commands = [
        GitRead::ShowToplevel,
        GitRead::Branch,
        GitRead::GitDir,
        GitRead::CommonDir,
        GitRead::WorktreeList,
        GitRead::CommitId,
        GitRead::CommitSubject,
        GitRead::Status,
    ];
    let mut operations = vec![BrowseOperation::BrowseOpen];
    for command in commands {
        operations.push(BrowseOperation::BrowseGitRead {
            path: repo_path.clone(),
            command,
        });
    }
    operations.push(BrowseOperation::BrowseGitRead {
        path: native_remote(&base.join("linked")),
        command: GitRead::Branch,
    });
    operations.push(BrowseOperation::BrowseClose);
    let run = run_browse(&browse_frames(&identity, operations));
    assert!(run.status.success());

    let output = |request_id: u64, path: &RemotePath, command: GitRead| {
        let mut progress = BrowseReplyProgress::new(BrowseEnvelope::new(
            identity.clone(),
            request_id,
            BrowseOperation::BrowseGitRead {
                path: path.clone(),
                command,
            },
        ))
        .unwrap();
        let mut bytes = Vec::new();
        for reply in run.replies.iter().filter(|r| r.request_id == request_id) {
            progress.accept(reply).unwrap();
            match &reply.operation {
                BrowseOperation::BrowseGitResult { data, .. } => {
                    bytes.extend_from_slice(data.as_bytes())
                }
                _ => panic!("{command:?} failed"),
            }
        }
        progress.finish().unwrap();
        String::from_utf8(bytes).unwrap()
    };
    assert_eq!(
        output(2, &repo_path, GitRead::ShowToplevel).trim(),
        repo.to_str().unwrap()
    );
    assert_eq!(output(3, &repo_path, GitRead::Branch).trim(), "main");
    assert!(output(6, &repo_path, GitRead::WorktreeList).contains("linked"));
    let commit = output(7, &repo_path, GitRead::CommitId);
    assert!(!commit.trim().is_empty() && commit.trim().bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(
        output(8, &repo_path, GitRead::CommitSubject).trim(),
        "first subject"
    );
    let status = output(9, &repo_path, GitRead::Status);
    assert!(status.contains(" M tracked.txt"));
    assert!(status.contains("?? untracked.txt"));
    assert_eq!(
        output(10, &native_remote(&base.join("linked")), GitRead::Branch).trim(),
        "side"
    );

    // No byte of the repository, its metadata or the linked worktree changed.
    let mut after = BTreeMap::new();
    tree_snapshot(&base, &mut after);
    assert_eq!(before, after, "a browse Git read wrote to the repository");
    run.assert_wrote_nothing();

    // Anything outside the closed read set is not representable.
    let template = serde_json::to_value(BrowseEnvelope::new(
        identity.clone(),
        2,
        BrowseOperation::BrowseGitRead {
            path: repo_path,
            command: GitRead::Status,
        },
    ))
    .unwrap();
    for command in [
        serde_json::json!("Checkout"),
        serde_json::json!("Fetch"),
        serde_json::json!(["status", "--porcelain"]),
        serde_json::json!({"Status": {"args": ["gc"]}}),
    ] {
        let mut frame = template.clone();
        frame["operation"]["data"]["command"] = command.clone();
        let mut input = browse_frames(&identity, vec![BrowseOperation::BrowseOpen]);
        input.extend(raw_frame(&frame));
        let run = run_browse(&input);
        assert!(!run.status.success(), "{command}");
        assert!(run.replies_to(2).is_empty(), "{command}");
    }
}

#[test]
fn browse_grant_ends_on_close_and_never_crosses_grants() {
    let temp = tempfile::tempdir().unwrap();
    let base = native_remote(&fs::canonicalize(temp.path()).unwrap());
    let identity = browse_grant();
    let list = || BrowseOperation::BrowseList { path: base.clone() };

    // Close ends the grant: later requests get no answer.
    let run = run_browse(&browse_frames(
        &identity,
        vec![
            BrowseOperation::BrowseOpen,
            list(),
            BrowseOperation::BrowseClose,
            list(),
        ],
    ));
    assert!(run.status.success());
    assert!(!run.replies_to(2).is_empty());
    assert_eq!(run.replies_to(3), [&BrowseOperation::BrowseClosed]);
    assert!(run.replies_to(4).is_empty());
    run.assert_wrote_nothing();

    // The transport closing ends the grant too.
    let run = run_browse(&browse_frames(&identity, vec![BrowseOperation::BrowseOpen]));
    assert!(run.status.success());
    assert_eq!(run.replies.len(), 1);
    run.assert_wrote_nothing();

    // A second open under the live grant is refused without ending it.
    let run = run_browse(&browse_frames(
        &identity,
        vec![
            BrowseOperation::BrowseOpen,
            BrowseOperation::BrowseOpen,
            list(),
            BrowseOperation::BrowseClose,
        ],
    ));
    assert!(run.status.success());
    assert_eq!(
        run.replies_to(2),
        [&BrowseOperation::Error {
            code: ErrorCode::InvalidRequest
        }]
    );
    assert!(!run.replies_to(3).is_empty());

    // A frame under another grant, authority or epoch ends the grant
    // unanswered, and nothing after it is served.
    let mut foreign_grant = identity.clone();
    foreign_grant.grant = BrowseGrant::random().unwrap();
    let mut foreign_authority = identity.clone();
    foreign_authority.authority = AuthorityId([6; 16]);
    let mut stale_epoch = identity.clone();
    stale_epoch.epoch = 2;
    for foreign in [foreign_grant, foreign_authority, stale_epoch] {
        let mut input = browse_frames(&identity, vec![BrowseOperation::BrowseOpen]);
        input.extend(encode_browse(&BrowseEnvelope::new(foreign, 2, list())).unwrap());
        input.extend(encode_browse(&BrowseEnvelope::new(identity.clone(), 3, list())).unwrap());
        let run = run_browse(&input);
        assert!(!run.status.success());
        assert_eq!(run.replies.len(), 1, "only the open is answered");
        run.assert_wrote_nothing();
    }

    // A tab frame cannot address the browse grant.
    let tab = Identity {
        authority: identity.authority,
        tab: TabCapability::random().unwrap(),
        epoch: 1,
        generation: 1,
    };
    let mut input = browse_frames(&identity, vec![BrowseOperation::BrowseOpen]);
    input.extend(
        encode(&WireEnvelope::new(
            tab,
            2,
            Operation::List { path: base.clone() },
        ))
        .unwrap(),
    );
    let run = run_browse(&input);
    assert!(!run.status.success());
    assert_eq!(run.replies.len(), 1);
    run.assert_wrote_nothing();

    // A browse grant is opened explicitly first; no other verb opens one.
    for first in [list(), BrowseOperation::BrowseClose] {
        let run = run_browse(&browse_frames(&identity, vec![first]));
        assert!(!run.status.success());
        assert!(run.replies.is_empty());
        run.assert_wrote_nothing();
    }
}

#[test]
fn browse_open_reports_the_helper_users_home_only_when_it_is_a_readable_directory() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let real_home = base.join("real-home");
    fs::create_dir(&real_home).unwrap();
    symlink(&real_home, base.join("linked-home")).unwrap();
    fs::write(base.join("file-home"), "not a directory").unwrap();
    let locked_home = base.join("locked-home");
    fs::create_dir(&locked_home).unwrap();
    fs::set_permissions(&locked_home, fs::Permissions::from_mode(0o000)).unwrap();
    let root_bypasses_modes = fs::read_dir(&locked_home).is_ok();

    let identity = browse_grant();
    let open = |home_env| {
        let run = run_browse_with_home(
            &browse_frames(
                &identity,
                vec![BrowseOperation::BrowseOpen, BrowseOperation::BrowseClose],
            ),
            home_env,
        );
        assert!(run.status.success());
        assert_eq!(run.replies_to(2), [&BrowseOperation::BrowseClosed]);
        match run.replies_to(1).as_slice() {
            [BrowseOperation::BrowseOpened { home }] => home.clone(),
            _ => panic!("the open was not answered"),
        }
    };
    let canonical = native_remote(&real_home);
    let (linked_home, file_home, missing_home) = (
        base.join("linked-home"),
        base.join("file-home"),
        base.join("missing-home"),
    );
    assert_eq!(open(HomeEnv::Set(&real_home)), Some(canonical.clone()));
    assert_eq!(
        open(HomeEnv::Set(&linked_home)),
        Some(canonical),
        "a symlinked home is reported by its canonical server path"
    );
    assert_eq!(open(HomeEnv::Set(&file_home)), None);
    assert_eq!(open(HomeEnv::Set(&missing_home)), None);
    assert_eq!(open(HomeEnv::Set(Path::new("relative/home"))), None);
    assert_eq!(open(HomeEnv::Unset), None);
    let locked = open(HomeEnv::Set(&locked_home));
    fs::set_permissions(&locked_home, fs::Permissions::from_mode(0o755)).unwrap();
    if root_bypasses_modes {
        eprintln!("skipping unreadable-home assertion when running as root");
    } else {
        assert_eq!(locked, None);
    }
    // Resolving the home reads nothing and writes nothing into it.
    assert_eq!(fs::read_dir(&real_home).unwrap().count(), 0);
}

#[test]
fn browse_git_reads_never_run_repository_configured_commands_or_inherit_git_env() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repo = base.join("repo");
    let other = base.join("other");
    for directory in [&repo, &other] {
        fs::create_dir(directory).unwrap();
        git(directory, &["init", "-q"]);
        fs::write(directory.join("tracked.txt"), "one").unwrap();
        git(directory, &["add", "tracked.txt"]);
        git(directory, &["commit", "-q", "-m", "first"]);
    }
    let marker = base.join("marker");
    let script = base.join("hook.sh");
    fs::write(
        &script,
        format!("#!/bin/sh\necho ran >> '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    git(
        &repo,
        &["config", "core.fsmonitor", script.to_str().unwrap()],
    );
    git(
        &repo,
        &["config", "filter.evil.clean", script.to_str().unwrap()],
    );
    git(&repo, &["config", "filter.evil.required", "true"]);
    fs::write(repo.join(".git/info/attributes"), "* filter=evil\n").unwrap();
    fs::write(repo.join("tracked.txt"), "two").unwrap();
    fs::write(other.join("other-only.txt"), "x").unwrap();

    let identity = browse_grant();
    let operations = vec![
        BrowseOperation::BrowseOpen,
        BrowseOperation::BrowseGitRead {
            path: native_remote(&repo),
            command: GitRead::Status,
        },
        BrowseOperation::BrowseGitRead {
            path: native_remote(&repo),
            command: GitRead::ShowToplevel,
        },
        BrowseOperation::BrowseClose,
    ];
    let other_git = other.join(".git");
    let parameters = std::ffi::OsString::from(format!("'core.fsmonitor'='{}'", script.display()));
    let run = run_browse_with_env(
        &browse_frames(&identity, operations),
        HomeEnv::Isolated,
        &[
            ("GIT_DIR", other_git.as_os_str()),
            ("GIT_WORK_TREE", other.as_os_str()),
            ("GIT_CONFIG_PARAMETERS", parameters.as_os_str()),
        ],
    );
    assert!(run.status.success());
    let text = |request_id: u64| -> String {
        let mut bytes = Vec::new();
        for reply in run.replies_to(request_id) {
            match reply {
                BrowseOperation::BrowseGitResult { data, .. } => {
                    bytes.extend_from_slice(data.as_bytes())
                }
                other => panic!("request {request_id}: {other:?}"),
            }
        }
        String::from_utf8(bytes).unwrap()
    };
    let status = text(2);
    assert!(status.contains(" M tracked.txt"), "{status:?}");
    assert!(!status.contains("other-only"), "inherited GIT_DIR was used");
    assert_eq!(text(3).trim(), repo.to_str().unwrap());
    assert!(!marker.exists(), "a repository-configured command ran");
}

#[test]
fn a_tab_listing_at_the_entry_cap_marks_only_its_final_frame_truncated() {
    let temp = tempfile::tempdir().unwrap();
    for index in 0..MAX_DIRECTORY_ENTRIES + 5 {
        fs::write(temp.path().join(format!("f{index:05}")), b"").unwrap();
    }
    let root = remote(&temp.path().canonicalize().unwrap()).unwrap();
    let service = Filesystem::new(&root, 1).unwrap();
    let frames = service.list(&root).unwrap();
    assert!(frames.len() > 1);
    // Helper side: `truncated` rides only on the final frame.
    for (index, frame) in frames.iter().enumerate() {
        let Operation::Listed {
            truncated, done, ..
        } = frame
        else {
            panic!("frame {index} is not a listing");
        };
        let last = index + 1 == frames.len();
        assert_eq!(*done, last, "frame {index}");
        assert_eq!(*truncated, last, "frame {index}");
    }
    // Client side: every frame passes the bounded progress check.
    let identity = Identity {
        authority: AuthorityId([7; 16]),
        tab: TabCapability::random().unwrap(),
        epoch: 1,
        generation: 1,
    };
    let request = WireEnvelope::new(identity.clone(), 9, Operation::List { path: root.clone() });
    let mut progress = ReplyProgress::new(request).unwrap();
    let mut listed = 0;
    for frame in frames {
        if let Operation::Listed { entries, .. } = &frame {
            listed += entries.len();
        }
        progress
            .accept(&WireEnvelope::new(identity.clone(), 9, frame))
            .unwrap();
    }
    assert_eq!(listed, MAX_DIRECTORY_ENTRIES);
    assert!(progress.is_truncated());
}

// ── Editing, media, file operations, recoverability, diff and branches (F2) ──

mod editing {
    use super::*;
    use made_remote::{
        filesystem::{native, PendingSave, Saves},
        git::{GitLimits, GitRunner},
        git_branch::BranchListRead,
        git_diff::DiffSide,
    };
    use std::{collections::BTreeMap, process::Command};

    fn temp_root() -> (tempfile::TempDir, std::path::PathBuf, RemotePath) {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let root = base.join("root");
        fs::create_dir(&root).unwrap();
        let wire = remote(&root).unwrap();
        (temp, base, wire)
    }

    fn at(root: &Path, relative: &str) -> RemotePath {
        remote(&root.join(relative)).unwrap()
    }

    /// What `DocumentOpen` answered: the text, the server's version, writability.
    fn open(service: &Filesystem, path: &RemotePath) -> (String, Option<FileVersionWire>, bool) {
        let frames = service.document(path).unwrap();
        let mut text = Vec::new();
        let (mut version, mut writable) = (None, false);
        for frame in &frames {
            frame.validate().unwrap();
            if let Operation::DocumentResult {
                version: v,
                writable: w,
                data,
                ..
            } = frame
            {
                text.extend_from_slice(data.as_bytes());
                (version, writable) = (*v, *w);
            }
        }
        (String::from_utf8(text).unwrap(), version, writable)
    }

    fn pending(path: &RemotePath, bytes: &[u8], expected: FileVersionWire) -> PendingSave {
        PendingSave {
            path: path.clone(),
            expected,
            overwrite: false,
            owner: None,
            total: bytes.len() as u64,
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn a_conditional_save_is_byte_exact_and_keeps_crlf_bom_and_permissions() {
        let (_temp, _base, root_wire) = temp_root();
        let root = native(&root_wire).unwrap();
        let file = root.join("doc.txt");
        let original: &[u8] = b"\xef\xbb\xbfone\r\ntwo\r\n";
        fs::write(&file, original).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        let service = Filesystem::new(&root_wire, 1).unwrap();
        let path = at(&root, "doc.txt");
        let (text, version, writable) = open(&service, &path);
        assert_eq!(
            text.as_bytes(),
            original,
            "the BOM and CRLF survive the read"
        );
        assert!(writable);
        let version = version.expect("a text document has a version");

        let edited: &[u8] = b"\xef\xbb\xbfone\r\nTWO\r\nthree";
        let SaveWire::Saved {
            version: saved,
            recreated,
        } = service.save(&pending(&path, edited, version))
        else {
            panic!("the unchanged file saves")
        };
        assert!(!recreated);
        assert_eq!(
            fs::read(&file).unwrap(),
            edited,
            "byte exact, no normalization"
        );
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(saved.size, edited.len() as u64);
        // The returned version is the next save's basis.
        let SaveWire::Saved { .. } = service.save(&pending(&path, b"again", saved)) else {
            panic!("the saved version is the new basis")
        };
        assert_eq!(fs::read(&file).unwrap(), b"again");
        assert!(
            fs::read_dir(&root)
                .unwrap()
                .all(|entry| entry.unwrap().file_name() == "doc.txt"),
            "no temporary file is left behind"
        );
    }

    #[test]
    fn a_save_never_overwrites_a_file_the_server_changed_without_an_explicit_choice() {
        let (_temp, _base, root_wire) = temp_root();
        let root = native(&root_wire).unwrap();
        fs::write(root.join("doc.txt"), "mine\n").unwrap();
        let service = Filesystem::new(&root_wire, 1).unwrap();
        let path = at(&root, "doc.txt");
        let (_, version, _) = open(&service, &path);
        let version = version.unwrap();
        // A server process edits the file (same size, so only the content
        // comparison can notice).
        fs::write(root.join("doc.txt"), "them\n").unwrap();
        assert_eq!(
            service.save(&pending(&path, b"my edit\n", version)),
            SaveWire::Conflict {
                disk: DiskWire::Changed
            }
        );
        assert_eq!(fs::read(root.join("doc.txt")).unwrap(), b"them\n");
        // Only an explicit overwrite writes over it.
        let mut overwrite = pending(&path, b"my edit\n", version);
        overwrite.overwrite = true;
        assert!(matches!(service.save(&overwrite), SaveWire::Saved { .. }));
        assert_eq!(fs::read(root.join("doc.txt")).unwrap(), b"my edit\n");
        // A file that was only touched is not a conflict.
        let (_, version, _) = open(&service, &path);
        let touched = fs::File::options()
            .write(true)
            .open(root.join("doc.txt"))
            .unwrap();
        touched
            .set_modified(std::time::SystemTime::now() + Duration::from_secs(60))
            .unwrap();
        assert!(matches!(
            service.save(&pending(&path, b"after touch\n", version.unwrap())),
            SaveWire::Saved { .. }
        ));
        // A deleted file is recreated when its folder exists.
        let (_, version, _) = open(&service, &path);
        fs::remove_file(root.join("doc.txt")).unwrap();
        assert!(matches!(
            service.save(&pending(&path, b"new", version.unwrap())),
            SaveWire::Saved {
                version: FileVersionWire { size: 3, .. },
                recreated: true
            }
        ));
        assert_eq!(fs::read(root.join("doc.txt")).unwrap(), b"new");
    }

    #[test]
    fn the_server_refuses_saves_outside_the_root_to_non_regular_files_and_past_the_cap() {
        let (_temp, base, root_wire) = temp_root();
        let root = native(&root_wire).unwrap();
        fs::create_dir(base.join("outside")).unwrap();
        fs::write(base.join("outside/secret"), "keep\n").unwrap();
        symlink(base.join("outside"), root.join("escape")).unwrap();
        symlink(base.join("outside/secret"), root.join("secret-link")).unwrap();
        fs::create_dir(root.join("folder")).unwrap();
        fs::write(root.join("ok.txt"), "x").unwrap();
        let service = Filesystem::new(&root_wire, 1).unwrap();
        let (_, version, _) = open(&service, &at(&root, "ok.txt"));
        let version = version.unwrap();
        let refused =
            |path: RemotePath, bytes: &[u8]| service.save(&pending(&path, bytes, version));
        // Through a link to a folder outside, and the link to a file outside.
        assert_eq!(
            refused(at(&root, "escape/new.txt"), b"bad"),
            SaveWire::Failed {
                reason: SaveFailure::OutsideRoot
            }
        );
        assert_eq!(
            refused(at(&root, "secret-link"), b"bad"),
            SaveWire::Failed {
                reason: SaveFailure::OutsideRoot
            }
        );
        assert_eq!(fs::read(base.join("outside/secret")).unwrap(), b"keep\n");
        assert!(!base.join("outside/new.txt").exists());
        // A folder is not a file, a path above the root is not inside it.
        assert_eq!(
            refused(at(&root, "folder"), b"bad"),
            SaveWire::Failed {
                reason: SaveFailure::NotRegular
            }
        );
        assert_eq!(
            refused(remote(&base.join("outside/secret")).unwrap(), b"bad"),
            SaveWire::Failed {
                reason: SaveFailure::OutsideRoot
            }
        );
        // A missing folder is not created.
        assert_eq!(
            refused(at(&root, "gone/new.txt"), b"bad"),
            SaveWire::Failed {
                reason: SaveFailure::FolderMissing
            }
        );
        // A read-only file is refused and untouched.
        fs::set_permissions(root.join("ok.txt"), fs::Permissions::from_mode(0o444)).unwrap();
        if fs::OpenOptions::new()
            .write(true)
            .open(root.join("ok.txt"))
            .is_err()
        {
            assert_eq!(
                refused(at(&root, "ok.txt"), b"bad"),
                SaveWire::Failed {
                    reason: SaveFailure::ReadOnly
                }
            );
            assert_eq!(fs::read(root.join("ok.txt")).unwrap(), b"x");
            assert!(
                !open(&service, &at(&root, "ok.txt")).2,
                "read-only is reported on open"
            );
        }
        // A save over the 2 MiB cap is refused before anything is written.
        fs::set_permissions(root.join("ok.txt"), fs::Permissions::from_mode(0o644)).unwrap();
        let big = vec![b'a'; MAX_SAVE_BYTES as usize + 1];
        assert_eq!(
            refused(at(&root, "ok.txt"), &big),
            SaveWire::Failed {
                reason: SaveFailure::TooLarge
            }
        );
        assert_eq!(fs::read(root.join("ok.txt")).unwrap(), b"x");
    }

    #[test]
    fn a_retained_document_saves_only_under_the_root_that_owned_it_dirty_or_clean() {
        let (_temp, base, old_wire) = temp_root();
        let old = native(&old_wire).unwrap();
        let new = base.join("new");
        fs::create_dir(&new).unwrap();
        fs::write(old.join("kept.txt"), "kept\n").unwrap();
        fs::write(new.join("kept.txt"), "NEW ROOT FILE\n").unwrap();
        fs::write(base.join("stranger.txt"), "stranger\n").unwrap();
        let mut service = Filesystem::new(&old_wire, 1).unwrap();
        let kept = at(&old, "kept.txt");
        let (_, version, _) = open(&service, &kept);
        let version = version.unwrap();
        // The automatic root change.
        let Operation::RootResult { generation, .. } = service
            .select(&remote(&fs::canonicalize(&new).unwrap()).unwrap())
            .unwrap()
        else {
            panic!("RootResult")
        };
        assert_eq!(generation, 2);
        let owner = OwningRoot {
            generation: 1,
            path: old_wire.clone(),
        };
        // The client keeps the document across the change: it declares the
        // root it came from, and only then does that root take saves.
        service.retain_root(&owner).unwrap();
        let with_owner = |path: &RemotePath, bytes: &[u8], owner: Option<OwningRoot>| {
            let mut save = pending(path, bytes, version);
            save.owner = owner;
            service.save(&save)
        };
        // Dirty save of the retained document: written under the old root.
        let SaveWire::Saved { version: saved, .. } =
            with_owner(&kept, b"dirty edit\n", Some(owner.clone()))
        else {
            panic!("the owning root accepts its document")
        };
        assert_eq!(fs::read(old.join("kept.txt")).unwrap(), b"dirty edit\n");
        assert_eq!(fs::read(new.join("kept.txt")).unwrap(), b"NEW ROOT FILE\n");
        // A later (clean) save of the same retained document, again confined.
        let mut clean = pending(&kept, b"clean resave\n", saved);
        clean.owner = Some(owner.clone());
        assert!(matches!(service.save(&clean), SaveWire::Saved { .. }));
        assert_eq!(fs::read(old.join("kept.txt")).unwrap(), b"clean resave\n");
        // Without the owner the old path is outside the current root.
        assert_eq!(
            with_owner(&kept, b"bad", None),
            SaveWire::Failed {
                reason: SaveFailure::OutsideRoot
            }
        );
        // The owning root does not reach beside it or into the new root.
        assert_eq!(
            with_owner(
                &remote(&base.join("stranger.txt")).unwrap(),
                b"bad",
                Some(owner.clone())
            ),
            SaveWire::Failed {
                reason: SaveFailure::OutsideRoot
            }
        );
        assert_eq!(
            with_owner(&at(&new, "kept.txt"), b"bad", Some(owner.clone())),
            SaveWire::Failed {
                reason: SaveFailure::OutsideRoot
            }
        );
        // A root this tab never held is refused, and so is a wrong generation.
        for forged in [
            OwningRoot {
                generation: 1,
                path: remote(&base).unwrap(),
            },
            OwningRoot {
                generation: 7,
                path: old_wire.clone(),
            },
            OwningRoot {
                generation: 2,
                path: old_wire.clone(),
            },
        ] {
            assert_eq!(
                with_owner(&at(&base, "stranger.txt"), b"bad", Some(forged)),
                SaveWire::Failed {
                    reason: SaveFailure::Unauthorized
                }
            );
        }
        assert_eq!(fs::read(base.join("stranger.txt")).unwrap(), b"stranger\n");
    }

    fn roots(base: &Path, count: usize) -> Vec<RemotePath> {
        (0..count)
            .map(|n| {
                let dir = base.join(format!("root-{n}"));
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join("f.txt"), format!("root {n}\n")).unwrap();
                remote(&fs::canonicalize(dir).unwrap()).unwrap()
            })
            .collect()
    }

    #[test]
    fn a_root_declared_before_the_change_stays_pinned_and_declaring_it_again_is_harmless() {
        let (_temp, base, old_wire) = temp_root();
        let old = native(&old_wire).unwrap();
        fs::write(old.join("kept.txt"), "kept\n").unwrap();
        let mut service = Filesystem::new(&old_wire, 1).unwrap();
        let kept = at(&old, "kept.txt");
        let version = open(&service, &kept).1.unwrap();
        let owner = OwningRoot {
            generation: 1,
            path: old_wire.clone(),
        };
        // Declared while it is the current root, then left twice (A, B, C).
        service.retain_root(&owner).unwrap();
        let others = roots(&base, 2);
        service.select(&others[0]).unwrap();
        service.select(&others[1]).unwrap();
        // The client may repeat the declaration; it is already held.
        assert_eq!(service.retain_root(&owner), Ok(()));
        let mut save = pending(&kept, b"after two changes\n", version);
        save.owner = Some(owner);
        assert!(matches!(service.save(&save), SaveWire::Saved { .. }));
    }

    #[test]
    fn a_pinned_owning_root_survives_twenty_root_changes_and_nothing_else_is_kept() {
        let (_temp, base, old_wire) = temp_root();
        let old = native(&old_wire).unwrap();
        fs::write(old.join("kept.txt"), "kept\n").unwrap();
        let mut service = Filesystem::new(&old_wire, 1).unwrap();
        let kept = at(&old, "kept.txt");
        let version = open(&service, &kept).1.unwrap();
        let others = roots(&base, 21);
        service.select(&others[0]).unwrap();
        let owner = OwningRoot {
            generation: 1,
            path: old_wire.clone(),
        };
        service.retain_root(&owner).unwrap();
        for next in &others[1..] {
            service.select(next).unwrap();
        }
        assert_eq!(service.generation(), 22);
        let mut save = pending(&kept, b"after twenty changes\n", version);
        save.owner = Some(owner.clone());
        assert!(matches!(service.save(&save), SaveWire::Saved { .. }));
        assert_eq!(
            fs::read(old.join("kept.txt")).unwrap(),
            b"after twenty changes\n"
        );
        // A root the tab left without pinning it takes no save, however
        // recently it was left.
        let first_other = native(&others[0]).unwrap();
        let mut save = pending(&at(&first_other, "f.txt"), b"bad\n", version);
        save.owner = Some(OwningRoot {
            generation: 2,
            path: others[0].clone(),
        });
        assert_eq!(
            service.save(&save),
            SaveWire::Failed {
                reason: SaveFailure::Unauthorized
            }
        );
        let last = native(&others[19]).unwrap();
        let mut save = pending(&at(&last, "f.txt"), b"bad\n", version);
        save.owner = Some(OwningRoot {
            generation: 21,
            path: others[19].clone(),
        });
        assert_eq!(
            service.save(&save),
            SaveWire::Failed {
                reason: SaveFailure::Unauthorized
            }
        );
        assert_eq!(fs::read(last.join("f.txt")).unwrap(), b"root 19\n");
    }

    #[test]
    fn only_the_root_just_left_or_the_current_one_can_be_pinned_and_one_pin_at_a_time() {
        let (_temp, base, old_wire) = temp_root();
        let others = roots(&base, 3);
        let mut service = Filesystem::new(&old_wire, 1).unwrap();
        service.select(&others[0]).unwrap();
        service.select(&others[1]).unwrap();
        // The first root is two changes back: it can no longer be pinned.
        assert_eq!(
            service.retain_root(&OwningRoot {
                generation: 1,
                path: old_wire.clone()
            }),
            Err(ErrorCode::Unauthorized)
        );
        // A path that was never a root, and a wrong generation, neither.
        for forged in [
            OwningRoot {
                generation: 2,
                path: remote(&base).unwrap(),
            },
            OwningRoot {
                generation: 9,
                path: others[0].clone(),
            },
        ] {
            assert_eq!(service.retain_root(&forged), Err(ErrorCode::Unauthorized));
        }
        // The root just left pins; pinning another replaces it.
        service
            .retain_root(&OwningRoot {
                generation: 2,
                path: others[0].clone(),
            })
            .unwrap();
        service.select(&others[2]).unwrap();
        service
            .retain_root(&OwningRoot {
                generation: 3,
                path: others[1].clone(),
            })
            .unwrap();
        let probe = |service: &Filesystem, root: &RemotePath, generation: u64| {
            let dir = native(root).unwrap();
            let mut save = pending(
                &at(&dir, "f.txt"),
                b"x\n",
                FileVersionWire::from_version(&made_explorer::save::FileVersion::of_contents(
                    format!("root {}\n", root_index(root)).as_bytes(),
                    None,
                )),
            );
            save.owner = Some(OwningRoot {
                generation,
                path: root.clone(),
            });
            service.save(&save)
        };
        assert_eq!(
            probe(&service, &others[0], 2),
            SaveWire::Failed {
                reason: SaveFailure::Unauthorized
            },
            "replaced by the newer pin"
        );
        assert!(matches!(
            probe(&service, &others[1], 3),
            SaveWire::Saved { .. }
        ));
    }

    fn root_index(root: &RemotePath) -> usize {
        let text = String::from_utf8_lossy(root.as_bytes()).into_owned();
        text.rsplit('-').next().unwrap().parse().unwrap()
    }

    #[test]
    fn releasing_the_pin_drops_the_root() {
        let (_temp, base, old_wire) = temp_root();
        let old = native(&old_wire).unwrap();
        fs::write(old.join("kept.txt"), "kept\n").unwrap();
        let mut service = Filesystem::new(&old_wire, 1).unwrap();
        let kept = at(&old, "kept.txt");
        let version = open(&service, &kept).1.unwrap();
        service.select(&roots(&base, 1)[0]).unwrap();
        let owner = OwningRoot {
            generation: 1,
            path: old_wire.clone(),
        };
        service.retain_root(&owner).unwrap();
        service.release_root();
        let mut save = pending(&kept, b"late\n", version);
        save.owner = Some(owner);
        assert_eq!(
            service.save(&save),
            SaveWire::Failed {
                reason: SaveFailure::Unauthorized
            }
        );
        assert_eq!(fs::read(old.join("kept.txt")).unwrap(), b"kept\n");
    }

    #[test]
    fn chunked_saves_complete_only_in_order_and_are_dropped_on_abort() {
        let mut saves = Saves::default();
        let path = remote(Path::new("/root/a.txt")).unwrap();
        let begin = |total| PendingSave {
            path: path.clone(),
            expected: FileVersionWireTest::zero(),
            overwrite: false,
            owner: None,
            total,
            bytes: Vec::new(),
        };
        saves.begin(1, begin(6)).unwrap();
        saves
            .chunk(1, 0, &Chunk::new(b"abc".to_vec()).unwrap())
            .unwrap();
        // A gap, a repeat or an overrun poisons the save: it is gone.
        assert!(saves
            .chunk(1, 4, &Chunk::new(b"d".to_vec()).unwrap())
            .is_err());
        assert!(saves.commit(1).is_err());
        saves.begin(2, begin(6)).unwrap();
        saves
            .chunk(2, 0, &Chunk::new(b"abc".to_vec()).unwrap())
            .unwrap();
        assert!(
            saves.commit(2).is_err(),
            "an incomplete save does not commit"
        );
        saves.begin(3, begin(3)).unwrap();
        saves
            .chunk(3, 0, &Chunk::new(b"abc".to_vec()).unwrap())
            .unwrap();
        saves.abort_all();
        assert!(saves.is_empty());
        assert!(saves.commit(3).is_err(), "nothing completes after an abort");
        // At most two saves in flight, and none over the cap.
        saves.begin(4, begin(1)).unwrap();
        saves.begin(5, begin(1)).unwrap();
        assert!(saves.begin(6, begin(1)).is_err());
        assert!(saves.begin(4, begin(1)).is_err());
        assert!(saves.begin(9, begin(MAX_SAVE_BYTES + 1)).is_err());
    }

    struct FileVersionWireTest;
    impl FileVersionWireTest {
        fn zero() -> FileVersionWire {
            FileVersionWire {
                size: 0,
                modified: None,
                hash: 0,
            }
        }
    }

    #[test]
    fn documents_report_binary_invalid_oversized_special_and_missing_files_as_before() {
        let (_temp, base, root_wire) = temp_root();
        let root = native(&root_wire).unwrap();
        fs::write(root.join("bin"), b"a\0b").unwrap();
        fs::write(root.join("bad"), b"\xff\xfe").unwrap();
        fs::write(root.join("big"), vec![b'a'; MAX_PREVIEW_BYTES as usize + 1]).unwrap();
        fs::create_dir(root.join("dir")).unwrap();
        fs::write(base.join("secret"), "no").unwrap();
        symlink(base.join("secret"), root.join("link")).unwrap();
        let service = Filesystem::new(&root_wire, 1).unwrap();
        for (name, expected) in [
            ("bin", PreviewKind::Binary),
            ("bad", PreviewKind::InvalidUtf8),
            ("big", PreviewKind::TooLarge),
            ("dir", PreviewKind::NotRegular),
            ("missing", PreviewKind::Missing),
        ] {
            let frames = service.document(&at(&root, name)).unwrap();
            assert_eq!(frames.len(), 1, "{name}");
            let Operation::DocumentResult {
                kind,
                version,
                writable,
                data,
                ..
            } = &frames[0]
            else {
                panic!("DocumentResult")
            };
            assert_eq!(*kind, expected, "{name}");
            assert!(version.is_none() && !*writable && data.as_bytes().is_empty());
            frames[0].validate().unwrap();
        }
        assert_eq!(
            service.document(&at(&root, "link")),
            Err(ErrorCode::Unauthorized)
        );
        assert!(open(&service, &at(&root, "bin")).1.is_none());
    }

    fn png_bytes(len: usize) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.resize(len, 7);
        bytes
    }

    fn media(service: &Filesystem, path: &RemotePath) -> (MediaState, u64, Vec<u8>) {
        let frames = service.media(path).unwrap();
        let mut bytes = Vec::new();
        let mut summary = (MediaState::NotMedia, 0);
        for (index, frame) in frames.iter().enumerate() {
            frame.validate().unwrap();
            let Operation::MediaResult {
                state,
                size,
                data,
                done,
                ..
            } = frame
            else {
                panic!("MediaResult")
            };
            bytes.extend_from_slice(data.as_bytes());
            summary = (*state, *size);
            assert_eq!(*done, index + 1 == frames.len());
        }
        (summary.0, summary.1, bytes)
    }

    #[test]
    fn media_reads_classify_and_cap_on_the_server_and_never_decode() {
        let (_temp, base, root_wire) = temp_root();
        let root = native(&root_wire).unwrap();
        let png = png_bytes(200_000);
        fs::write(root.join("pic.PNG"), &png).unwrap();
        fs::write(
            root.join("logo.svg"),
            "<svg xmlns='http://www.w3.org/2000/svg'/>",
        )
        .unwrap();
        fs::write(root.join("font.woff2"), b"wOF2....").unwrap();
        fs::write(root.join("empty.png"), b"").unwrap();
        fs::write(root.join("notes.txt"), "text").unwrap();
        // 20 MiB sparse file: only its size is ever read.
        let huge = fs::File::create(root.join("huge.png")).unwrap();
        huge.set_len(20 * 1024 * 1024).unwrap();
        // Exactly at the cap loads; one byte more does not.
        let at_cap = fs::File::create(root.join("cap.png")).unwrap();
        at_cap.set_len(MAX_MEDIA_BYTES).unwrap();
        let over = fs::File::create(root.join("over.png")).unwrap();
        over.set_len(MAX_MEDIA_BYTES + 1).unwrap();
        fs::create_dir(root.join("dir.png")).unwrap();
        fs::write(base.join("outside.png"), png_bytes(64)).unwrap();
        symlink(base.join("outside.png"), root.join("escape.png")).unwrap();
        let service = Filesystem::new(&root_wire, 1).unwrap();

        let (state, size, bytes) = media(&service, &at(&root, "pic.PNG"));
        assert_eq!((state, size), (MediaState::Loaded, png.len() as u64));
        assert_eq!(bytes, png, "bytes are read on the server and not changed");
        assert!(service.media(&at(&root, "pic.PNG")).unwrap().len() > 1);
        assert_eq!(
            media(&service, &at(&root, "logo.svg")).0,
            MediaState::Loaded
        );
        assert_eq!(
            media(&service, &at(&root, "font.woff2")).0,
            MediaState::Loaded
        );
        assert_eq!(
            media(&service, &at(&root, "empty.png")),
            (MediaState::Loaded, 0, vec![])
        );
        assert_eq!(
            media(&service, &at(&root, "notes.txt")).0,
            MediaState::NotMedia
        );
        assert_eq!(
            media(&service, &at(&root, "missing.png")).0,
            MediaState::Missing
        );
        assert_eq!(
            media(&service, &at(&root, "dir.png")).0,
            MediaState::NotRegular
        );
        let (state, size, bytes) = media(&service, &at(&root, "huge.png"));
        assert_eq!((state, size), (MediaState::TooLarge, 20 * 1024 * 1024));
        assert!(bytes.is_empty(), "nothing is transferred past the cap");
        let (state, _, bytes) = media(&service, &at(&root, "cap.png"));
        assert_eq!(state, MediaState::Loaded);
        assert_eq!(bytes.len() as u64, MAX_MEDIA_BYTES);
        assert_eq!(
            media(&service, &at(&root, "over.png")).0,
            MediaState::TooLarge
        );
        assert_eq!(
            service.media(&at(&root, "escape.png")),
            Err(ErrorCode::Unauthorized)
        );
        assert_eq!(
            service.media(&remote(&base.join("outside.png")).unwrap()),
            Err(ErrorCode::Unauthorized)
        );
    }

    fn created(reply: FileOpReply) -> (RemotePath, bool) {
        match reply {
            FileOpReply::Done {
                done: FileOpWire::Created { path, directory },
            } => (path, directory),
            other => panic!("expected a creation: {other:?}"),
        }
    }

    fn failed(reply: FileOpReply) -> FileFailure {
        match reply {
            FileOpReply::Failed { reason } => reason,
            other => panic!("expected a refusal: {other:?}"),
        }
    }

    #[test]
    fn replies_for_entries_under_an_in_root_symlinked_folder_name_the_requested_paths() {
        if crate::isolated_home::isolated("editing::replies_for_entries_under_an_in_root_symlinked_folder_name_the_requested_paths") {
            return;
        }
        let (_temp, _base, root_wire) = temp_root();
        let root = native(&root_wire).unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::create_dir(root.join("sub2")).unwrap();
        symlink(root.join("sub"), root.join("link")).unwrap();
        symlink(root.join("sub2"), root.join("link2")).unwrap();
        let service = Filesystem::new(&root_wire, 1).unwrap();
        let link = at(&root, "link");

        let (path, _) = created(service.create(&link, "new.txt", false));
        assert_eq!(path, at(&root, "link/new.txt"));
        assert!(root.join("sub/new.txt").is_file());
        let FileOpReply::Done {
            done: FileOpWire::Moved { from, to, .. },
        } = service.rename(&at(&root, "link/new.txt"), "renamed.txt")
        else {
            panic!("a rename")
        };
        assert_eq!(from, at(&root, "link/new.txt"));
        assert_eq!(to, at(&root, "link/renamed.txt"));
        let FileOpReply::Done {
            done: FileOpWire::Moved { from, to, .. },
        } = service.move_entry(&at(&root, "link/renamed.txt"), &at(&root, "link2"))
        else {
            panic!("a move")
        };
        assert_eq!(from, at(&root, "link/renamed.txt"));
        assert_eq!(to, at(&root, "link2/renamed.txt"));
        assert!(root.join("sub2/renamed.txt").is_file());
        let DeleteWire::Removed { path, .. } =
            service.delete_permanent(&unrecoverable(), &at(&root, "link2/renamed.txt"), false)
        else {
            panic!("a delete")
        };
        assert_eq!(path, at(&root, "link2/renamed.txt"));
        assert!(!root.join("sub2/renamed.txt").exists());
    }

    #[test]
    fn create_rename_and_move_run_on_the_server_through_the_shared_guarded_operations() {
        let (_temp, base, root_wire) = temp_root();
        let root = native(&root_wire).unwrap();
        fs::create_dir(root.join("dir")).unwrap();
        fs::write(root.join("taken.txt"), "t").unwrap();
        fs::write(root.join("a.txt"), "a").unwrap();
        fs::create_dir(base.join("outside")).unwrap();
        symlink(base.join("outside"), root.join("linked")).unwrap();
        let service = Filesystem::new(&root_wire, 1).unwrap();

        let (path, directory) = created(service.create(&root_wire, "new.txt", false));
        assert_eq!((path, directory), (at(&root, "new.txt"), false));
        assert!(root.join("new.txt").is_file());
        let (_, directory) = created(service.create(&at(&root, "dir"), "sub", true));
        assert!(directory && root.join("dir/sub").is_dir());
        // Collisions, including by case, invalid names and escapes.
        assert_eq!(
            failed(service.create(&root_wire, "taken.txt", false)),
            FileFailure::NameTaken
        );
        // Whatever the filesystem's case rules, a name differing only by case
        // either collides or is a distinct name: never an overwrite.
        match service.create(&root_wire, "TAKEN.TXT", false) {
            FileOpReply::Failed { reason } => assert_eq!(reason, FileFailure::NameTaken),
            FileOpReply::Done { .. } => assert_eq!(fs::read(root.join("taken.txt")).unwrap(), b"t"),
        }
        for name in ["", "..", ".", "a/b", "../escape", "nul\0name"] {
            assert_eq!(
                failed(service.create(&root_wire, name, false)),
                FileFailure::InvalidName,
                "{name:?}"
            );
        }
        assert_eq!(
            failed(service.create(&at(&root, "linked"), "evil.txt", false)),
            FileFailure::OutsideRoot
        );
        assert_eq!(
            failed(service.create(&remote(&base).unwrap(), "evil.txt", false)),
            FileFailure::OutsideRoot
        );
        assert!(!base.join("outside/evil.txt").exists() && !base.join("evil.txt").exists());
        // Rename: new name, same name is no change, taken name refused.
        assert!(matches!(
            service.rename(&at(&root, "a.txt"), "b.txt"),
            FileOpReply::Done {
                done: FileOpWire::Moved {
                    directory: false,
                    ..
                }
            }
        ));
        assert!(root.join("b.txt").is_file() && !root.join("a.txt").exists());
        assert_eq!(
            service.rename(&at(&root, "b.txt"), "b.txt"),
            FileOpReply::Done {
                done: FileOpWire::NoChange
            }
        );
        assert_eq!(
            failed(service.rename(&at(&root, "b.txt"), "taken.txt")),
            FileFailure::NameTaken
        );
        assert_eq!(
            failed(service.rename(&at(&root, "b.txt"), "x/y")),
            FileFailure::InvalidName
        );
        assert_eq!(
            failed(service.rename(&root_wire, "other")),
            FileFailure::RootNotOperable
        );
        assert_eq!(
            failed(service.rename(&at(&root, "gone"), "other")),
            FileFailure::SourceMissing
        );
        // Move into a folder, into itself, into the symlink to outside, onto a file.
        assert!(matches!(
            service.move_entry(&at(&root, "b.txt"), &at(&root, "dir")),
            FileOpReply::Done {
                done: FileOpWire::Moved { .. }
            }
        ));
        assert!(root.join("dir/b.txt").is_file());
        assert_eq!(
            failed(service.move_entry(&at(&root, "dir"), &at(&root, "dir/sub"))),
            FileFailure::MoveIntoSelf
        );
        assert_eq!(
            failed(service.move_entry(&at(&root, "dir/b.txt"), &at(&root, "linked"))),
            FileFailure::OutsideRoot
        );
        assert!(!base.join("outside/b.txt").exists());
        assert_eq!(
            failed(service.move_entry(&at(&root, "dir/b.txt"), &at(&root, "taken.txt"))),
            FileFailure::NotAFolder
        );
        assert_eq!(
            failed(service.move_entry(&root_wire, &at(&root, "dir"))),
            FileFailure::RootNotOperable
        );
    }

    #[test]
    fn names_that_are_not_utf8_are_handled_as_bytes_with_no_host_path_conversion() {
        let (_temp, _base, root_wire) = temp_root();
        let root = native(&root_wire).unwrap();
        let raw: OsString = OsString::from_vec(b"raw-\xff.txt".to_vec());
        if fs::write(root.join(&raw), "x").is_err() {
            // The filesystem (APFS) cannot hold a name that is not UTF-8.
            return;
        }
        fs::create_dir(root.join("dir")).unwrap();
        let service = Filesystem::new(&root_wire, 1).unwrap();
        let path = remote(&root.join(&raw)).unwrap();
        assert!(path.to_utf8().is_err());
        assert!(matches!(
            service.move_entry(&path, &at(&root, "dir")),
            FileOpReply::Done {
                done: FileOpWire::Moved { .. }
            }
        ));
        assert!(root.join("dir").join(&raw).is_file());
        assert!(matches!(
            service.rename(&remote(&root.join("dir").join(&raw)).unwrap(), "plain.txt"),
            FileOpReply::Done { .. }
        ));
    }

    fn unrecoverable() -> GitRunner {
        GitRunner::with_limits("git", GitLimits::BOUNDED)
    }

    #[test]
    fn a_permanent_delete_removes_symlinks_as_links_and_never_follows_them() {
        if crate::isolated_home::isolated(
            "editing::a_permanent_delete_removes_symlinks_as_links_and_never_follows_them",
        ) {
            return;
        }
        let (_temp, base, root_wire) = temp_root();
        let root = native(&root_wire).unwrap();
        let outside = base.join("outside");
        fs::create_dir_all(outside.join("deep")).unwrap();
        fs::write(outside.join("keep.txt"), "keep").unwrap();
        fs::write(outside.join("deep/keep2.txt"), "keep2").unwrap();
        fs::create_dir_all(root.join("folder/inner")).unwrap();
        fs::write(root.join("folder/file.txt"), "f").unwrap();
        fs::write(root.join("folder/inner/g.txt"), "g").unwrap();
        symlink(&outside, root.join("folder/outside-link")).unwrap();
        symlink(outside.join("keep.txt"), root.join("folder/file-link")).unwrap();
        symlink("missing-target", root.join("folder/dangling")).unwrap();
        let service = Filesystem::new(&root_wire, 1).unwrap();
        let DeleteWire::Removed { path, removed } =
            service.delete_permanent(&unrecoverable(), &at(&root, "folder"), false)
        else {
            panic!("the folder is removed")
        };
        assert_eq!(path, at(&root, "folder"));
        // The folder, two files, one subfolder and three links.
        assert_eq!(removed, 7);
        assert!(!root.join("folder").exists());
        assert!(outside.join("keep.txt").exists() && outside.join("deep/keep2.txt").exists());
        // The root, an escape and a missing entry are refused with nothing removed.
        assert_eq!(
            service.delete_permanent(&unrecoverable(), &root_wire, false),
            DeleteWire::Refused {
                reason: FileFailure::RootNotOperable
            }
        );
        symlink(&outside, root.join("direct-link")).unwrap();
        assert!(matches!(
            service.delete_permanent(&unrecoverable(), &at(&root, "direct-link"), false),
            DeleteWire::Removed { removed: 1, .. }
        ));
        assert!(
            outside.join("keep.txt").exists(),
            "the link went, not its target"
        );
        assert_eq!(
            service.delete_permanent(&unrecoverable(), &remote(&outside).unwrap(), false),
            DeleteWire::Refused {
                reason: FileFailure::OutsideRoot
            }
        );
        assert_eq!(
            service.delete_permanent(&unrecoverable(), &at(&root, "missing"), false),
            DeleteWire::Refused {
                reason: FileFailure::SourceMissing
            }
        );
    }

    #[test]
    fn an_untracked_file_is_removed_alone_whatever_took_its_place() {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let root = base.join("root");
        let outside = base.join("outside");
        fs::create_dir_all(root.join("folder/inner")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(root.join("folder/file"), "f").unwrap();
        fs::write(root.join("folder/inner/kept"), "kept").unwrap();
        fs::write(outside.join("kept"), "kept").unwrap();
        symlink(&outside, root.join("way")).unwrap();
        symlink(root.join("folder/inner"), root.join("within")).unwrap();
        symlink(outside.join("kept"), root.join("link")).unwrap();
        let service = Filesystem::new(&remote(&root).unwrap(), 1).unwrap();
        assert_eq!(service.delete_untracked(&root.join("folder/file")), Ok(()));
        assert!(!root.join("folder/file").exists());
        // A folder is never descended into, also when it is empty.
        assert!(service.delete_untracked(&root.join("folder")).is_err());
        fs::create_dir(root.join("empty")).unwrap();
        assert!(service.delete_untracked(&root.join("empty")).is_err());
        assert!(root.join("empty").is_dir());
        assert!(service.delete_untracked(&root).is_err());
        assert_eq!(
            fs::read_to_string(root.join("folder/inner/kept")).unwrap(),
            "kept"
        );
        // Nothing is reached through a link, and nothing outside the root.
        for path in [
            root.join("way/kept"),
            root.join("within/kept"),
            outside.join("kept"),
            root.join("folder/../../outside/kept"),
        ] {
            assert_eq!(
                service.delete_untracked(&path),
                Err(FileFailure::OutsideRoot),
                "{path:?}"
            );
        }
        assert_eq!(service.delete_untracked(&root.join("link")), Ok(()));
        assert!(outside.join("kept").exists(), "a link is the link");
        assert_eq!(
            service.delete_untracked(&root.join("gone")),
            Err(FileFailure::SourceMissing)
        );
        assert_eq!(
            service.delete_untracked(&root.join("gone/below")),
            Err(FileFailure::SourceMissing)
        );
    }

    #[test]
    fn a_deletion_that_fails_partway_reports_that_part_of_the_entry_remains() {
        if crate::isolated_home::isolated(
            "editing::a_deletion_that_fails_partway_reports_that_part_of_the_entry_remains",
        ) {
            return;
        }
        let (_temp, _base, root_wire) = temp_root();
        let root = native(&root_wire).unwrap();
        fs::create_dir_all(root.join("tree/locked")).unwrap();
        fs::write(root.join("tree/a.txt"), "a").unwrap();
        fs::write(root.join("tree/locked/b.txt"), "b").unwrap();
        fs::write(root.join("tree/locked/probe"), "p").unwrap();
        fs::set_permissions(root.join("tree/locked"), fs::Permissions::from_mode(0o500)).unwrap();
        // Root may remove what the mode protects.
        let denied = fs::remove_file(root.join("tree/locked/probe"))
            .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied);
        let service = Filesystem::new(&root_wire, 1).unwrap();
        let outcome = service.delete_permanent(&unrecoverable(), &at(&root, "tree"), false);
        if denied {
            fs::set_permissions(root.join("tree/locked"), fs::Permissions::from_mode(0o700))
                .unwrap();
            assert!(
                matches!(outcome, DeleteWire::Partial { removed, failures } if removed >= 1 && failures >= 1),
                "{outcome:?}"
            );
            assert!(root.join("tree").exists(), "part of the entry remains");
        } else {
            // The folder, its file, the locked folder and the file in it.
            assert!(
                matches!(outcome, DeleteWire::Removed { removed: 4, .. }),
                "{outcome:?}"
            );
            assert!(!root.join("tree").exists());
        }
    }

    // ── recoverability: hardened reads on the server, no git write ──

    fn git_in(directory: &Path, args: &[&str]) {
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
    }

    fn repository(base: &Path) -> std::path::PathBuf {
        let repository = base.join("repo");
        fs::create_dir_all(repository.join("tracked/sub")).unwrap();
        git_in(&repository, &["init", "-q", "-b", "main"]);
        for (name, content) in [
            ("tracked/a.txt", "a\n"),
            ("tracked/b.txt", "b\n"),
            ("tracked/sub/c.txt", "c\n"),
            ("top.txt", "top\n"),
            ("flagged-assume.txt", "assume\n"),
            ("flagged-skip.txt", "skip\n"),
            (".gitignore", "*.log\n"),
        ] {
            fs::write(repository.join(name), content).unwrap();
        }
        git_in(&repository, &["add", "-A"]);
        git_in(&repository, &["commit", "-q", "-m", "initial"]);
        repository
    }

    fn snapshot(path: &Path, into: &mut BTreeMap<std::path::PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                snapshot(&entry.path(), into);
            } else {
                into.insert(
                    entry.path(),
                    if kind.is_file() {
                        fs::read(entry.path()).unwrap()
                    } else {
                        Vec::new()
                    },
                );
            }
        }
    }

    #[test]
    fn recoverability_is_decided_on_the_server_by_hardened_reads_and_writes_nothing() {
        if crate::isolated_home::isolated(
            "editing::recoverability_is_decided_on_the_server_by_hardened_reads_and_writes_nothing",
        ) {
            return;
        }
        let (_temp, base, _) = temp_root();
        let repository = repository(&base);
        let wire = remote(&repository).unwrap();
        let service = Filesystem::new(&wire, 1).unwrap();
        fs::create_dir_all(repository.join("mixed")).unwrap();
        fs::write(repository.join("mixed/tracked.txt"), "t\n").unwrap();
        git_in(&repository, &["add", "mixed/tracked.txt"]);
        git_in(&repository, &["commit", "-q", "-m", "mixed"]);
        fs::write(repository.join("untracked.txt"), "u").unwrap();
        fs::write(repository.join("ignored.log"), "i").unwrap();
        fs::write(repository.join("tracked/a.txt"), "modified\n").unwrap();
        fs::write(repository.join("tracked/b.txt"), "staged\n").unwrap();
        git_in(&repository, &["add", "tracked/b.txt"]);
        git_in(
            &repository,
            &["update-index", "--assume-unchanged", "flagged-assume.txt"],
        );
        git_in(
            &repository,
            &["update-index", "--skip-worktree", "flagged-skip.txt"],
        );
        fs::write(repository.join("flagged-assume.txt"), "different\n").unwrap();
        fs::write(repository.join("flagged-skip.txt"), "different\n").unwrap();
        fs::write(repository.join("mixed/stray.txt"), "s\n").unwrap();

        // Hooks that would write a marker if git ever ran them.
        let marker = base.join("hook-ran");
        for hook in [
            "post-checkout",
            "reference-transaction",
            "post-index-change",
        ] {
            let path = repository.join(".git/hooks").join(hook);
            fs::write(&path, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut before = BTreeMap::new();
        snapshot(&repository, &mut before);
        let runner = unrecoverable();
        let recoverable = |relative: &str| service.recoverable(&runner, &at(&repository, relative));
        assert!(recoverable("top.txt"), "tracked and unmodified");
        assert!(
            recoverable("tracked/sub"),
            "a folder whose files are all unmodified"
        );
        for relative in [
            "untracked.txt",
            "ignored.log",
            "tracked/a.txt",
            "tracked/b.txt",
            "flagged-assume.txt",
            "flagged-skip.txt",
            "mixed",
            "tracked",
            "missing.txt",
        ] {
            assert!(
                !recoverable(relative),
                "{relative} must need the permanent warning"
            );
        }
        let mut after = BTreeMap::new();
        snapshot(&repository, &mut after);
        assert_eq!(
            before, after,
            "the determination changed no byte of the repository"
        );
        assert!(!marker.exists(), "no hook ran for the reads");
        // Undetermined cases: outside a repository, git missing, the root itself.
        let plain = base.join("plain");
        fs::create_dir(&plain).unwrap();
        fs::write(plain.join("f.txt"), "f").unwrap();
        let plain_service = Filesystem::new(&remote(&plain).unwrap(), 1).unwrap();
        assert!(!plain_service.recoverable(&runner, &at(&plain, "f.txt")));
        let no_git = GitRunner::with_program(base.join("no-such-git"));
        assert!(!service.recoverable(&no_git, &at(&repository, "top.txt")));
        assert!(
            !service.recoverable(&runner, &wire),
            "the root is never recoverable"
        );
    }

    #[test]
    fn a_checked_delete_is_repeated_and_aborts_when_the_entry_is_no_longer_recoverable() {
        if crate::isolated_home::isolated("editing::a_checked_delete_is_repeated_and_aborts_when_the_entry_is_no_longer_recoverable") {
            return;
        }
        let (_temp, base, _) = temp_root();
        let repository = repository(&base);
        let service = Filesystem::new(&remote(&repository).unwrap(), 1).unwrap();
        let runner = unrecoverable();
        let top = at(&repository, "top.txt");
        assert!(service.recoverable(&runner, &top));
        // The file changes while the confirmation was open.
        fs::write(
            repository.join("top.txt"),
            "edited while the dialog was open\n",
        )
        .unwrap();
        assert_eq!(
            service.delete_permanent(&runner, &top, true),
            DeleteWire::NoLongerRecoverable
        );
        assert!(repository.join("top.txt").exists(), "nothing was removed");
        // Without the repeat (the permanent confirmation was given) it deletes.
        assert!(matches!(
            service.delete_permanent(&runner, &top, false),
            DeleteWire::Removed { .. }
        ));
        // An unmodified tracked file passes the repeat and is removed.
        let b = at(&repository, "tracked/sub/c.txt");
        assert!(matches!(
            service.delete_permanent(&runner, &b, true),
            DeleteWire::Removed { .. }
        ));
        let committed = Command::new("git")
            .arg("-C")
            .arg(&repository)
            .args(["show", "HEAD:tracked/sub/c.txt"])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert_eq!(
            committed.stdout, b"c\n",
            "the committed content is intact in git"
        );
    }

    fn diff_text(service: &Filesystem, side: DiffSide, path: &RemotePath) -> (DiffState, Vec<u8>) {
        let frames = service
            .diff(&unrecoverable(), side, path, None)
            .expect("diff frames");
        let mut bytes = Vec::new();
        let mut state = DiffState::Text;
        for frame in &frames {
            frame.validate().unwrap();
            let Operation::DiffResult { state: s, data, .. } = frame else {
                panic!("DiffResult")
            };
            state = *s;
            bytes.extend_from_slice(data.as_bytes());
        }
        (state, bytes)
    }

    #[test]
    fn diff_reads_send_git_s_text_and_refuse_paths_that_leave_the_root() {
        if crate::isolated_home::isolated(
            "editing::diff_reads_send_git_s_text_and_refuse_paths_that_leave_the_root",
        ) {
            return;
        }
        let (_temp, base, _) = temp_root();
        let repository = repository(&base);
        let service = Filesystem::new(&remote(&repository).unwrap(), 1).unwrap();
        fs::write(repository.join("top.txt"), "top\nadded\n").unwrap();
        fs::write(repository.join("new.txt"), "brand new\n").unwrap();
        let (state, text) = diff_text(&service, DiffSide::WorkingTree, &at(&repository, "top.txt"));
        assert_eq!(state, DiffState::Text);
        let text = String::from_utf8(text).unwrap();
        assert!(text.contains("+added"), "{text}");
        let (_, text) = diff_text(&service, DiffSide::Untracked, &at(&repository, "new.txt"));
        assert!(String::from_utf8(text).unwrap().contains("+brand new"));
        // A staged rename carries its previous path as data.
        fs::rename(
            repository.join("tracked/a.txt"),
            repository.join("moved.txt"),
        )
        .unwrap();
        git_in(&repository, &["add", "-A"]);
        let frames = service
            .diff(
                &unrecoverable(),
                DiffSide::Staged,
                &at(&repository, "moved.txt"),
                Some(&at(&repository, "tracked/a.txt")),
            )
            .unwrap();
        assert!(!frames.is_empty());
        // Outside the root, the root itself, and a folder reached through a link.
        let outside = base.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "TOPSECRET\n").unwrap();
        symlink(&outside, repository.join("tracked/escape")).unwrap();
        assert_eq!(
            service.diff(
                &unrecoverable(),
                DiffSide::Untracked,
                &at(&repository, "tracked/escape/secret.txt"),
                None
            ),
            Err(ErrorCode::Unauthorized)
        );
        assert_eq!(
            service.diff(
                &unrecoverable(),
                DiffSide::Untracked,
                &remote(&outside.join("secret.txt")).unwrap(),
                None
            ),
            Err(ErrorCode::Unauthorized)
        );
        assert_eq!(
            service.diff(
                &unrecoverable(),
                DiffSide::Untracked,
                &remote(&repository).unwrap(),
                None
            ),
            Err(ErrorCode::InvalidRequest)
        );
        // Committed content is read though its folder is a link by now.
        git_in(&repository, &["commit", "-q", "-m", "moved"]);
        fs::create_dir(repository.join("folder")).unwrap();
        fs::write(repository.join("folder/old.txt"), "committed\n").unwrap();
        git_in(&repository, &["add", "folder"]);
        git_in(&repository, &["commit", "-q", "-m", "a folder"]);
        fs::remove_dir_all(repository.join("folder")).unwrap();
        symlink(&outside, repository.join("folder")).unwrap();
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&repository)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        let commit = String::from_utf8(output.stdout).unwrap();
        let commit = made_remote::git_history::CommitId::parse(commit.trim()).unwrap();
        let (_, text) = diff_text(
            &service,
            DiffSide::CommitContent { commit },
            &at(&repository, "folder/old.txt"),
        );
        assert!(String::from_utf8(text).unwrap().contains("+committed"));
        assert_eq!(
            service.diff(
                &unrecoverable(),
                DiffSide::CommitToWorkingTree { commit },
                &at(&repository, "folder/old.txt"),
                None
            ),
            Err(ErrorCode::Unauthorized)
        );
        // A diff over the cap is a marker, never bytes.
        fs::write(repository.join("huge.txt"), "line\n".repeat(600_000)).unwrap();
        let (state, text) = diff_text(&service, DiffSide::Untracked, &at(&repository, "huge.txt"));
        assert_eq!(state, DiffState::TooLarge);
        assert!(text.is_empty());
    }

    #[test]
    fn the_branch_list_is_the_hardened_read_serialized_for_the_wire() {
        if crate::isolated_home::isolated(
            "editing::the_branch_list_is_the_hardened_read_serialized_for_the_wire",
        ) {
            return;
        }
        let (_temp, base, _) = temp_root();
        let repository = repository(&base);
        git_in(&repository, &["branch", "feature/x"]);
        let service = Filesystem::new(&remote(&repository).unwrap(), 1).unwrap();
        let frames = service.branches(&unrecoverable()).unwrap();
        let mut bytes = Vec::new();
        for frame in &frames {
            frame.validate().unwrap();
            let Operation::BranchListResult { data, .. } = frame else {
                panic!("BranchListResult")
            };
            bytes.extend_from_slice(data.as_bytes());
        }
        let BranchListRead::Ready(list) =
            decode_structured::<BranchListRead>(&bytes, MAX_BRANCH_WIRE_BYTES).unwrap()
        else {
            panic!("the branches read")
        };
        assert_eq!(list.current.as_deref(), Some("main"));
        assert!(list.locals.iter().any(|branch| branch.name == "feature/x"));
        // Outside a repository the read says so instead of failing the frame.
        let plain = base.join("plain");
        fs::create_dir(&plain).unwrap();
        let plain_service = Filesystem::new(&remote(&plain).unwrap(), 1).unwrap();
        let frames = plain_service.branches(&unrecoverable()).unwrap();
        let mut bytes = Vec::new();
        for frame in &frames {
            if let Operation::BranchListResult { data, .. } = frame {
                bytes.extend_from_slice(data.as_bytes());
            }
        }
        assert!(matches!(
            decode_structured::<BranchListRead>(&bytes, MAX_BRANCH_WIRE_BYTES).unwrap(),
            BranchListRead::Unavailable { .. }
        ));
    }
}

/// Where the relative links of a rendered document lead.
#[cfg(unix)]
mod links {
    use made_remote::filesystem::{remote, Filesystem};
    use made_remote::protocol::*;
    use std::{
        ffi::OsStr,
        fs,
        os::unix::{
            ffi::OsStrExt,
            fs::{symlink, PermissionsExt},
        },
        path::{Path, PathBuf},
    };

    struct Bench {
        _temp: tempfile::TempDir,
        base: PathBuf,
        root: PathBuf,
        files: Filesystem,
    }

    impl Bench {
        /// `root` with `README.md` and `docs/guide.md`, and `outside` beside it.
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let base = fs::canonicalize(temp.path()).unwrap();
            let root = base.join("root");
            fs::create_dir_all(root.join("docs/images")).unwrap();
            fs::create_dir(base.join("outside")).unwrap();
            for file in ["root/README.md", "root/docs/guide.md", "root/docs/api.md"] {
                fs::write(base.join(file), file).unwrap();
            }
            fs::write(base.join("outside/secret.md"), "secret").unwrap();
            let files = Filesystem::new(&remote(&root).unwrap(), 1).unwrap();
            Self {
                _temp: temp,
                base,
                root,
                files,
            }
        }

        fn at(&self, relative: &[u8]) -> RemotePath {
            remote(&self.root.join(OsStr::from_bytes(relative))).unwrap()
        }

        fn asked(
            &self,
            document: &RemotePath,
            target: &[u8],
            owner: Option<&OwningRoot>,
        ) -> Result<LinkAnswer, ErrorCode> {
            let target = LinkBytes::new(target).unwrap();
            let answered = self.files.resolve_link(document, &target, owner)?;
            let Operation::LinkResolved {
                document: named,
                target: repeated,
                answer,
            } = answered
            else {
                panic!("LinkResolved")
            };
            assert_eq!((&named, &repeated), (document, &target));
            Ok(answer)
        }

        /// The answer for a link of `docs/guide.md`.
        fn link(&self, target: &[u8]) -> LinkAnswer {
            self.asked(&self.at(b"docs/guide.md"), target, None)
                .unwrap()
        }

        fn file(&self, relative: &[u8]) -> LinkAnswer {
            LinkAnswer::File {
                path: self.at(relative),
            }
        }

        fn folder(&self, relative: &[u8]) -> LinkAnswer {
            LinkAnswer::Folder {
                path: self.at(relative),
            }
        }
    }

    #[test]
    fn a_target_is_joined_to_the_folder_of_its_document_or_to_the_root() {
        let bench = Bench::new();
        for (target, file) in [
            ("api.md", "docs/api.md"),
            ("./api.md", "docs/api.md"),
            ("../README.md", "README.md"),
            ("images/../api.md", "docs/api.md"),
            ("images//../../docs/./api.md", "docs/api.md"),
            ("/README.md", "README.md"),
            ("/docs/guide.md", "docs/guide.md"),
            ("///README.md", "README.md"),
            ("/docs/../README.md", "README.md"),
            // Out of the root and back in by its name, as in the local view.
            ("../../root/README.md", "README.md"),
            ("/../root/README.md", "README.md"),
        ] {
            assert_eq!(
                bench.link(target.as_bytes()),
                bench.file(file.as_bytes()),
                "{target}"
            );
        }
        for (target, folder) in [
            ("images", "docs/images"),
            ("images/", "docs/images"),
            (".", "docs"),
            ("./", "docs"),
        ] {
            assert_eq!(
                bench.link(target.as_bytes()),
                bench.folder(folder.as_bytes()),
                "{target}"
            );
        }
        let root = LinkAnswer::Folder {
            path: remote(&bench.root).unwrap(),
        };
        assert_eq!(bench.link(b".."), root);
        assert_eq!(bench.link(b"/"), root);
        // A document at the root itself.
        assert_eq!(
            bench.asked(&bench.at(b"README.md"), b"docs/api.md", None),
            Ok(bench.file(b"docs/api.md"))
        );
    }

    #[test]
    fn nothing_outside_the_root_is_answered_by_path_by_climbing_or_by_symlink() {
        let bench = Bench::new();
        let outside = bench.base.join("outside");
        symlink(outside.join("secret.md"), bench.root.join("docs/escape.md")).unwrap();
        symlink(&outside, bench.root.join("docs/escape")).unwrap();
        symlink("..", bench.root.join("up")).unwrap();
        for target in [
            // Whether it is there or not.
            "../../outside/secret.md",
            "../../outside/nothing.md",
            "../../nothing",
            "../..",
            "/..",
            "/../outside/secret.md",
            "../../../../../../../../../../../../etc/hosts",
            "../../rooted/README.md",
            "images/../../../outside/secret.md",
            "escape.md",
            "escape",
            "escape/secret.md",
            "../up/outside/secret.md",
        ] {
            assert_eq!(
                bench.link(target.as_bytes()),
                LinkAnswer::OutsideRoot,
                "{target}"
            );
        }
        // Above the top of the machine there is nothing to come back from.
        let around = format!(
            "{}{}/README.md",
            "../".repeat(60),
            &bench.root.to_str().unwrap()[1..]
        );
        assert_eq!(bench.link(around.as_bytes()), LinkAnswer::OutsideRoot);
        // A path of the machine is one below the root.
        assert_eq!(bench.link(b"/etc/hosts"), LinkAnswer::Missing);
        // Nor is a document outside it, or one that is the root.
        for document in [
            remote(&outside.join("secret.md")).unwrap(),
            remote(&bench.root).unwrap(),
            remote(&bench.base.join("rooted/a.md")).unwrap(),
        ] {
            assert_eq!(
                bench.asked(&document, b"secret.md", None),
                Err(ErrorCode::Unauthorized)
            );
        }
        // Or in a folder that leads outside.
        assert_eq!(
            bench.asked(&bench.at(b"docs/escape/a.md"), b"secret.md", None),
            Ok(LinkAnswer::OutsideRoot)
        );
        assert_eq!(
            bench.asked(&bench.at(b"docs/escape/a.md"), b"../../README.md", None),
            Ok(LinkAnswer::OutsideRoot)
        );
        assert_eq!(
            bench.asked(&bench.at(b"docs/escape/a.md"), b"../root/README.md", None),
            Ok(LinkAnswer::OutsideRoot),
            "its folder is outside, wherever it climbs to"
        );
        // However short or deep the folder is that it leads to.
        let deep = outside.join("one/two/three/four");
        fs::create_dir_all(&deep).unwrap();
        for (name, leads_to) in [("slash", Path::new("/")), ("deep", deep.as_path())] {
            symlink(leads_to, bench.root.join("docs").join(name)).unwrap();
            let document = bench.at(format!("docs/{name}/a.md").as_bytes());
            for target in [
                &b"../README.md"[..],
                b"../../README.md",
                b"../../../README.md",
            ] {
                assert_eq!(
                    bench.asked(&document, target, None),
                    Ok(LinkAnswer::OutsideRoot),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn missing_and_special_entries_are_told_apart_and_names_are_exact_bytes() {
        let bench = Bench::new();
        let docs = bench.root.join("docs");
        assert!(std::process::Command::new("/usr/bin/mkfifo")
            .arg(docs.join("pipe"))
            .status()
            .unwrap()
            .success());
        symlink("nothing", docs.join("dangling")).unwrap();
        symlink("loop", docs.join("loop")).unwrap();
        fs::write(docs.join("a\\b.md"), "backslash").unwrap();
        assert_eq!(bench.link(b"missing.md"), LinkAnswer::Missing);
        assert_eq!(bench.link(b"api.md/below"), LinkAnswer::Missing);
        assert_eq!(bench.link(b"dangling"), LinkAnswer::Missing);
        assert_eq!(bench.link(b"pipe"), LinkAnswer::Unsupported);
        assert_eq!(bench.link(b"loop"), LinkAnswer::Unsupported);
        assert_eq!(bench.link(&[b'a'; 300]), LinkAnswer::Unsupported);
        // The target fits, the path it makes does not.
        assert_eq!(
            bench.link(&b"a/".repeat(MAX_PATH_BYTES / 2)),
            LinkAnswer::Unsupported
        );
        assert_eq!(bench.link(b"a\\b.md"), bench.file(b"docs/a\\b.md"));
        assert_eq!(bench.link(b"a/b.md"), LinkAnswer::Missing);
        assert_eq!(bench.link(b"..\\README.md"), LinkAnswer::Missing);
        // A filesystem that takes any bytes (not APFS) resolves them exactly.
        let name = b"caf\xe9.md";
        match fs::write(docs.join(OsStr::from_bytes(name)), "latin") {
            Ok(()) => assert_eq!(bench.link(name), bench.file(b"docs/caf\xe9.md")),
            Err(_) => assert!(matches!(
                bench.link(name),
                LinkAnswer::Missing | LinkAnswer::Unsupported
            )),
        }
    }

    #[test]
    fn a_symlink_inside_the_root_answers_its_own_path_and_nothing_is_read() {
        let bench = Bench::new();
        let docs = bench.root.join("docs");
        fs::create_dir_all(bench.root.join("deep/real")).unwrap();
        fs::write(bench.root.join("deep/real/page.md"), "page").unwrap();
        fs::write(bench.root.join("deep/other.md"), "other").unwrap();
        symlink("api.md", docs.join("link.md")).unwrap();
        symlink("../deep/real", docs.join("linked")).unwrap();
        assert_eq!(bench.link(b"link.md"), bench.file(b"docs/link.md"));
        assert_eq!(bench.link(b"linked"), bench.folder(b"docs/linked"));
        assert_eq!(
            bench.link(b"linked/page.md"),
            bench.file(b"docs/linked/page.md")
        );
        // A document in a linked folder names its neighbors as it is named,
        // and climbs from where the folder is, as the local view does.
        let page = bench.at(b"docs/linked/page.md");
        assert_eq!(
            bench.asked(&page, b"page.md", None),
            Ok(bench.file(b"docs/linked/page.md"))
        );
        assert_eq!(
            bench.asked(&page, b"../other.md", None),
            Ok(bench.file(b"deep/other.md"))
        );
        // Neither a file nor a folder is opened: what may not be read answers
        // all the same. Root may read it, and looks into the folder.
        let locked = |path: &Path| {
            fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        };
        fs::write(docs.join("images/a.png"), "image").unwrap();
        locked(&docs.join("api.md"));
        locked(&docs.join("images"));
        let denied = fs::symlink_metadata(docs.join("images/a.png"))
            .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied);
        assert_eq!(bench.link(b"api.md"), bench.file(b"docs/api.md"));
        assert_eq!(bench.link(b"images"), bench.folder(b"docs/images"));
        assert_eq!(
            bench.link(b"images/a.png"),
            if denied {
                LinkAnswer::Unsupported
            } else {
                bench.file(b"docs/images/a.png")
            }
        );
        fs::set_permissions(docs.join("images"), fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_link_of_a_retained_document_stays_in_its_pinned_root() {
        let mut bench = Bench::new();
        let owner = OwningRoot {
            generation: 1,
            path: remote(&bench.root).unwrap(),
        };
        let document = bench.at(b"docs/guide.md");
        let outside = bench.base.join("outside");
        bench.files.select(&remote(&outside).unwrap()).unwrap();
        assert_eq!(
            bench.asked(&document, b"api.md", Some(&owner)),
            Err(ErrorCode::Unauthorized),
            "not pinned"
        );
        bench.files.retain_root(&owner).unwrap();
        assert_eq!(
            bench.asked(&document, b"api.md", Some(&owner)),
            Ok(bench.file(b"docs/api.md"))
        );
        assert_eq!(
            bench.asked(&document, b"/README.md", Some(&owner)),
            Ok(bench.file(b"README.md"))
        );
        for target in [&b"../../outside/secret.md"[..], b"/../outside/secret.md"] {
            assert_eq!(
                bench.asked(&document, target, Some(&owner)),
                Ok(LinkAnswer::OutsideRoot),
                "the current root is not its own"
            );
        }
        assert_eq!(
            bench.asked(&document, b"api.md", None),
            Err(ErrorCode::Unauthorized)
        );
        let secret = remote(&outside.join("secret.md")).unwrap();
        assert_eq!(
            bench.asked(&secret, b"secret.md", Some(&owner)),
            Err(ErrorCode::Unauthorized)
        );
        for other in [
            OwningRoot {
                generation: 2,
                ..owner.clone()
            },
            OwningRoot {
                path: remote(&bench.base).unwrap(),
                ..owner.clone()
            },
        ] {
            assert_eq!(
                bench.asked(&document, b"api.md", Some(&other)),
                Err(ErrorCode::Unauthorized)
            );
        }
        bench.files.release_root();
        assert_eq!(
            bench.asked(&document, b"api.md", Some(&owner)),
            Err(ErrorCode::Unauthorized)
        );
    }
}

#[test]
fn the_browse_grant_removes_a_clean_linked_worktree_and_nothing_else() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repo = base.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    fs::write(repo.join("tracked.txt"), "one").unwrap();
    git(&repo, &["add", "tracked.txt"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    for name in ["clean", "dirty"] {
        let linked = format!("../{name}");
        git(&repo, &["worktree", "add", "-q", &linked, "-b", name]);
    }
    fs::write(base.join("dirty/new.txt"), "work").unwrap();
    fs::create_dir(base.join("plain")).unwrap();
    let identity = browse_grant();
    let remove = |name: &str| BrowseOperation::BrowseWorktreeRemove {
        path: native_remote(&repo),
        worktree: native_remote(&base.join(name)),
    };
    let run = run_browse(&browse_frames(
        &identity,
        vec![
            BrowseOperation::BrowseOpen,
            remove("clean"),
            remove("dirty"),
            remove("repo"),
            remove("plain"),
            BrowseOperation::BrowseClose,
        ],
    ));
    assert!(run.status.success());
    let outcome = |id: u64| match run.replies_to(id).as_slice() {
        [BrowseOperation::BrowseWorktreeRemoved { outcome, .. }] => outcome.clone(),
        other => panic!("request {id}: {} replies", other.len()),
    };
    use made_remote::git_worktree::{WorktreeRemoval, WORKTREE_DIRTY_MESSAGE};
    assert_eq!(outcome(2), WorktreeRemoval::Removed);
    assert!(!base.join("clean").exists());
    assert_eq!(outcome(3).message(), Some(WORKTREE_DIRTY_MESSAGE));
    assert!(base.join("dirty/new.txt").is_file());
    for id in [4, 5] {
        assert!(matches!(outcome(id), WorktreeRemoval::Refused { .. }));
    }
    assert!(repo.join("tracked.txt").is_file() && base.join("plain").is_dir());
}

#[test]
fn the_browse_grant_lists_branches_and_adds_a_worktree_beside_the_repository() {
    use made_remote::git_branch::BranchListRead;
    use made_remote::git_worktree::{WorktreeAddition, WorktreeBase};
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repo = base.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("tracked.txt"), "one").unwrap();
    git(&repo, &["add", "tracked.txt"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    git(&repo, &["branch", "dev"]);
    let identity = browse_grant();
    let add = |name: &str| BrowseOperation::BrowseWorktreeAdd {
        path: native_remote(&repo),
        name: name.into(),
        base: WorktreeBase::Local { name: "dev".into() },
    };
    let run = run_browse(&browse_frames(
        &identity,
        vec![
            BrowseOperation::BrowseOpen,
            BrowseOperation::BrowseBranchList {
                path: native_remote(&repo),
            },
            add("feat/x"),
            add("dev"),
            BrowseOperation::BrowseClose,
        ],
    ));
    assert!(run.status.success());
    let mut bytes = Vec::new();
    for reply in run.replies_to(2) {
        let BrowseOperation::BrowseBranchListResult { data, .. } = reply else {
            panic!("not a branch-list chunk");
        };
        bytes.extend_from_slice(data.as_bytes());
    }
    let BranchListRead::Ready(list) =
        decode_structured::<BranchListRead>(&bytes, MAX_BRANCH_WIRE_BYTES).unwrap()
    else {
        panic!("branch list unavailable");
    };
    assert_eq!(list.current.as_deref(), Some("main"));
    assert!(list.locals.iter().any(|branch| branch.name == "dev"));
    let outcome = |id: u64| match run.replies_to(id).as_slice() {
        [BrowseOperation::BrowseWorktreeAdded { outcome, .. }] => outcome.clone(),
        other => panic!("request {id}: {} replies", other.len()),
    };
    let created = base.join("worktrees").join("repo").join("feat-x");
    assert_eq!(
        outcome(3),
        WorktreeAddition::Added {
            path: created.clone()
        }
    );
    assert!(created.join("tracked.txt").is_file());
    assert!(matches!(outcome(4), WorktreeAddition::Refused { .. }));
}

#[test]
fn tui_roots_are_told_in_both_spellings_of_a_symlinked_home() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let real = base.join("real");
    fs::create_dir_all(real.join(".claude")).unwrap();
    fs::create_dir_all(real.join(".local/share/opencode")).unwrap();
    let home = base.join("home");
    symlink(&real, &home).unwrap();
    let environment = made_platform::Environment::from_pairs([("PATH", "")]);
    let told = |home: &Path| made_remote::filesystem::tui_read_roots(home, &environment);
    assert_eq!(
        told(&home),
        [
            real.join(".claude"),
            real.join(".local/share/opencode"),
            home.join(".claude"),
            home.join(".local/share/opencode"),
        ]
        .map(|path| remote(&path).unwrap())
    );
    // Nothing is told twice.
    assert_eq!(told(&real).len(), 2);
}
