use std::fs;
use std::time::Duration;

#[cfg(target_os = "macos")]
use notify::Watcher;
#[cfg(target_os = "macos")]
use std::path::Path;

use made_explorer::preview::{Preview, PreviewKind, PREVIEW_SIZE_LIMIT};
use made_explorer::preview_refresh::{
    pause_watches_under, watched_directories_under, DocumentState, PreviewError, PreviewRefresher,
    RefreshOutcome,
};
use made_explorer::root_switch::RootGeneration;

const GENERATION: RootGeneration = RootGeneration::new(1);
/// macOS can take most of a minute to report a change on a busy machine.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Drain setup events (including the fixture write) until the watcher has been
/// quiet longer than the debounce thread's 600 ms maximum latency. The measured
/// `refresh()` runs after this point, so its own event is never drained here.
fn settle_events(refresher: &mut PreviewRefresher) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut quiet_since = std::time::Instant::now();
    while std::time::Instant::now() < deadline {
        if refresher.poll_event().is_some() {
            quiet_since = std::time::Instant::now();
        }
        if quiet_since.elapsed() >= Duration::from_millis(700) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "macos")]
struct RawEventProbe {
    events: std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
    _watcher: notify::RecommendedWatcher,
}

#[cfg(target_os = "macos")]
impl RawEventProbe {
    fn start(root: &Path) -> Self {
        let (sender, events) = std::sync::mpsc::channel();
        let mut watcher = notify::recommended_watcher(move |event| {
            let _ = sender.send(event);
        })
        .expect("probe watcher");
        watcher
            .watch(root, notify::RecursiveMode::NonRecursive)
            .expect("probe watch");
        Self {
            events,
            _watcher: watcher,
        }
    }

    fn finish(self) -> Vec<String> {
        std::thread::sleep(Duration::from_millis(100));
        self.events
            .try_iter()
            .map(|result| match result {
                Ok(event) => format!("{:?} {:?}", event.kind, event.paths),
                Err(error) => format!("error: {error}"),
            })
            .collect()
    }
}

fn fixture_root(temp: &tempfile::TempDir) -> std::path::PathBuf {
    let root = temp.path().join("root");
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn external_change_refreshes_text_to_binary() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let file = root.join("note.txt");
    fs::write(&file, "text").unwrap();

    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let selection = refresher.select(&file).unwrap();
    assert_eq!(
        refresher.refresh(selection).unwrap().kind(),
        PreviewKind::Text
    );

    fs::write(&file, b"text\0binary").unwrap();
    let event = refresher
        .wait_for_event(TIMEOUT)
        .expect("change event for previewed file");
    assert_eq!(event.path, fs::canonicalize(&file).unwrap());
    assert!(event.is_current(selection));
    assert_eq!(event.selection, selection);
    assert_eq!(event.generation, GENERATION);

    let preview = refresher.refresh(selection).unwrap();
    assert_eq!(preview.kind(), PreviewKind::Binary);
    assert!(preview.text().is_none());
}

#[test]
fn reading_the_preview_does_not_trigger_its_own_refresh() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let file = root.join("note.txt");
    fs::write(&file, "text").unwrap();

    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let selection = refresher.select(&file).unwrap();
    settle_events(&mut refresher);

    #[cfg(target_os = "macos")]
    let probe = RawEventProbe::start(&root);
    let preview = refresher.refresh(selection).expect("first open read");
    assert_eq!(preview.kind(), PreviewKind::Text);

    // The debounce thread can hold a burst up to 600 ms; wait beyond that so a
    // first-read self-event cannot be mistaken for a missing one.
    std::thread::sleep(Duration::from_millis(700));
    let event = refresher.poll_event();
    #[cfg(target_os = "macos")]
    let raw_events = probe.finish();
    #[cfg(not(target_os = "macos"))]
    let raw_events: Vec<String> = Vec::new();
    assert!(
        event.is_none(),
        "opening the preview must not enqueue an access event; got {event:?}; raw watcher events: {raw_events:?}"
    );
}

