//! Unsaved-edit protection (B3.1): the state machine that decides what may
//! discard edits, the file view that carries it out, and the workspace and
//! application flows around it.

mod file_view_harness;
mod private_home;
mod support;

use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Key, Modifiers};

const COMMAND: Modifiers = Modifiers::COMMAND;
use made_app::explorer_view::{PreviewAction, PreviewUiAction};
use made_app::unsaved::{Choice, Effect, Intent, Notice, NoticeAction, SaveOutcome, UnsavedEdits};
use made_explorer::save::FileVersion;

use file_view_harness::{
    isolated, output_text, snapshot, viewport_commands, workspace, AppHarness, PaneHarness,
};
use made_app::app::WorkspaceId;
use made_app::ui::{file_prompt_action_id, quit_prompt_action_id, top_workspace_action_id};

impl AppHarness {
    /// Whether any frame so far asked the window to close.
    pub fn window_closed(&self) -> bool {
        self.commands
            .iter()
            .any(|command| matches!(command, egui::ViewportCommand::Close))
    }

    /// Whether any frame so far cancelled a close request.
    pub fn close_cancelled(&self) -> bool {
        self.commands
            .iter()
            .any(|command| matches!(command, egui::ViewportCommand::CancelClose))
    }

    /// The window asks to close, as the title bar's close control does.
    pub fn request_window_close(&mut self) -> egui::FullOutput {
        self.time += 1.0 / 60.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(self.width, self.height),
            )),
            time: Some(self.time),
            ..Default::default()
        };
        raw.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                events: vec![egui::ViewportEvent::Close],
                ..Default::default()
            },
        );
        // `logic` reads the close request from the frame's input.
        let mut output = self.ctx.run_ui(raw, |ui| {
            self.model.logic(ui.ctx());
            self.model.ui(ui);
        });
        output.textures_delta.clear();
        self.commands.extend(viewport_commands(&output));
        output
    }
}

fn version(bytes: &[u8]) -> FileVersion {
    FileVersion::of_contents(bytes, None)
}

fn dirty(path: &str) -> UnsavedEdits {
    let mut state = UnsavedEdits::new(PathBuf::from(path));
    state.edited(true);
    state
}

// ── The state machine ───────────────────────────────────────────────────────

#[test]
fn a_document_without_unsaved_edits_lets_every_action_through() {
    for intent in [
        Intent::Close,
        Intent::OpenFile(PathBuf::from("/w/other.txt")),
        Intent::Refresh,
        Intent::CloseTab,
    ] {
        let mut clean = UnsavedEdits::new(PathBuf::from("/w/a.txt"));
        assert_eq!(clean.request(intent.clone()), Effect::Proceed(intent));
        assert!(clean.prompt().is_none());
    }
}

#[test]
fn closing_with_unsaved_edits_asks_and_each_choice_does_what_it_says() {
    // Cancel leaves everything unchanged.
    let mut state = dirty("/w/a.txt");
    assert_eq!(state.request(Intent::Close), Effect::None);
    assert_eq!(state.prompt(), Some(&Intent::Close));
    assert_eq!(state.choose(Choice::Cancel), Effect::None);
    assert!(state.prompt().is_none());
    assert!(state.is_dirty());
    assert!(state.notice().is_none());

    // Save writes, and closes only once the write succeeded.
    assert_eq!(state.request(Intent::Close), Effect::None);
    assert_eq!(
        state.choose(Choice::Save),
        Effect::Save { overwrite: false }
    );
    assert!(state.is_saving());
    assert_eq!(
        state.save_finished(SaveOutcome::Saved { still_dirty: false }),
        Effect::Proceed(Intent::Close)
    );
    assert!(!state.is_dirty());

    // Don't Save discards and continues without writing.
    state.edited(true);
    assert_eq!(state.request(Intent::Close), Effect::None);
    assert_eq!(
        state.choose(Choice::DontSave),
        Effect::Discard(Intent::Close)
    );
    assert!(!state.is_dirty());
    assert!(state.prompt().is_none());
}

#[test]
fn selecting_another_file_with_unsaved_edits_asks_first() {
    let other = Intent::OpenFile(PathBuf::from("/w/other.txt"));
    let mut state = dirty("/w/a.txt");

    assert_eq!(state.request(other.clone()), Effect::None);
    assert_eq!(state.prompt(), Some(&other));
    assert_eq!(state.choose(Choice::Cancel), Effect::None);
    assert!(
        state.is_dirty(),
        "Cancel keeps the original document's edits"
    );

    assert_eq!(state.request(other.clone()), Effect::None);
    assert_eq!(
        state.choose(Choice::DontSave),
        Effect::Discard(other.clone())
    );
    state.edited(true);
    assert_eq!(state.request(other.clone()), Effect::None);
    state.choose(Choice::Save);
    assert_eq!(
        state.save_finished(SaveOutcome::Saved { still_dirty: false }),
        Effect::Proceed(other)
    );
}

#[test]
fn a_failed_save_in_the_prompt_cancels_the_action_and_keeps_the_edits() {
    let mut state = dirty("/w/a.txt");
    state.request(Intent::Close);
    state.choose(Choice::Save);

    let effect = state.save_finished(SaveOutcome::Failed("disk full".to_owned()));

    assert_eq!(effect, Effect::None, "the pending close is cancelled");
    assert!(state.is_dirty());
    assert!(state.prompt().is_none());
    assert!(!state.is_saving());
    assert_eq!(
        state.notice(),
        Some(&Notice::SaveFailed("disk full".to_owned()))
    );
    // Dismissing the failure does not forget the edits.
    state.notice_action(NoticeAction::Dismiss);
    assert!(state.notice().is_none());
    assert!(state.is_dirty());
}

#[test]
fn a_conflicting_save_in_the_prompt_cancels_the_action_and_asks_to_overwrite() {
    let mut state = dirty("/w/a.txt");
    state.request(Intent::Refresh);
    state.choose(Choice::Save);

    assert_eq!(state.save_finished(SaveOutcome::Conflict), Effect::None);
    assert_eq!(state.notice(), Some(&Notice::Conflict));
    assert!(state.is_dirty(), "the edits are kept");

    // Overwrite writes the document and does not resume the cancelled action.
    assert_eq!(
        state.notice_action(NoticeAction::Overwrite),
        Effect::Save { overwrite: true }
    );
    assert_eq!(
        state.save_finished(SaveOutcome::Saved { still_dirty: false }),
        Effect::None
    );
    assert!(!state.is_dirty());
    assert!(state.notice().is_none());
}

#[test]
fn closing_the_tab_with_unsaved_edits_asks_first_and_continues_after_a_save() {
    let mut state = dirty("/w/a.txt");
    assert_eq!(state.request(Intent::CloseTab), Effect::None);
    assert_eq!(state.prompt(), Some(&Intent::CloseTab));
    state.choose(Choice::Save);
    assert_eq!(
        state.save_finished(SaveOutcome::Saved { still_dirty: false }),
        Effect::Proceed(Intent::CloseTab)
    );
}

