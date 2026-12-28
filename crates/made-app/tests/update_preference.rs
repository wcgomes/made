//! REL-10 update preference store (add-release-auto-update task 5.1), and the
//! choices of the chat beside it (CV-02, CV-11).

use made_app::folder_trust::{Reach, TrustedFolder};
use made_app::preferences::{PreferenceStore, CONVERSATIONS_FILE, PREFERENCES_FILE};
use made_app::tab_mode::TabMode;

#[test]
fn defaults_to_on_for_a_new_install() {
    let dir = tempfile::tempdir().unwrap();
    let preference = PreferenceStore::new(dir.path().join("data")).load();
    assert!(preference.automatic_checks);
    assert_eq!(preference.diagnostic, None);
}

#[test]
fn persists_across_restart_and_survives_replacement_of_app_files() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let install = dir.path().join("install");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::write(install.join("made-app"), b"v1").unwrap();

    PreferenceStore::new(&data)
        .set_automatic_checks(false)
        .unwrap();
    // A restart is a fresh store; an update replaces every app file.
    std::fs::remove_dir_all(&install).unwrap();
    std::fs::create_dir_all(&install).unwrap();
    std::fs::write(install.join("made-app"), b"v2").unwrap();
    let reloaded = PreferenceStore::new(&data).load();
    assert!(!reloaded.automatic_checks);
    assert!(!install.join(PREFERENCES_FILE).exists());

    PreferenceStore::new(&data)
        .set_automatic_checks(true)
        .unwrap();
    assert!(PreferenceStore::new(&data).load().automatic_checks);
}

#[test]
fn a_corrupt_file_reads_as_on_and_reports_a_diagnostic() {
    for corrupt in [
        &b"{not json"[..],
        br#"{"schema":9,"automatic_update_checks":false}"#,
        b"",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let store = PreferenceStore::new(&data);
        store.set_automatic_checks(false).unwrap();
        std::fs::write(data.join(PREFERENCES_FILE), corrupt).unwrap();
        let preference = store.load();
        assert!(preference.automatic_checks, "{corrupt:?}");
        let diagnostic = preference.diagnostic.expect("a diagnostic");
        assert!(diagnostic.contains("automatic checks are on"));
        assert!(
            !diagnostic.contains(dir.path().to_str().unwrap()),
            "no paths in the diagnostic"
        );
    }
}

#[cfg(unix)]
#[test]
fn the_preference_file_is_private_on_unix() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    PreferenceStore::new(&data)
        .set_automatic_checks(false)
        .unwrap();
    let file = std::fs::metadata(data.join(PREFERENCES_FILE)).unwrap();
    assert_eq!(file.permissions().mode() & 0o777, 0o600);
    let directory = std::fs::metadata(&data).unwrap();
    assert_eq!(
        directory.permissions().mode() & 0o077,
        0,
        "the data directory is owner-only"
    );
}

#[test]
fn the_choices_of_the_chat_stand_beside_the_update_preference() {
    let dir = tempfile::tempdir().unwrap();
    let store = PreferenceStore::new(dir.path().join("data"));
    assert_eq!(store.tab_mode(), None);
    assert!(store.trusted_folders().is_empty());

    store.set_automatic_checks(false).unwrap();
    store.set_tab_mode(TabMode::Chat).unwrap();
    let folder = TrustedFolder {
        path: dir.path().join("project"),
        reach: Reach::Repository,
    };
    store.add_trusted_folder(&folder).unwrap();
    store.add_trusted_folder(&folder).unwrap();
    assert!(!store.load().automatic_checks);
    assert_eq!(store.tab_mode(), Some(TabMode::Chat));
    assert!(store.trusted_folders() == [folder.clone()]);

    store.set_automatic_checks(true).unwrap();
    store.set_tab_mode(TabMode::Terminal).unwrap();
    assert_eq!(store.tab_mode(), Some(TabMode::Terminal));
    assert!(store.trusted_folders() == [folder]);
}

#[test]
fn the_latest_conversations_of_the_chat_are_kept_beside_the_choices() {
    use made_remote::sessions::SessionProgram::Claude;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let store = PreferenceStore::new(&data);
    store.set_tab_mode(TabMode::Chat).unwrap();
    assert!(store.chat_conversations().is_empty());
    for id in ["a", "b", "a"] {
        store.add_chat_conversation(&(Claude, id.into())).unwrap();
    }
    let kept = [(Claude, "b".to_owned()), (Claude, "a".to_owned())];
    assert_eq!(store.chat_conversations(), kept);

    let choices = std::fs::read_to_string(data.join(PREFERENCES_FILE)).unwrap();
    assert!(
        !choices.contains("Claude"),
        "Made writes by itself elsewhere"
    );

    // The file has room for the longest list.
    let ids: Vec<_> = (0..1000).map(|at| format!("{at:0>128}")).collect();
    let mut document: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join(CONVERSATIONS_FILE)).unwrap()).unwrap();
    let mut entries: Vec<_> = ids
        .iter()
        .map(|id| serde_json::json!(["Claude", id]))
        .collect();
    entries.insert(0, serde_json::json!(["Unknown", 3]));
    document["chat_conversations"] = entries.into();
    std::fs::write(data.join(CONVERSATIONS_FILE), document.to_string()).unwrap();
    store.add_chat_conversation(&kept[0]).unwrap();
    let chats = store.chat_conversations();
    assert_eq!((chats.len(), &chats[0].1), (1000, &ids[1]));
    assert_eq!(chats[999], kept[0]);
    assert_eq!(store.tab_mode(), Some(TabMode::Chat));
}

#[test]
fn a_write_keeps_the_values_that_this_version_does_not_know() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let store = PreferenceStore::new(&data);
    store.set_automatic_checks(false).unwrap();
    std::fs::write(
        data.join(PREFERENCES_FILE),
        br#"{"schema":1,"automatic_update_checks":false,"later":{"kept":[1,2]}}"#,
    )
    .unwrap();
    store.set_tab_mode(TabMode::Chat).unwrap();
    let text = std::fs::read_to_string(data.join(PREFERENCES_FILE)).unwrap();
    let document: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(document["later"]["kept"][1], 2);
    assert_eq!(document["automatic_update_checks"], false);
}

#[test]
fn a_damaged_value_or_file_leads_to_a_question_and_can_be_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let store = PreferenceStore::new(&data);
    store.set_automatic_checks(false).unwrap();
    std::fs::write(
        data.join(PREFERENCES_FILE),
        br#"{"schema":1,"automatic_update_checks":false,"agent_tab_mode":7,
            "chat_trusted_folders":[{"path":"relative","covers":"folder"},3]}"#,
    )
    .unwrap();
    assert_eq!(store.tab_mode(), None);
    assert!(store.trusted_folders().is_empty());
    assert!(!store.load().automatic_checks, "the rest is still read");

    std::fs::write(data.join(PREFERENCES_FILE), b"{broken").unwrap();
    assert_eq!(store.tab_mode(), None);
    assert!(store.trusted_folders().is_empty());
    store.set_tab_mode(TabMode::Chat).unwrap();
    assert_eq!(store.tab_mode(), Some(TabMode::Chat));
    assert!(store.load().automatic_checks);
}