#[test]
fn deleted_file_is_reclassified_as_missing() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let file = root.join("deleted.txt");
    fs::write(&file, "content").unwrap();

    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let selection = refresher.select(&file).unwrap();
    fs::remove_file(&file).unwrap();
    refresher
        .wait_for_event(TIMEOUT)
        .expect("delete event for previewed file");

    assert_eq!(
        refresher.refresh(selection).unwrap().kind(),
        PreviewKind::Missing
    );
}

#[test]
fn oversized_file_is_reclassified_with_size_and_limit() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let file = root.join("grows.log");
    fs::write(&file, "small").unwrap();

    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let selection = refresher.select(&file).unwrap();
    assert_eq!(
        refresher.refresh(selection).unwrap().kind(),
        PreviewKind::Text
    );

    let size = PREVIEW_SIZE_LIMIT + 1;
    let handle = fs::File::create(&file).unwrap();
    handle.set_len(size).unwrap();
    refresher
        .wait_for_event(TIMEOUT)
        .expect("change event for oversized file");

    let preview = refresher.refresh(selection).unwrap();
    assert_eq!(preview.kind(), PreviewKind::TooLarge);
    assert_eq!(preview.size(), Some(size));
    let message = preview.message().unwrap();
    assert!(message.contains(&size.to_string()));
    assert!(message.contains(&PREVIEW_SIZE_LIMIT.to_string()));
}

#[test]
fn missing_selection_loads_the_missing_message() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let missing = root.join("never-there.txt");

    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let selection = refresher.select(&missing).unwrap();
    assert_eq!(
        refresher.refresh(selection).unwrap().kind(),
        PreviewKind::Missing
    );
}

#[test]
fn selection_change_rejects_stale_refresh_and_accept() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let first = root.join("first.txt");
    let second = root.join("second.txt");
    fs::write(&first, "first").unwrap();
    fs::write(&second, "second").unwrap();

    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let first_selection = refresher.select(&first).unwrap();
    fs::write(&first, "first changed").unwrap();
    let stale_event = refresher
        .wait_for_event(TIMEOUT)
        .expect("change event for first file");
    assert_eq!(stale_event.selection, first_selection);

    let second_selection = refresher.select(&second).unwrap();
    assert_ne!(first_selection, second_selection);
    assert!(!refresher.is_current(first_selection));
    assert!(refresher.is_current(second_selection));

    let error = refresher.refresh(first_selection).unwrap_err();
    assert!(matches!(error, PreviewError::StaleSelection { .. }));

    let stale_preview = Preview::Text {
        path: first.clone(),
        content: "first changed".to_string(),
        size: 13,
        writable: true,
        version: made_explorer::save::FileVersion::of_contents(b"first changed", None),
    };
    let error = refresher
        .accept(stale_event.selection, stale_preview)
        .unwrap_err();
    assert!(matches!(error, PreviewError::StaleSelection { .. }));

    let current = refresher.refresh(second_selection).unwrap();
    assert_eq!(current.kind(), PreviewKind::Text);
    assert_eq!(current.text(), Some("second"));
}

#[test]
fn root_switch_invalidates_selection_and_old_generation_loads() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let file = root.join("old.txt");
    fs::write(&file, "old").unwrap();

    let new_root = temp.path().join("new-root");
    fs::create_dir(&new_root).unwrap();
    fs::write(new_root.join("new.txt"), "new").unwrap();

    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let old_selection = refresher.select(&file).unwrap();
    let new_generation = GENERATION.next();
    refresher.switch_root(&new_root, new_generation).unwrap();

    assert!(refresher.current_selection().is_none());
    let error = refresher.refresh(old_selection).unwrap_err();
    assert!(matches!(error, PreviewError::StaleSelection { .. }));

    let loader_error = refresher.loader().load_for(&file, GENERATION).unwrap_err();
    assert_eq!(loader_error.expected, new_generation);
    assert_eq!(loader_error.received, GENERATION);

    let new_selection = refresher.select(new_root.join("new.txt")).unwrap();
    assert_eq!(
        refresher.refresh(new_selection).unwrap().text(),
        Some("new")
    );
}