#[test]
fn an_action_requested_while_a_prompt_or_save_is_open_is_ignored() {
    let mut state = dirty("/w/a.txt");
    state.request(Intent::Close);
    assert_eq!(
        state.request(Intent::OpenFile(PathBuf::from("/w/b.txt"))),
        Effect::None
    );
    assert_eq!(state.prompt(), Some(&Intent::Close), "the first ask stands");

    state.choose(Choice::Save);
    assert_eq!(state.request(Intent::Refresh), Effect::None);
    assert_eq!(state.save_requested(), Effect::None, "one save at a time");
}

#[test]
fn the_save_control_saves_only_a_dirty_document() {
    let mut state = UnsavedEdits::new(PathBuf::from("/w/a.txt"));
    assert_eq!(state.save_requested(), Effect::None);
    state.edited(true);
    assert_eq!(state.save_requested(), Effect::Save { overwrite: false });
    assert_eq!(
        state.save_finished(SaveOutcome::Saved { still_dirty: true }),
        Effect::None
    );
    assert!(
        state.is_dirty(),
        "text typed during the save is still unsaved"
    );
}

#[test]
fn a_disk_change_while_editing_keeps_the_edits_and_offers_reload_or_keep() {
    let mut state = dirty("/w/a.txt");
    let changed = version(b"changed elsewhere");

    assert_eq!(state.disk_changed(Some(changed.clone())), Effect::None);
    assert_eq!(state.notice(), Some(&Notice::DiskChanged));
    assert!(state.is_dirty());

    // Keep my edits keeps them, and the same disk version is not announced again.
    assert_eq!(state.notice_action(NoticeAction::KeepMyEdits), Effect::None);
    assert!(state.notice().is_none());
    assert!(state.is_dirty());
    assert_eq!(state.disk_changed(Some(changed)), Effect::None);
    assert!(state.notice().is_none(), "already acknowledged");

    // A further change is announced again.
    assert_eq!(
        state.disk_changed(Some(version(b"changed again"))),
        Effect::None
    );
    assert_eq!(state.notice(), Some(&Notice::DiskChanged));

    // Reload discards the edits and loads the disk version.
    assert_eq!(state.notice_action(NoticeAction::Reload), Effect::Reload);
    assert!(!state.is_dirty());
    assert!(state.notice().is_none());
}

#[test]
fn a_disk_change_under_a_clean_document_just_reloads() {
    let mut clean = UnsavedEdits::new(PathBuf::from("/w/a.txt"));
    assert_eq!(clean.disk_changed(Some(version(b"new"))), Effect::Reload);
    assert!(clean.notice().is_none());
}

#[test]
fn save_after_a_disk_change_asks_before_overwriting() {
    let mut state = dirty("/w/a.txt");
    state.disk_changed(Some(version(b"theirs")));
    state.notice_action(NoticeAction::KeepMyEdits);

    assert_eq!(state.save_requested(), Effect::Save { overwrite: false });
    assert_eq!(state.save_finished(SaveOutcome::Conflict), Effect::None);
    assert_eq!(state.notice(), Some(&Notice::Conflict));

    // Cancel writes nothing and keeps the edits.
    assert_eq!(
        state.notice_action(NoticeAction::CancelOverwrite),
        Effect::None
    );
    assert!(state.notice().is_none());
    assert!(state.is_dirty());

    // Overwrite writes.
    assert_eq!(state.save_requested(), Effect::Save { overwrite: false });
    state.save_finished(SaveOutcome::Conflict);
    assert_eq!(
        state.notice_action(NoticeAction::Overwrite),
        Effect::Save { overwrite: true }
    );
}

#[test]
fn a_file_deleted_on_disk_keeps_the_edits_and_a_save_recreates_it() {
    let mut state = dirty("/w/a.txt");

    assert_eq!(state.file_deleted(), Effect::None);
    assert_eq!(state.notice(), Some(&Notice::Deleted));
    assert!(state.is_dirty());

    assert_eq!(state.save_requested(), Effect::Save { overwrite: false });
    assert_eq!(
        state.save_finished(SaveOutcome::Saved { still_dirty: false }),
        Effect::None
    );
    assert!(state.notice().is_none(), "the file exists again");
    assert!(!state.is_dirty());
}

#[test]
fn refresh_with_unsaved_edits_asks_first_and_cancel_keeps_them() {
    let mut state = dirty("/w/a.txt");
    assert_eq!(state.request(Intent::Refresh), Effect::None);
    assert_eq!(state.prompt(), Some(&Intent::Refresh));
    assert_eq!(state.choose(Choice::Cancel), Effect::None);
    assert!(state.is_dirty());

    state.request(Intent::Refresh);
    assert_eq!(
        state.choose(Choice::DontSave),
        Effect::Discard(Intent::Refresh)
    );
}

#[test]
fn renaming_or_moving_the_file_or_its_folder_follows_the_new_path() {
    let mut state = dirty("/w/src/lib/mod.rs");

    assert!(state.retarget(
        Path::new("/w/src/lib/mod.rs"),
        Path::new("/w/src/lib/main.rs")
    ));
    assert_eq!(state.path(), Path::new("/w/src/lib/main.rs"));
    assert!(state.is_dirty(), "the edits are kept");

    assert!(state.retarget(Path::new("/w/src/lib"), Path::new("/w/other/lib")));
    assert_eq!(state.path(), Path::new("/w/other/lib/main.rs"));

    assert!(
        !state.retarget(Path::new("/w/src"), Path::new("/w/moved")),
        "an unrelated path leaves the document alone"
    );
    assert!(
        !state.retarget(Path::new("/w/other/li"), Path::new("/w/x")),
        "a path prefix that is not a folder of the file is not a parent"
    );
    assert_eq!(state.path(), Path::new("/w/other/lib/main.rs"));
}

#[test]
fn deleting_the_file_or_a_folder_above_it_warns_only_while_there_are_edits() {
    let state = dirty("/w/src/lib/mod.rs");
    assert!(state.edits_lost_by_deleting(Path::new("/w/src/lib/mod.rs")));
    assert!(state.edits_lost_by_deleting(Path::new("/w/src/lib")));
    assert!(state.edits_lost_by_deleting(Path::new("/w/src")));
    assert!(!state.edits_lost_by_deleting(Path::new("/w/src/li")));
    assert!(!state.edits_lost_by_deleting(Path::new("/w/other")));

    let clean = UnsavedEdits::new(PathBuf::from("/w/src/lib/mod.rs"));
    assert!(!clean.edits_lost_by_deleting(Path::new("/w/src")));
}

// ── The file view ───────────────────────────────────────────────────────────

fn note_pair() -> (tempfile::TempDir, PathBuf, PathBuf, PaneHarness) {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(
        temp.path(),
        "ws",
        &[("a.txt", b"alpha\n"), ("b.txt", b"beta\n")],
    );
    let a = root.join("a.txt");
    let b = root.join("b.txt");
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    harness.open(&a);
    (temp, a, b, harness)
}

fn edit(harness: &mut PaneHarness, text: &str) {
    harness.focus_editor();
    harness.type_text(text);
    harness.settle();
}

fn click_prompt(harness: &mut PaneHarness, choice: Choice) {
    harness.pane.answer_prompt(choice);
    harness.settle();
}