#[test]
fn rapid_changes_are_debounced_to_one_refresh_signal() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let file = root.join("burst.txt");
    fs::write(&file, "start").unwrap();

    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    refresher.select(&file).unwrap();
    for index in 0..20 {
        fs::write(&file, format!("burst {index}")).unwrap();
    }

    refresher
        .wait_for_event(TIMEOUT)
        .expect("first change event");
    std::thread::sleep(Duration::from_millis(350));

    let mut extra = 0;
    while refresher.poll_event().is_some() {
        extra += 1;
    }
    assert!(extra <= 3, "burst produced {extra} extra refresh events");
}

#[cfg(unix)]
#[test]
fn unreadable_file_is_reclassified_without_exposing_content() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let file = root.join("secret.txt");
    fs::write(&file, "secret").unwrap();

    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let selection = refresher.select(&file).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();

    let preview = refresher.refresh(selection);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();

    let preview = preview.unwrap();
    if preview.kind() == PreviewKind::Text {
        eprintln!("skipping unreadable-preview assertion when running as root");
        return;
    }
    assert_eq!(preview.kind(), PreviewKind::Unreadable);
    assert!(preview.text().is_none());
    assert!(preview.message().unwrap().contains("unreadable"));
}

fn loaded_version(
    refresher: &PreviewRefresher,
    path: &std::path::Path,
) -> made_explorer::save::FileVersion {
    refresher
        .loader()
        .load(path)
        .version()
        .expect("a text file has a version")
        .clone()
}

#[test]
fn a_clean_document_refresh_reloads_the_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let file = root.join("clean.txt");
    fs::write(&file, "before").unwrap();
    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let selection = refresher.select(&file).unwrap();

    fs::write(&file, "after, and longer").unwrap();
    let outcome = refresher
        .refresh_document(selection, &DocumentState::Clean)
        .unwrap();

    match outcome {
        RefreshOutcome::Reloaded(preview) => {
            assert_eq!(preview.kind(), PreviewKind::Text);
            assert_eq!(preview.text(), Some("after, and longer"));
        }
        other => panic!("expected the reloaded file, got {other:?}"),
    }
}

#[test]
fn a_clean_document_refresh_reports_a_file_that_became_binary() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let file = root.join("clean.txt");
    fs::write(&file, "text").unwrap();
    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let selection = refresher.select(&file).unwrap();

    fs::write(&file, b"text\0binary").unwrap();
    let outcome = refresher
        .refresh_document(selection, &DocumentState::Clean)
        .unwrap();

    assert!(
        matches!(&outcome, RefreshOutcome::Reloaded(preview) if preview.kind() == PreviewKind::Binary),
        "{outcome:?}"
    );
}

#[test]
fn a_dirty_document_refresh_never_replaces_the_edits_and_reports_the_disk_change() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let file = root.join("dirty.txt");
    fs::write(&file, "original\n").unwrap();
    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let selection = refresher.select(&file).unwrap();
    let based_on = loaded_version(&refresher, &file);
    let state = DocumentState::Dirty {
        based_on: based_on.clone(),
    };

    // Nothing changed on disk: nothing to report, no content handed back.
    let outcome = refresher.refresh_document(selection, &state).unwrap();
    assert!(matches!(outcome, RefreshOutcome::Unchanged), "{outcome:?}");

    // Another program changes the file, even to the same size.
    fs::write(&file, "ORIGINAL\n").unwrap();
    let outcome = refresher.refresh_document(selection, &state).unwrap();
    match outcome {
        RefreshOutcome::DiskChanged { version } => {
            let version = version.expect("the disk now holds text");
            assert!(!version.same_content(&based_on));
        }
        other => panic!("a dirty document must report the change, not reload: {other:?}"),
    }
    assert_eq!(
        fs::read(&file).unwrap(),
        b"ORIGINAL\n",
        "the disk is untouched"
    );
}

#[test]
fn a_dirty_document_whose_file_became_binary_still_reports_a_disk_change() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let file = root.join("dirty.txt");
    fs::write(&file, "text").unwrap();
    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let selection = refresher.select(&file).unwrap();
    let state = DocumentState::Dirty {
        based_on: loaded_version(&refresher, &file),
    };

    fs::write(&file, b"text\0binary").unwrap();
    let outcome = refresher.refresh_document(selection, &state).unwrap();

    assert!(
        matches!(outcome, RefreshOutcome::DiskChanged { version: None }),
        "{outcome:?}"
    );
}

#[test]
fn a_deleted_file_reports_unavailable_for_clean_and_dirty_documents() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let file = root.join("gone.txt");
    fs::write(&file, "soon gone").unwrap();
    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let selection = refresher.select(&file).unwrap();
    let dirty = DocumentState::Dirty {
        based_on: loaded_version(&refresher, &file),
    };
    fs::remove_file(&file).unwrap();

    for state in [DocumentState::Clean, dirty] {
        let outcome = refresher.refresh_document(selection, &state).unwrap();
        match outcome {
            RefreshOutcome::Unavailable(preview) => {
                assert_eq!(preview.kind(), PreviewKind::Missing, "{state:?}");
            }
            other => panic!("{state:?}: expected unavailable, got {other:?}"),
        }
    }
}

#[test]
fn refresh_document_rejects_a_stale_selection_and_a_stale_generation() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let first = root.join("first.txt");
    let second = root.join("second.txt");
    fs::write(&first, "1").unwrap();
    fs::write(&second, "2").unwrap();
    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let old = refresher.select(&first).unwrap();
    refresher.select(&second).unwrap();

    let error = refresher
        .refresh_document(old, &DocumentState::Clean)
        .unwrap_err();
    assert!(matches!(error, PreviewError::StaleSelection { .. }));

    let error = refresher
        .loader()
        .refresh_document(&second, RootGeneration::new(0), &DocumentState::Clean)
        .unwrap_err();
    assert_eq!(error.expected, GENERATION);
}

// ── Pauses: no watch at or under an entry while something is done to it ─────

/// A root with files in nested folders, and a refresher that shows
/// `outer/old/inner/child.txt`.
fn nested(temp: &tempfile::TempDir) -> (std::path::PathBuf, PreviewRefresher) {
    let root = temp.path().join("root");
    for folder in ["outer/old/inner", "outer/old2", "other"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    for file in [
        "outer/old/inner/child.txt",
        "outer/old2/f.txt",
        "other/o.txt",
    ] {
        fs::write(root.join(file), "text\n").unwrap();
    }
    let root = root.canonicalize().unwrap();
    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    refresher
        .select(root.join("outer/old/inner/child.txt"))
        .unwrap();
    (root, refresher)
}

#[test]
fn a_pause_takes_away_exactly_the_watches_at_or_under_its_entry_and_puts_them_back() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut refresher) = nested(&temp);
    let inner = root.join("outer/old/inner");
    let token = refresher.current_selection();

    for (count, entry) in ["outer/old/inner", "outer/old", "outer"].iter().enumerate() {
        let pause = pause_watches_under(&root.join(entry));
        assert_eq!(refresher.watched_directory(), None, "{entry}");
        assert!(watched_directories_under(&root).is_empty(), "{entry}");
        assert_eq!(refresher.watch_pauses(), (count + 1, count));
        drop(pause);
        assert_eq!(refresher.watched_directory(), Some(inner.clone()));
        assert_eq!(watched_directories_under(&root), vec![inner.clone()]);
        assert_eq!(refresher.watch_pauses(), (count + 1, count + 1));
    }
    assert_eq!(refresher.current_selection(), token, "the same selection");

    // Neither the file itself nor a folder it is not in, also one whose name
    // begins the same.
    for entry in [
        "outer/old/inner/child.txt",
        "outer/old2",
        "other",
        "outer/ol",
    ] {
        let _pause = pause_watches_under(&root.join(entry));
        assert_eq!(
            refresher.watched_directory(),
            Some(inner.clone()),
            "{entry}"
        );
    }
    assert_eq!(refresher.watch_pauses(), (3, 3));
    assert!(refresher.poll_event().is_some(), "a watch came back");
}