#[test]
fn the_close_control_asks_and_each_choice_acts() {
    let (_temp, a, _b, mut harness) = note_pair();
    edit(&mut harness, "one");

    // Cancel.
    harness.click_action(PreviewAction::Close);
    assert_eq!(harness.pane.prompt_intent(), Some(&Intent::Close));
    assert_eq!(harness.last_action, PreviewUiAction::None);
    click_prompt(&mut harness, Choice::Cancel);
    assert!(harness.pane.prompt_intent().is_none());
    assert_eq!(harness.pane.editor_text(), Some("alpha\none"));
    assert!(harness.pane.preview_path().is_some());
    assert_eq!(fs::read(&a).unwrap(), b"alpha\n");

    // Save writes the file and returns to the terminal.
    harness.click_action(PreviewAction::Close);
    let closes = harness.closes;
    harness.pane.answer_prompt(Choice::Save);
    harness.pump_until(|harness| harness.closes > closes);
    assert_eq!(fs::read(&a).unwrap(), b"alpha\none");
    assert!(harness.pane.preview_path().is_none());

    // Don't Save returns to the terminal without writing.
    harness.open(&a);
    edit(&mut harness, "two");
    harness.click_action(PreviewAction::Close);
    let closes = harness.closes;
    harness.pane.answer_prompt(Choice::DontSave);
    harness.pump_until(|harness| harness.closes > closes);
    assert_eq!(fs::read(&a).unwrap(), b"alpha\none", "nothing was written");
}

#[test]
fn selecting_another_file_asks_first_and_cancel_keeps_the_document() {
    let (_temp, a, b, mut harness) = note_pair();
    edit(&mut harness, "!");

    harness.pane.open_preview(b.clone());
    harness.settle();
    assert_eq!(
        harness.pane.prompt_intent(),
        Some(&Intent::OpenFile(b.clone()))
    );
    assert_eq!(harness.pane.preview_path(), Some(a.as_path()));
    click_prompt(&mut harness, Choice::Cancel);
    assert_eq!(harness.pane.preview_path(), Some(a.as_path()));
    assert_eq!(harness.pane.editor_text(), Some("alpha\n!"));

    // Don't Save replaces the document without writing.
    harness.pane.open_preview(b.clone());
    click_prompt(&mut harness, Choice::DontSave);
    harness.pump_until(|harness| harness.pane.editor_text() == Some("beta\n"));
    assert_eq!(harness.pane.preview_path(), Some(b.as_path()));
    assert_eq!(fs::read(&a).unwrap(), b"alpha\n");

    // Save writes first, then opens.
    harness.pane.open_preview(a.clone());
    harness.pump_until(|harness| harness.pane.editor_text() == Some("alpha\n"));
    edit(&mut harness, "saved");
    harness.pane.open_preview(b.clone());
    click_prompt(&mut harness, Choice::Save);
    harness.pump_until(|harness| harness.pane.editor_text() == Some("beta\n"));
    assert_eq!(fs::read(&a).unwrap(), b"alpha\nsaved");
}

#[test]
fn clicking_the_open_file_again_does_not_ask_and_keeps_the_edits() {
    let (_temp, a, _b, mut harness) = note_pair();
    edit(&mut harness, "x");
    harness.pane.open_preview(a);
    harness.settle();
    assert!(harness.pane.prompt_intent().is_none());
    assert_eq!(harness.pane.editor_text(), Some("alpha\nx"));
}

#[cfg(unix)]
#[test]
fn a_failed_save_in_the_prompt_cancels_the_action_in_the_file_view() {
    use std::os::unix::fs::PermissionsExt;

    let (_temp, a, b, mut harness) = note_pair();
    edit(&mut harness, "keep me");
    fs::set_permissions(&a, fs::Permissions::from_mode(0o444)).unwrap();
    if fs::OpenOptions::new().write(true).open(&a).is_ok() {
        return;
    }

    harness.pane.open_preview(b);
    click_prompt(&mut harness, Choice::Save);
    harness.wait_saved();
    harness.settle();

    assert!(harness.pane.prompt_intent().is_none());
    assert_eq!(harness.pane.preview_path(), Some(a.as_path()), "still open");
    assert_eq!(harness.pane.editor_text(), Some("alpha\nkeep me"));
    assert!(harness.pane.has_unsaved_edits());
    assert!(matches!(
        harness.pane.notice(),
        Some(Notice::SaveFailed(reason)) if reason.contains("read-only")
    ));
    let text = output_text(&harness.settle());
    assert!(text.contains("read-only"), "the reason is shown: {text:?}");
    assert_eq!(fs::read(&a).unwrap(), b"alpha\n");
}

#[test]
fn another_program_changing_the_file_shows_the_band_and_the_edits_stay() {
    let (_temp, a, _b, mut harness) = note_pair();
    edit(&mut harness, "mine");

    fs::write(&a, b"theirs, by someone else\n").unwrap();
    harness.pump_until(|harness| harness.pane.notice() == Some(&Notice::DiskChanged));

    let text = output_text(&harness.settle());
    assert!(text.contains("changed on disk"), "{text:?}");
    assert!(
        text.contains("Reload") && text.contains("Keep my edits"),
        "{text:?}"
    );
    assert_eq!(
        harness.pane.editor_text(),
        Some("alpha\nmine"),
        "edits are kept"
    );
    assert_eq!(harness.last_action, PreviewUiAction::None);

    // Keep my edits.
    harness.pane.answer_notice(NoticeAction::KeepMyEdits);
    harness.settle();
    assert!(harness.pane.notice().is_none());
    assert_eq!(harness.pane.editor_text(), Some("alpha\nmine"));

    // Save now asks before overwriting.
    harness.save_shortcut();
    harness.wait_saved();
    harness.pump_until(|harness| harness.pane.notice() == Some(&Notice::Conflict));
    let text = output_text(&harness.settle());
    assert!(text.contains("Overwrite"), "{text:?}");
    assert_eq!(
        fs::read(&a).unwrap(),
        b"theirs, by someone else\n",
        "nothing was written yet"
    );
    harness.pane.answer_notice(NoticeAction::CancelOverwrite);
    harness.settle();
    assert_eq!(fs::read(&a).unwrap(), b"theirs, by someone else\n");
    assert!(harness.pane.has_unsaved_edits());

    harness.save_shortcut();
    harness.pump_until(|harness| harness.pane.notice() == Some(&Notice::Conflict));
    harness.pane.answer_notice(NoticeAction::Overwrite);
    harness.wait_saved();
    harness.settle();
    assert_eq!(fs::read(&a).unwrap(), b"alpha\nmine");
    assert!(!harness.pane.has_unsaved_edits());
}

#[test]
fn reload_replaces_the_edits_with_the_disk_version() {
    let (_temp, a, _b, mut harness) = note_pair();
    edit(&mut harness, "mine");
    fs::write(&a, b"disk version\n").unwrap();
    harness.pump_until(|harness| harness.pane.notice() == Some(&Notice::DiskChanged));

    harness.pane.answer_notice(NoticeAction::Reload);
    harness.pump_until(|harness| harness.pane.editor_text() == Some("disk version\n"));
    assert!(!harness.pane.has_unsaved_edits());
    assert!(harness.pane.notice().is_none());
}