/// What a pause is for: on Windows a watch below a folder denies its rename.
/// The pause waits until the platform let go, so the first try succeeds.
#[test]
fn a_folder_above_a_watched_one_can_be_renamed_at_once_during_a_pause() {
    let temp = tempfile::tempdir().unwrap();
    let (root, refresher) = nested(&temp);
    for round in 0..20 {
        let pause = pause_watches_under(&root.join("outer"));
        fs::rename(root.join("outer"), root.join("away"))
            .unwrap_or_else(|error| panic!("round {round}: {error:?}"));
        fs::rename(root.join("away"), root.join("outer"))
            .unwrap_or_else(|error| panic!("round {round}, back: {error:?}"));
        drop(pause);
        assert_eq!(refresher.watch_pauses(), (round + 1, round + 1));
    }
    let pause = pause_watches_under(&root.join("outer"));
    fs::remove_dir_all(root.join("outer")).unwrap();
    drop(pause);
    assert_eq!(refresher.watched_directory(), None);
}

/// The holder itself, as Windows has it: without a pause the rename is denied.
#[cfg(windows)]
#[test]
fn a_watch_denies_the_rename_of_a_folder_above_the_watched_one() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut refresher) = nested(&temp);
    let error = fs::rename(root.join("outer/old"), root.join("outer/new"))
        .expect_err("the watch of outer/old/inner holds it");
    assert_eq!(
        error.kind(),
        std::io::ErrorKind::PermissionDenied,
        "{error:?}"
    );
    // The watched folder itself is shared for renaming.
    fs::rename(root.join("outer/old/inner"), root.join("outer/old/new")).unwrap();
    refresher.clear_selection();
}

#[test]
fn a_change_during_a_pause_and_one_after_it_are_both_reported() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut refresher) = nested(&temp);
    let file = root.join("outer/old/inner/child.txt");
    settle_events(&mut refresher);

    let pause = pause_watches_under(&root.join("outer"));
    fs::write(&file, "during\n").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert!(refresher.poll_event().is_none(), "nothing is watched");
    drop(pause);
    let event = refresher
        .poll_event()
        .expect("the end of the pause reports");
    assert_eq!(Some(event.selection), refresher.current_selection());
    assert!(matches!(
        refresher.refresh(event.selection).unwrap(),
        Preview::Text { content, .. } if content == "during\n"
    ));

    settle_events(&mut refresher);
    fs::write(&file, "after\n").unwrap();
    refresher
        .wait_for_event(TIMEOUT)
        .expect("the restored watch reports");
}

#[test]
fn a_selection_made_during_a_pause_is_watched_where_the_pause_allows() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut refresher) = nested(&temp);

    // Elsewhere: at once. The end of the pause changes nothing about it.
    let pause = pause_watches_under(&root.join("outer"));
    refresher.select(root.join("other/o.txt")).unwrap();
    assert_eq!(refresher.watched_directory(), Some(root.join("other")));
    drop(pause);
    assert_eq!(refresher.watched_directory(), Some(root.join("other")));
    assert!(
        refresher.poll_event().is_none(),
        "another file has no gap to read again for"
    );

    // Inside: when the pause ends.
    let pause = pause_watches_under(&root.join("outer"));
    refresher.select(root.join("outer/old2/f.txt")).unwrap();
    assert_eq!(refresher.watched_directory(), None);
    drop(pause);
    assert_eq!(refresher.watched_directory(), Some(root.join("outer/old2")));

    assert!(
        refresher.poll_event().is_some(),
        "what happened before its watch started was not seen"
    );

    // A cleared selection stays cleared, and what comes after it starts afresh.
    let pause = pause_watches_under(&root.join("outer"));
    refresher.clear_selection();
    drop(pause);
    assert_eq!(refresher.watched_directory(), None);
    assert!(watched_directories_under(&root).is_empty());
    let pauses = refresher.watch_pauses();
    refresher.follow(root.join("other/o.txt")).unwrap();
    assert_eq!(refresher.watched_directory(), Some(root.join("other")));
    assert_eq!(refresher.watch_pauses(), pauses);
    assert!(refresher.poll_event().is_none());
}

#[test]
fn a_file_followed_to_its_new_place_is_watched_and_read_again_there() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut refresher) = nested(&temp);
    let pause = pause_watches_under(&root.join("outer"));
    fs::rename(root.join("outer"), root.join("away")).unwrap();
    refresher
        .follow(root.join("away/old/inner/child.txt"))
        .unwrap();
    let inner = root.join("away/old/inner");
    assert_eq!(refresher.watched_directory(), Some(inner.clone()));
    assert_eq!(refresher.watch_pauses(), (1, 1));
    assert!(refresher.poll_event().is_some(), "the gap is covered");
    drop(pause);
    assert_eq!(refresher.watched_directory(), Some(inner));
    assert_eq!(refresher.watch_pauses(), (1, 1));
}

#[test]
fn a_root_switch_releases_the_watch_of_the_old_root() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut refresher) = nested(&temp);
    refresher
        .switch_root(root.join("other"), RootGeneration::new(2))
        .unwrap();
    assert_eq!(refresher.watched_directory(), None);
    assert!(watched_directories_under(&root).is_empty());
}

/// Polls until the watch is back, and says how often a change was reported.
fn poll_until_back(refresher: &mut PreviewRefresher) -> usize {
    let deadline = std::time::Instant::now() + TIMEOUT;
    let mut reported = 0;
    while refresher.watched_directory().is_none() {
        assert!(std::time::Instant::now() < deadline, "the watch stays lost");
        reported += usize::from(refresher.poll_event().is_some());
        std::thread::sleep(Duration::from_millis(10));
    }
    reported + usize::from(refresher.poll_event().is_some())
}

#[test]
fn a_folder_renamed_away_and_back_is_watched_again_when_the_second_pause_ends() {
    for polled_between in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (root, mut refresher) = nested(&temp);
        for (from, to) in [("outer", "away"), ("away", "outer")] {
            let pause = pause_watches_under(&root.join(from));
            fs::rename(root.join(from), root.join(to)).unwrap();
            drop(pause);
            if polled_between {
                assert!(refresher.poll_event().is_some(), "{from} to {to}");
            }
        }
        assert_eq!(
            refresher.watched_directory(),
            Some(root.join("outer/old/inner"))
        );
        assert_eq!(refresher.watch_pauses(), (1, 1));
        settle_events(&mut refresher);
        fs::write(root.join("outer/old/inner/child.txt"), "after\n").unwrap();
        refresher.wait_for_event(TIMEOUT).expect("it is watched");
    }
}

#[test]
fn a_lost_folder_that_another_program_brings_back_is_watched_again_and_reported_once() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut refresher) = nested(&temp);
    let pause = pause_watches_under(&root.join("outer"));
    fs::rename(root.join("outer"), temp.path().join("bin")).unwrap();
    drop(pause);
    assert!(refresher.poll_event().is_some(), "the loss is reported");

    // It is not reported again and again while it is gone.
    let until = std::time::Instant::now() + Duration::from_millis(2500);
    while std::time::Instant::now() < until {
        assert!(refresher.poll_event().is_none());
        assert_eq!(refresher.watched_directory(), None);
        std::thread::sleep(Duration::from_millis(10));
    }

    fs::rename(temp.path().join("bin"), root.join("outer")).unwrap();
    assert_eq!(poll_until_back(&mut refresher), 1, "its return is reported");
    assert_eq!(refresher.watch_pauses(), (1, 1));
    settle_events(&mut refresher);
    fs::write(root.join("outer/old/inner/child.txt"), "after\n").unwrap();
    refresher.wait_for_event(TIMEOUT).expect("it is watched");
}