#[test]
fn a_file_deleted_while_editing_keeps_the_edits_and_a_save_recreates_it() {
    let (_temp, a, _b, mut harness) = note_pair();
    edit(&mut harness, "survives");

    fs::remove_file(&a).unwrap();
    harness.pump_until(|harness| harness.pane.notice() == Some(&Notice::Deleted));
    let text = output_text(&harness.settle());
    assert!(text.contains("no longer exists"), "{text:?}");
    assert_eq!(harness.pane.editor_text(), Some("alpha\nsurvives"));

    harness.save_shortcut();
    harness.wait_saved();
    harness.settle();
    assert_eq!(fs::read(&a).unwrap(), b"alpha\nsurvives");
    assert!(harness.pane.notice().is_none());
    assert!(!harness.pane.has_unsaved_edits());
}

#[test]
fn refresh_with_unsaved_edits_asks_before_reloading() {
    let (_temp, a, _b, mut harness) = note_pair();
    edit(&mut harness, "x");
    fs::write(&a, b"alpha, rewritten\n").unwrap();
    harness.pump_until(|harness| harness.pane.notice() == Some(&Notice::DiskChanged));
    harness.pane.answer_notice(NoticeAction::KeepMyEdits);

    harness.click_action(PreviewAction::Refresh);
    assert_eq!(harness.pane.prompt_intent(), Some(&Intent::Refresh));
    click_prompt(&mut harness, Choice::Cancel);
    assert_eq!(
        harness.pane.editor_text(),
        Some("alpha\nx"),
        "Cancel keeps the edits"
    );

    // F5 does the same from the text.
    harness.focus_editor();
    harness.key(Key::F5, Modifiers::NONE);
    assert_eq!(harness.pane.prompt_intent(), Some(&Intent::Refresh));
    click_prompt(&mut harness, Choice::DontSave);
    harness.pump_until(|harness| harness.pane.editor_text() == Some("alpha, rewritten\n"));
    assert!(!harness.pane.has_unsaved_edits());
}

#[test]
fn undo_cannot_bring_back_edits_that_were_discarded() {
    let (_temp, _a, _b, mut harness) = note_pair();
    harness.focus_editor();
    harness.type_text("x");
    harness.advance(2.0);
    harness.type_text("y");
    harness.advance(2.0);

    // Refresh, then Don't Save: the disk has not changed, so the same editor
    // goes on showing the file.
    harness.key(Key::F5, Modifiers::NONE);
    assert_eq!(harness.pane.prompt_intent(), Some(&Intent::Refresh));
    click_prompt(&mut harness, Choice::DontSave);
    harness
        .pump_until(|harness| !harness.pane.has_unsaved_edits() && !harness.pane.preview_loading());
    assert_eq!(harness.pane.editor_text(), Some("alpha\n"));

    harness.focus_editor();
    harness.key(Key::Z, COMMAND);
    harness.settle();
    assert_eq!(
        harness.pane.editor_text(),
        Some("alpha\n"),
        "undo does not restore what Don't Save threw away"
    );
    assert!(!harness.pane.has_unsaved_edits());
}

#[test]
fn renaming_the_open_file_or_its_folder_keeps_the_edits_and_the_next_save_follows() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "ws", &[("src/mod.rs", b"fn a() {}\n")]);
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    harness.open(&root.join("src/mod.rs"));
    edit(&mut harness, "// edit\n");

    let renamed = root.join("src/main.rs");
    fs::rename(root.join("src/mod.rs"), &renamed).unwrap();
    assert!(harness
        .pane
        .retarget_document(&root.join("src/mod.rs"), &renamed));
    let moved = root.join("lib/main.rs");
    fs::create_dir(root.join("lib")).unwrap();
    fs::rename(root.join("src"), root.join("lib/src")).unwrap();
    assert!(harness
        .pane
        .retarget_document(&root.join("src"), &root.join("lib/src")));
    let _ = moved;
    harness.settle();

    assert_eq!(
        harness.pane.preview_path(),
        Some(root.join("lib/src/main.rs").as_path())
    );
    assert!(harness.pane.has_unsaved_edits(), "the edits are kept");
    harness.save_shortcut();
    harness.wait_saved();
    assert_eq!(
        fs::read(root.join("lib/src/main.rs")).unwrap(),
        b"fn a() {}\n// edit\n"
    );
    assert!(
        !root.join("src").exists(),
        "nothing was written at the old path"
    );
}

#[test]
fn a_retarget_outside_the_root_or_through_dot_dot_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "ws", &[("a.txt", b"alpha\n")]);
    let outside = temp.path().join("evil.txt");
    let a = root.join("a.txt");
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    harness.open(&a);
    edit(&mut harness, "x");

    assert!(!harness.pane.retarget_document(&a, &outside));
    assert!(!harness
        .pane
        .retarget_document(&a, &root.join("sub").join("..").join("..").join("evil.txt")));
    assert_eq!(harness.pane.preview_path(), Some(a.as_path()));

    harness.save_shortcut();
    harness.wait_saved();
    assert_eq!(fs::read(&a).unwrap(), b"alpha\nx");
    assert!(!outside.exists());
}

#[test]
fn deleting_through_the_explorer_warns_about_unsaved_edits() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "ws", &[("src/a.rs", b"fn a() {}\n")]);
    let file = root.join("src/a.rs");
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    harness.open(&file);

    assert!(!harness.pane.delete_loses_unsaved_edits(&file), "clean");
    edit(&mut harness, "x");
    assert!(harness.pane.delete_loses_unsaved_edits(&file));
    assert!(harness.pane.delete_loses_unsaved_edits(&root.join("src")));
    assert!(!harness.pane.delete_loses_unsaved_edits(&root.join("other")));
}

// ── A document kept open across an automatic root change ────────────────────

/// Two roots, `a` holding the file the user edits and `b` the new root.
struct RootChange {
    _temp: tempfile::TempDir,
    a_root: PathBuf,
    b_root: PathBuf,
    kept: PathBuf,
}

fn root_change() -> RootChange {
    let temp = tempfile::tempdir().unwrap();
    let a_root = workspace(temp.path(), "a", &[("kept.txt", b"original\n")]);
    let b_root = workspace(temp.path(), "b", &[("other.txt", b"other\n")]);
    let kept = a_root.join("kept.txt");
    RootChange {
        _temp: temp,
        a_root,
        b_root,
        kept,
    }
}

/// The retained document of a pane that was showing `kept` under root a, moved
/// into a pane on root b the way an automatic root change does it.
fn after_root_change(change: &RootChange, edits: &str) -> PaneHarness {
    let mut before = PaneHarness::new(&change.a_root, 900.0, 600.0);
    before.open(&change.kept);
    if !edits.is_empty() {
        edit(&mut before, edits);
    }
    let retained = before
        .pane
        .detach_retained()
        .expect("a document with unsaved edits is kept");
    let mut pane = made_app::explorer_view::ExplorerPane::new(
        &change.b_root,
        made_explorer::root_switch::RootGeneration::new(1),
    );
    pane.adopt_retained(retained);
    let mut harness = PaneHarness::around(pane, 900.0, 600.0);
    harness.pump_until(|harness| harness.pane.is_root_ready());
    harness.settle();
    harness
}

#[test]
fn a_clean_document_is_cleared_by_a_root_change_unless_it_is_retained() {
    let change = root_change();
    let mut harness = PaneHarness::new(&change.a_root, 900.0, 600.0);
    harness.open(&change.kept);

    assert!(
        harness.pane.detach_retained().is_none(),
        "a clean file view is cleared by a root change"
    );
}

#[test]
fn an_automatic_root_change_keeps_the_unsaved_edits_and_saves_under_the_old_root() {
    let change = root_change();
    let mut harness = after_root_change(&change, "edited");

    assert_eq!(harness.pane.preview_path(), Some(change.kept.as_path()));
    assert_eq!(harness.pane.editor_text(), Some("original\nedited"));
    assert!(harness.pane.has_unsaved_edits());
    assert_eq!(
        harness.pane.root(),
        Some(change.b_root.as_path()),
        "the explorer shows the new root"
    );

    harness.save_shortcut();
    harness.wait_saved();
    harness.settle();

    assert_eq!(fs::read(&change.kept).unwrap(), b"original\nedited");
    assert!(
        !change.b_root.join("kept.txt").exists(),
        "nothing under the new root"
    );
    assert_eq!(
        fs::read(change.b_root.join("other.txt")).unwrap(),
        b"other\n"
    );
    // The file view stays open as a clean view of the original file.
    assert_eq!(harness.pane.preview_path(), Some(change.kept.as_path()));
    assert!(!harness.pane.has_unsaved_edits());
    assert!(harness.pane.is_retained());
    assert!(output_text(&harness.settle()).contains("kept.txt"));
}

#[test]
fn a_retained_document_keeps_refresh_copy_path_edits_and_later_root_changes() {
    let change = root_change();
    let mut harness = after_root_change(&change, "first");

    // Refresh and Don't Save: the file is reloaded from its original path.
    harness.click_action(PreviewAction::Refresh);
    assert_eq!(harness.pane.prompt_intent(), Some(&Intent::Refresh));
    click_prompt(&mut harness, Choice::DontSave);
    harness.pump_until(|harness| harness.pane.editor_text() == Some("original\n"));
    assert_eq!(harness.pane.preview_path(), Some(change.kept.as_path()));
    assert!(harness.pane.is_retained(), "the view stays open");

    // Copy path copies the original path.
    let card = harness.pane.preview_focus_id();
    harness.ctx.memory_mut(|memory| memory.request_focus(card));
    harness.settle();
    harness.key(
        Key::C,
        Modifiers {
            command: true,
            shift: true,
            ..Modifiers::NONE
        },
    );
    let copied = harness
        .copied_text()
        .expect("Copy path copies the path of the file");
    assert_eq!(Path::new(&copied), change.kept.as_path());

    // Edit and save again: the original path, nothing under the new root.
    edit(&mut harness, "second");
    harness.save_shortcut();
    harness.wait_saved();
    assert_eq!(fs::read(&change.kept).unwrap(), b"original\nsecond");
    assert!(!change.b_root.join("kept.txt").exists());

    // A later root change leaves the clean view open.
    let retained = harness
        .pane
        .detach_retained()
        .expect("a retained document survives every root change");
    let c_root = workspace(change._temp.path(), "c", &[("c.txt", b"c\n")]);
    let mut next = made_app::explorer_view::ExplorerPane::new(
        &c_root,
        made_explorer::root_switch::RootGeneration::new(2),
    );
    next.adopt_retained(retained);
    let mut harness = PaneHarness::around(next, 900.0, 600.0);
    harness.pump_until(|harness| harness.pane.is_root_ready());
    harness.settle();
    assert_eq!(harness.pane.preview_path(), Some(change.kept.as_path()));
    assert_eq!(harness.pane.editor_text(), Some("original\nsecond"));

    // Close returns to the terminal and drops the retained document.
    harness.click_action(PreviewAction::Close);
    assert_eq!(harness.last_action, PreviewUiAction::Close);
    assert!(harness.pane.preview_path().is_none());
    assert!(harness.pane.detach_retained().is_none());
}

#[test]
fn selecting_a_file_of_the_new_root_replaces_a_retained_document() {
    // Clean retained document: replaced without a prompt.
    let change = root_change();
    let mut harness = after_root_change(&change, "edited");
    harness.save_shortcut();
    harness.wait_saved();
    harness.settle();
    assert!(harness.pane.is_retained() && !harness.pane.has_unsaved_edits());
    let other = change.b_root.join("other.txt");
    harness.pane.open_preview(other.clone());
    harness.settle();
    assert!(harness.pane.prompt_intent().is_none());
    harness.pump_until(|harness| harness.pane.editor_text() == Some("other\n"));
    assert_eq!(harness.pane.preview_path(), Some(other.as_path()));
    assert!(!harness.pane.is_retained());

    // With unsaved edits: asks first, and Cancel keeps the retained document.
    let change = root_change();
    let mut harness = after_root_change(&change, "unsaved");
    let other = change.b_root.join("other.txt");
    harness.pane.open_preview(other.clone());
    harness.settle();
    assert_eq!(
        harness.pane.prompt_intent(),
        Some(&Intent::OpenFile(other.clone()))
    );
    click_prompt(&mut harness, Choice::Cancel);
    assert_eq!(harness.pane.preview_path(), Some(change.kept.as_path()));
    assert_eq!(harness.pane.editor_text(), Some("original\nunsaved"));
    assert!(harness.pane.is_retained());
}

#[test]
fn a_clean_retained_document_refreshes_within_a_second_of_a_disk_change() {
    let change = root_change();
    let mut harness = after_root_change(&change, "mine");
    harness.save_shortcut();
    harness.wait_saved();
    harness.settle();
    assert!(harness.pane.is_retained() && !harness.pane.has_unsaved_edits());
    // Let the events of this view's own save pass.
    for _ in 0..50 {
        harness.advance(0.05);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    // The file lives outside the new root's watcher: the view watches it itself.
    fs::write(&change.kept, b"rewritten by another program\n").unwrap();
    let started = std::time::Instant::now();
    harness
        .pump_until(|harness| harness.pane.editor_text() == Some("rewritten by another program\n"));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "refreshed within a second: {:?}",
        started.elapsed()
    );
    assert!(harness.pane.is_retained());
}

#[test]
fn a_retained_document_still_follows_disk_changes_of_its_original_file() {
    let change = root_change();
    let mut harness = after_root_change(&change, "mine");

    fs::write(&change.kept, b"changed elsewhere\n").unwrap();
    harness.pump_until(|harness| harness.pane.notice() == Some(&Notice::DiskChanged));
    harness.save_shortcut();
    harness.pump_until(|harness| harness.pane.notice() == Some(&Notice::Conflict));
    assert_eq!(
        fs::read(&change.kept).unwrap(),
        b"changed elsewhere\n",
        "the conflict rule applies to a retained document too"
    );
}

// ── Workspaces and the application ──────────────────────────────────────────

fn bash_available() -> bool {
    std::path::Path::new("/bin/bash").exists()
}

/// Open `root` as a workspace, open its first file and type `text` into it.
fn workspace_with_unsaved_edits(app: &mut AppHarness, root: &Path, text: &str) -> WorkspaceId {
    let id = app.open_workspace(root);
    edit_first_file(app, id, text);
    id
}

fn edit_first_file(app: &mut AppHarness, id: WorkspaceId, text: &str) {
    app.wait_ready(id);
    app.model.switch_workspace(id);
    app.open_row(id, 0);
    app.pump_until(|app| app.explorer(id).preview_document().is_some());
    let editor = app.explorer(id).editor_id();
    app.focus(editor);
    app.type_text(text);
    app.settle();
    assert!(app.explorer(id).has_unsaved_edits());
}