#[test]
fn a_lost_folder_that_comes_back_during_a_pause_waits_for_its_end() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut refresher) = nested(&temp);
    let pause = pause_watches_under(&root.join("outer"));
    fs::rename(root.join("outer"), temp.path().join("bin")).unwrap();
    drop(pause);
    let pause = pause_watches_under(&root.join("outer"));
    fs::rename(temp.path().join("bin"), root.join("outer")).unwrap();
    let until = std::time::Instant::now() + Duration::from_millis(1500);
    while std::time::Instant::now() < until {
        let _ = refresher.poll_event();
        assert_eq!(refresher.watched_directory(), None);
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(pause);
    assert_eq!(
        refresher.watched_directory(),
        Some(root.join("outer/old/inner"))
    );
}

#[test]
fn overlapping_pauses_put_the_watch_back_when_the_last_one_ends() {
    let temp = tempfile::tempdir().unwrap();
    let (root, refresher) = nested(&temp);
    let above = pause_watches_under(&root.join("outer"));
    let below = pause_watches_under(&root.join("outer/old"));
    drop(above);
    assert_eq!(refresher.watched_directory(), None, "one pause remains");
    drop(below);
    assert_eq!(
        refresher.watched_directory(),
        Some(root.join("outer/old/inner"))
    );
    assert_eq!(refresher.watch_pauses(), (1, 1));
}

#[test]
fn a_folder_that_is_gone_when_the_pause_ends_is_reported_and_not_watched() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut refresher) = nested(&temp);
    let pause = pause_watches_under(&root.join("outer"));
    fs::rename(root.join("outer"), root.join("away")).unwrap();
    drop(pause);
    assert_eq!(refresher.watched_directory(), None);
    assert_eq!(refresher.watch_pauses(), (1, 0));
    let event = refresher.poll_event().expect("the loss is reported");
    assert!(matches!(
        refresher.refresh(event.selection).unwrap(),
        Preview::Missing { .. }
    ));
}

/// Every refresher of the process: another tab's file is in the way too.
#[test]
fn a_pause_reaches_every_refresher() {
    let temp = tempfile::tempdir().unwrap();
    let (root, first) = nested(&temp);
    let mut second = PreviewRefresher::new(&root, GENERATION).unwrap();
    second.select(root.join("outer/old2/f.txt")).unwrap();
    let pause = pause_watches_under(&root.join("outer"));
    assert!(watched_directories_under(&root).is_empty());
    drop(pause);
    assert_eq!(first.watch_pauses(), (1, 1));
    assert_eq!(second.watch_pauses(), (1, 1));
}

/// The entry may be named through a link to a folder above it; a link that is
/// the entry itself is not what it points to.
#[cfg(unix)]
#[test]
fn a_pause_knows_its_entry_through_a_link_above_it() {
    let temp = tempfile::tempdir().unwrap();
    let (root, refresher) = nested(&temp);
    std::os::unix::fs::symlink(root.join("outer"), root.join("link")).unwrap();
    let pause = pause_watches_under(&root.join("link/old"));
    assert_eq!(refresher.watched_directory(), None);
    drop(pause);
    let _pause = pause_watches_under(&root.join("link"));
    assert_eq!(
        refresher.watched_directory(),
        Some(root.join("outer/old/inner"))
    );
}

#[test]
fn preview_watch_wakes_after_an_external_change() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let root = fixture_root(&temp);
    let file = root.join("note.txt");
    fs::write(&file, "text").unwrap();

    let mut refresher = PreviewRefresher::new(&root, GENERATION).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    refresher.set_wake(Arc::new(move || {
        seen.fetch_add(1, Ordering::SeqCst);
    }));
    let selection = refresher.select(&file).unwrap();
    settle_events(&mut refresher);
    let before = count.load(Ordering::SeqCst);

    fs::write(&file, "changed").unwrap();
    let deadline = std::time::Instant::now() + TIMEOUT;
    while count.load(Ordering::SeqCst) == before {
        assert!(
            std::time::Instant::now() < deadline,
            "no wake after a change"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let event = refresher.poll_event().expect("the wake announced a change");
    assert!(event.is_current(selection));
}