#[cfg(unix)]
#[test]
fn a_session_whose_tab_has_unsaved_edits_is_neither_stopped_nor_deleted() {
    if isolated("a_session_whose_tab_has_unsaved_edits_is_neither_stopped_nor_deleted") {
        return;
    }
    use made_remote::sessions::{DirectoryState, SessionList, SessionProgram, SessionRecord};
    use std::os::unix::fs::PermissionsExt;
    let bin = PathBuf::from(std::env::var_os("HOME").unwrap()).join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("opencode"), "#!/bin/sh\nexec sleep 600\n").unwrap();
    fs::set_permissions(bin.join("opencode"), fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let options =
        made_app::AppOptions::new().with_compatible_tuis(made_app::integrations::PRODUCT.to_vec());
    let picker = made_app::workspace::WorkspaceLaunch::waiting_for_picker();
    let model = made_app::AppModel::from_launch(picker, options);
    let mut app = AppHarness::new(model, 1280.0, 800.0);
    app.model.hold_local_sessions(SessionList {
        now_ms: 1_000_000,
        home: None,
        records: vec![SessionRecord {
            program: SessionProgram::OpenCode,
            id: "ses_1".to_owned(),
            title: Some("Edited".to_owned()),
            directory: root.display().to_string(),
            directory_state: DirectoryState::Ready,
            branch: None,
            created_ms: None,
            updated_ms: 1_000_000,
        }],
        truncated: false,
        failures: Vec::new(),
    });
    app.pump_until(|app| {
        app.model
            .screen_sessions()
            .is_some_and(|sessions| sessions.len() == 1)
    });
    app.model.screen_open_session(0);
    app.pump_until(|app| app.model.workspace_count() == 1);
    let id = app.model.active_workspace_id().unwrap();
    edit_first_file(&mut app, id, "edited");

    app.model.begin_new_workspace();
    app.settle();
    assert_eq!(app.model.screen_sessions().unwrap().active_len(), 1);
    assert!(app.model.screen_ask_delete_session(0));
    app.model.screen_answer_delete_session(true);
    app.settle();
    let error = app.model.screen_launch_error().expect("a reason");
    assert!(error.contains("unsaved edits"), "{error}");
    assert_eq!(app.model.screen_sessions().unwrap().len(), 1);
    assert!(app.explorer(id).has_unsaved_edits());
    assert!(app.workbench(id).terminal().unwrap().is_running());
}

fn pane_id(app: &AppHarness, id: WorkspaceId) -> String {
    app.workbench(id).pane_id().to_owned()
}

#[test]
fn switching_tabs_and_hiding_the_explorer_keep_unsaved_edits_without_asking() {
    if isolated("switching_tabs_and_hiding_the_explorer_keep_unsaved_edits_without_asking") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let b = workspace(temp.path(), "b", &[("b.txt", b"beta\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id_a = workspace_with_unsaved_edits(&mut app, &a, "edited");
    let id_b = app.open_workspace(&b);
    app.wait_ready(id_b);
    let before = (snapshot(&a), snapshot(&b));

    // Another tab and back, the explorer hidden and shown.
    app.model.switch_workspace(id_b);
    app.settle();
    app.model.switch_workspace(id_a);
    app.settle();
    app.click(top_workspace_action_id(id_a, "explorer"));
    app.settle();
    app.click(top_workspace_action_id(id_a, "explorer"));
    app.settle();
    for _ in 0..30 {
        app.render();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    assert!(
        app.explorer(id_a).prompt_intent().is_none(),
        "nothing was asked"
    );
    assert!(app.explorer(id_a).has_unsaved_edits());
    assert_eq!(app.explorer(id_a).editor_text(), Some("alpha\nedited"));
    assert_eq!(
        (snapshot(&a), snapshot(&b)),
        before,
        "no file was written, created, renamed or deleted"
    );
}

#[test]
fn closing_a_tab_with_unsaved_edits_asks_for_that_tabs_file() {
    if isolated("closing_a_tab_with_unsaved_edits_asks_for_that_tabs_file") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let b = workspace(temp.path(), "b", &[("b.txt", b"beta\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id_a = workspace_with_unsaved_edits(&mut app, &a, "one");
    let id_b = workspace_with_unsaved_edits(&mut app, &b, "two");

    // Closing the first tab, which is not the visible one, asks about its file.
    assert!(!app.model.close_workspace(id_a));
    app.settle();
    assert_eq!(app.model.active_workspace_id(), Some(id_a));
    assert_eq!(app.explorer(id_a).prompt_intent(), Some(&Intent::CloseTab));
    let text = output_text(&app.settle());
    assert!(text.contains("Save changes to a.txt?"), "{text:?}");
    assert!(
        app.model.workspace(id_b).is_some(),
        "the other tab is untouched"
    );

    // Cancel keeps the tab and its edits.
    let id = pane_id(&app, id_a);
    app.click(file_prompt_action_id(&id, "cancel"));
    app.settle();
    assert!(app.model.workspace(id_a).is_some());
    assert!(app.explorer(id_a).has_unsaved_edits());
    assert_eq!(fs::read(a.join("a.txt")).unwrap(), b"alpha\n");

    // Save writes the file and then closes the tab.
    assert!(!app.model.close_workspace(id_a));
    app.settle();
    app.click(file_prompt_action_id(&id, "save"));
    app.pump_until(|app| app.model.workspace(id_a).is_none());
    assert_eq!(fs::read(a.join("a.txt")).unwrap(), b"alpha\none");

    // Don't Save closes the other tab without writing.
    assert!(!app.model.close_workspace(id_b));
    app.settle();
    let id = pane_id(&app, id_b);
    app.click(file_prompt_action_id(&id, "dont-save"));
    app.pump_until(|app| app.model.workspace(id_b).is_none());
    assert_eq!(fs::read(b.join("b.txt")).unwrap(), b"beta\n");
}

#[test]
fn a_clean_tab_closes_without_asking() {
    if isolated("a_clean_tab_closes_without_asking") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(&a);
    app.wait_ready(id);
    app.open_row(id, 0);
    app.pump_until(|app| app.explorer(id).preview_document().is_some());
    assert!(
        app.model.close_workspace(id),
        "no unsaved edits, nothing to ask"
    );
}

#[test]
fn the_prompt_is_keyboard_operable_and_escape_is_cancel() {
    if isolated("the_prompt_is_keyboard_operable_and_escape_is_cancel") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = workspace_with_unsaved_edits(&mut app, &a, "x");
    app.click(app.explorer(id).preview_action_id(PreviewAction::Close));
    app.settle();
    assert_eq!(app.explorer(id).prompt_intent(), Some(&Intent::Close));

    // Escape is Cancel.
    app.key(Key::Escape, Modifiers::NONE);
    app.settle();
    assert!(app.explorer(id).prompt_intent().is_none());
    assert!(app.explorer(id).has_unsaved_edits());
    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Preview
    );

    // Save has focus when the dialog opens, so Enter saves and closes.
    app.click(app.explorer(id).preview_action_id(PreviewAction::Close));
    app.settle();
    let pane = pane_id(&app, id);
    assert_eq!(
        app.ctx.memory(|memory| memory.focused()),
        Some(file_prompt_action_id(&pane, "save"))
    );
    app.key(Key::Enter, Modifiers::NONE);
    app.pump_until(|app| app.workbench(id).left_surface() == made_app::LeftSurface::Terminal);
    assert_eq!(fs::read(a.join("a.txt")).unwrap(), b"alpha\nx");

    // Tab moves between the three controls.
    app.open_row(id, 0);
    app.pump_until(|app| app.explorer(id).preview_document().is_some());
    let editor = app.explorer(id).editor_id();
    app.focus(editor);
    app.type_text("y");
    app.settle();
    app.click(app.explorer(id).preview_action_id(PreviewAction::Close));
    app.settle();
    app.key(Key::Tab, Modifiers::NONE);
    app.settle();
    let focused = app.ctx.memory(|memory| memory.focused());
    assert!(
        [
            file_prompt_action_id(&pane, "dont-save"),
            file_prompt_action_id(&pane, "cancel")
        ]
        .contains(&focused.expect("a control has focus")),
        "Tab moves on to another control of the dialog"
    );
}

#[test]
fn an_automatic_root_change_keeps_the_document_and_its_save_under_the_old_root() {
    if isolated("an_automatic_root_change_keeps_the_document_and_its_save_under_the_old_root") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let b = workspace(temp.path(), "b", &[("b.txt", b"beta\n")]);
    let c = workspace(temp.path(), "c", &[("c.txt", b"gamma\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = workspace_with_unsaved_edits(&mut app, &a, "edited");

    app.shell(id, &format!("cd '{}'", b.display()));
    app.pump_until(|app| app.workbench(id).explorer_root() == Some(b.as_path()));
    app.settle();
    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Preview,
        "the file view stays open during the root change"
    );
    assert_eq!(
        app.explorer(id).preview_path(),
        Some(a.join("a.txt").as_path())
    );
    assert_eq!(app.explorer(id).editor_text(), Some("alpha\nedited"));

    app.key(Key::S, COMMAND);
    app.pump_until(|app| !app.explorer(id).has_unsaved_edits());
    assert_eq!(fs::read(a.join("a.txt")).unwrap(), b"alpha\nedited");
    assert!(
        !b.join("a.txt").exists(),
        "nothing was written under the new root"
    );
    assert_eq!(fs::read(b.join("b.txt")).unwrap(), b"beta\n");
    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Preview,
        "after the save the file view stays open as a clean view"
    );

    // A later root change leaves the clean view alone, and Close returns to
    // the terminal with the explorer on the latest root.
    app.shell(id, &format!("cd '{}'", c.display()));
    app.pump_until(|app| app.workbench(id).explorer_root() == Some(c.as_path()));
    app.settle();
    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Preview
    );
    assert_eq!(
        app.explorer(id).preview_path(),
        Some(a.join("a.txt").as_path())
    );
    app.click(app.explorer(id).preview_action_id(PreviewAction::Close));
    app.settle();
    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Terminal
    );
    assert_eq!(app.workbench(id).explorer_root(), Some(c.as_path()));
}

#[test]
fn a_clean_file_view_is_cleared_by_an_automatic_root_change() {
    if isolated("a_clean_file_view_is_cleared_by_an_automatic_root_change") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let b = workspace(temp.path(), "b", &[("b.txt", b"beta\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(&a);
    app.wait_ready(id);
    app.open_row(id, 0);
    app.pump_until(|app| app.explorer(id).preview_document().is_some());

    // A read of the file is still on its way when the root changes.
    fs::write(a.join("a.txt"), b"alpha, changed on disk\n").unwrap();
    app.click(app.explorer(id).preview_action_id(PreviewAction::Refresh));
    app.shell(id, &format!("cd '{}'", b.display()));
    app.pump_until(|app| app.workbench(id).explorer_root() == Some(b.as_path()));
    app.settle();

    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Terminal
    );
    assert!(app.explorer(id).preview_path().is_none());

    // The late read must not bring the old file back.
    for _ in 0..40 {
        app.render();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Terminal
    );
    assert!(app.explorer(id).preview_path().is_none());
    assert!(app.explorer(id).preview_document().is_none());
}

#[test]
fn the_quit_prompt_names_every_file_and_cancel_keeps_everything_open() {
    if isolated("the_quit_prompt_names_every_file_and_cancel_keeps_everything_open") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let b = workspace(temp.path(), "b", &[("b.txt", b"beta\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id_a = workspace_with_unsaved_edits(&mut app, &a, "one");
    let id_b = workspace_with_unsaved_edits(&mut app, &b, "two");

    app.request_window_close();
    assert!(
        app.close_cancelled(),
        "the window does not close over unsaved edits"
    );
    assert!(!app.window_closed());
    let text = output_text(&app.settle());
    for expected in [
        "Save changes before quitting?",
        "a.txt",
        "b.txt",
        "Save All",
        "Don't Save",
        "Cancel",
    ] {
        assert!(text.contains(expected), "missing {expected:?}: {text:?}");
    }

    app.click(quit_prompt_action_id("cancel"));
    app.settle();
    assert!(!app.model.quit_prompt_open());
    assert!(app.explorer(id_a).has_unsaved_edits());
    assert!(app.explorer(id_b).has_unsaved_edits());
    assert_eq!(fs::read(a.join("a.txt")).unwrap(), b"alpha\n");
    assert_eq!(fs::read(b.join("b.txt")).unwrap(), b"beta\n");
}

#[test]
fn save_all_saves_every_document_and_then_quits() {
    if isolated("save_all_saves_every_document_and_then_quits") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let b = workspace(temp.path(), "b", &[("b.txt", b"beta\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    workspace_with_unsaved_edits(&mut app, &a, "one");
    workspace_with_unsaved_edits(&mut app, &b, "two");
    app.request_window_close();
    app.settle();

    app.click(quit_prompt_action_id("save-all"));
    app.pump_until(|app| app.window_closed());
    assert_eq!(fs::read(a.join("a.txt")).unwrap(), b"alpha\none");
    assert_eq!(fs::read(b.join("b.txt")).unwrap(), b"beta\ntwo");
}

#[test]
fn dont_save_quits_without_writing() {
    if isolated("dont_save_quits_without_writing") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    workspace_with_unsaved_edits(&mut app, &a, "one");
    app.request_window_close();
    app.settle();

    app.click(quit_prompt_action_id("dont-save"));
    app.settle();
    assert!(app.window_closed(), "the window closes");
    assert_eq!(fs::read(a.join("a.txt")).unwrap(), b"alpha\n");
    assert!(!app.model.quit_prompt_open());
}

#[test]
fn a_failed_save_all_keeps_the_application_open() {
    if isolated("a_failed_save_all_keeps_the_application_open") {
        return;
    }
    if !bash_available() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
        let mut app = AppHarness::empty(1280.0, 800.0);
        let id = workspace_with_unsaved_edits(&mut app, &a, "one");
        fs::set_permissions(a.join("a.txt"), fs::Permissions::from_mode(0o444)).unwrap();
        if fs::OpenOptions::new()
            .write(true)
            .open(a.join("a.txt"))
            .is_ok()
        {
            return;
        }
        app.request_window_close();
        app.settle();
        app.click(quit_prompt_action_id("save-all"));
        for _ in 0..100 {
            app.render();
            assert!(
                !app.window_closed(),
                "the window must not close when a save failed"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.explorer(id).has_unsaved_edits());
        assert!(!app.model.quit_prompt_open());
        assert!(matches!(
            app.explorer(id).notice(),
            Some(Notice::SaveFailed(_))
        ));
        assert_eq!(fs::read(a.join("a.txt")).unwrap(), b"alpha\n");
    }
}

/// Move the workspace root out of the way until the revalidator reports it
/// unavailable, then move it back until it reports recovery.
fn root_goes_away_and_comes_back(app: &mut AppHarness, id: WorkspaceId, root: &Path) {
    let away = root.with_file_name("root-moved-away");
    app.workbench_mut(id)
        .set_shell_root_revalidation_interval(std::time::Duration::from_millis(25));
    fs::rename(root, &away).unwrap();
    app.pump_until(|app| app.explorer(id).root_unavailable().is_some());
    fs::rename(&away, root).unwrap();
    app.pump_until(|app| app.explorer(id).root_unavailable().is_none());
    app.settle();
}

#[test]
fn a_root_that_goes_away_and_comes_back_keeps_the_unsaved_edits() {
    if isolated("a_root_that_goes_away_and_comes_back_keeps_the_unsaved_edits") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = workspace_with_unsaved_edits(&mut app, &a, "edited");

    root_goes_away_and_comes_back(&mut app, id, &a);

    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Preview,
        "the file view stays open when the root recovers"
    );
    assert!(app.explorer(id).has_unsaved_edits());
    assert_eq!(app.explorer(id).editor_text(), Some("alpha\nedited"));
}

#[test]
fn a_root_that_goes_away_and_comes_back_keeps_a_clean_retained_document() {
    if isolated("a_root_that_goes_away_and_comes_back_keeps_a_clean_retained_document") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let b = workspace(temp.path(), "b", &[("b.txt", b"beta\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = workspace_with_unsaved_edits(&mut app, &a, "edited");
    app.shell(id, &format!("cd '{}'", b.display()));
    app.pump_until(|app| app.workbench(id).explorer_root() == Some(b.as_path()));
    app.key(Key::S, COMMAND);
    app.pump_until(|app| !app.explorer(id).has_unsaved_edits());
    assert!(app.explorer(id).is_retained());

    root_goes_away_and_comes_back(&mut app, id, &b);

    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Preview,
        "a clean retained document stays open when the root recovers"
    );
    assert_eq!(
        app.explorer(id).preview_path(),
        Some(a.join("a.txt").as_path())
    );
}

/// Type `cd` into the workspace's shell and wait for the explorer to follow.
fn change_root(app: &mut AppHarness, id: WorkspaceId, to: &Path) {
    app.shell(id, &format!("cd '{}'", to.display()));
    app.pump_until(|app| app.workbench(id).explorer_root() == Some(to));
    app.settle();
}

fn editor_has_focus(app: &AppHarness, id: WorkspaceId) -> bool {
    let editor = app.explorer(id).editor_id();
    app.ctx.memory(|memory| memory.has_focus(editor))
}

#[test]
fn an_automatic_root_change_keeps_the_focus_the_editor_had() {
    if isolated("an_automatic_root_change_keeps_the_focus_the_editor_had") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let b = workspace(temp.path(), "b", &[("b.txt", b"beta\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = workspace_with_unsaved_edits(&mut app, &a, "edited");
    assert!(editor_has_focus(&app, id));

    change_root(&mut app, id, &b);

    assert!(editor_has_focus(&app, id), "the editor kept its focus");
}

#[cfg(unix)]
#[test]
fn save_all_saves_a_document_that_still_shows_an_old_failure() {
    if isolated("save_all_saves_a_document_that_still_shows_an_old_failure") {
        return;
    }
    if !bash_available() {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = workspace_with_unsaved_edits(&mut app, &a, "one");
    fs::set_permissions(a.join("a.txt"), fs::Permissions::from_mode(0o444)).unwrap();
    if fs::OpenOptions::new()
        .write(true)
        .open(a.join("a.txt"))
        .is_ok()
    {
        return;
    }
    app.request_window_close();
    app.settle();
    app.click(quit_prompt_action_id("save-all"));
    app.pump_until(|app| matches!(app.explorer(id).notice(), Some(Notice::SaveFailed(_))));
    app.pump_until(|app| !app.model.quit_prompt_open());

    // The user fixes the permission; the failure is still on the tab.
    fs::set_permissions(a.join("a.txt"), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        app.explorer(id).notice(),
        Some(Notice::SaveFailed(_))
    ));
    app.request_window_close();
    app.settle();
    app.click(quit_prompt_action_id("save-all"));

    app.pump_until(|app| app.window_closed());
    assert_eq!(fs::read(a.join("a.txt")).unwrap(), b"alpha\none");
}

#[test]
fn save_all_saves_a_document_whose_own_prompt_is_open() {
    if isolated("save_all_saves_a_document_whose_own_prompt_is_open") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = workspace_with_unsaved_edits(&mut app, &a, "one");
    app.click(app.explorer(id).preview_action_id(PreviewAction::Close));
    app.settle();
    assert!(
        app.explorer(id).prompt_intent().is_some(),
        "the tab asks what to do with its edits"
    );
    app.request_window_close();
    app.settle();

    app.click(quit_prompt_action_id("save-all"));

    app.pump_until(|app| app.window_closed());
    assert_eq!(fs::read(a.join("a.txt")).unwrap(), b"alpha\none");
}

#[test]
fn typing_during_the_save_of_save_all_says_why_the_application_stays_open() {
    if isolated("typing_during_the_save_of_save_all_says_why_the_application_stays_open") {
        return;
    }
    if !bash_available() {
        return;
    }
    for _ in 0..20 {
        let temp = tempfile::tempdir().unwrap();
        let a = workspace(temp.path(), "a", &[("big.txt", b"alpha\n")]);
        let mut app = AppHarness::empty(1280.0, 800.0);
        let id = workspace_with_unsaved_edits(&mut app, &a, "one");
        app.request_window_close();
        app.settle();
        app.click(quit_prompt_action_id("save-all"));
        let saving = app.explorer(id).save_in_flight();

        // The document gets text while it is: the prompt keeps the keyboard, but
        // nothing else may be assumed about where an edit comes from.
        let editor = app.explorer(id).editor_id();
        app.ctx.memory_mut(|memory| memory.request_focus(editor));
        app.type_text("!");
        if !saving || app.explorer(id).editor_text() != Some("alpha\none!") {
            // The save ended before the text was typed: nothing was unsaved.
            app.settle();
            assert!(app.window_closed(), "a finished save closes the window");
            continue;
        }
        app.pump_until(|app| !app.explorer(id).save_in_flight());
        app.settle();

        assert!(
            !app.window_closed(),
            "the edit made during the save is unsaved"
        );
        assert!(app.explorer(id).has_unsaved_edits());
        assert!(
            app.model.quit_prompt_open() && !app.model.quit_is_saving(),
            "the prompt is back"
        );
        let note = app
            .model
            .quit_note()
            .expect("the prompt says what happened");
        assert!(note.contains("big.txt"), "{note:?}");
        let text = output_text(&app.settle());
        assert!(text.contains("while it was being saved"), "{text:?}");
        return;
    }
    panic!("every save ended before the text was typed");
}
