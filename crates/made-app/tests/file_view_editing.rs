//! Editable file view: the action set and shortcuts, the safe states carried
//! over from the read-only preview, and headless UI tests that drive real text
//! editing through egui (B2.1, B2.3).

mod file_view_harness;
mod private_home;
mod support;

use std::fs;
use std::io::Write;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Key, Modifiers};
use made_app::app::WorkspaceId;
use made_app::explorer_view::{
    document_text, preview_shortcut_action, PreviewAction, PreviewDocument, PreviewUiAction,
    PREVIEW_ACTIONS,
};
use made_app::media_view::SvgMode;
use made_app::unsaved::{Choice, Intent, Notice};
use made_app::Workbench;
use made_explorer::highlight::Highlighter;
use made_explorer::media::{FontFormat, ImageFormat, MediaKind};
use made_explorer::preview::{PreviewLoader, PREVIEW_SIZE_LIMIT};
use serde_json::{json, Value};
use tungstenite::{Message, WebSocket};

use file_view_harness::{
    isolated, output_text, pointer_button, snapshot, workspace, AppHarness, PaneHarness, COMMAND,
};

// ── Helpers only these tests use ────────────────────────────────────────────

impl PaneHarness {
    /// What a paste reads from the (fake) system clipboard.
    pub fn set_clipboard(&mut self, text: &str) {
        let text = text.to_owned();
        self.pane.set_paste_source(move || Some(text.clone()));
    }

    /// Put the editor's text cursor at `index` (a character offset).
    pub fn set_editor_cursor(&mut self, index: usize) {
        let id = self.pane.editor_id();
        let mut state = egui::TextEdit::load_state(&self.ctx, id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(index),
            )));
        state.store(&self.ctx, id);
        self.render();
    }

    pub fn editor_has_focus(&self) -> bool {
        let id = self.pane.editor_id();
        self.ctx.memory(|memory| memory.has_focus(id))
    }

    pub fn focused(&self) -> Option<egui::Id> {
        self.ctx.memory(|memory| memory.focused())
    }

    pub fn press(&mut self, key: egui::Key) -> egui::FullOutput {
        self.key(key, egui::Modifiers::NONE)
    }

    pub fn has_widget(&self, id: egui::Id) -> bool {
        self.ctx.read_response(id).is_some()
    }

    /// Select the whole text of the focused editor.
    pub fn select_all(&mut self) {
        self.key(egui::Key::A, COMMAND);
    }
}

impl AppHarness {
    /// Let the shell finish what it was just sent.
    pub fn shell_output_settles(&mut self, id: WorkspaceId) {
        let mut last = self.workbench(id).terminal().unwrap().output_bytes();
        let mut quiet = 0;
        let deadline = Instant::now() + Duration::from_secs(10);
        while quiet < 10 && Instant::now() < deadline {
            self.render();
            std::thread::sleep(Duration::from_millis(20));
            let now = self.workbench(id).terminal().unwrap().output_bytes();
            if now == last {
                quiet += 1;
            } else {
                quiet = 0;
                last = now;
            }
        }
    }
}

/// The color of the first painted section whose text contains `needle`.
pub fn section_color(output: &egui::FullOutput, needle: &str) -> Option<egui::Color32> {
    fn visit(shape: &egui::Shape, needle: &str) -> Option<egui::Color32> {
        match shape {
            egui::Shape::Text(text_shape) => {
                let job = &text_shape.galley.job;
                job.sections.iter().find_map(|section| {
                    let range = section.byte_range.start.0..section.byte_range.end.0;
                    job.text
                        .get(range)
                        .filter(|text| text.contains(needle))
                        .map(|_| section.format.color)
                })
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| visit(shape, needle)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|clipped| visit(&clipped.shape, needle))
}

/// Rectangle of the first painted text that contains `needle`.
pub fn text_rect(output: &egui::FullOutput, needle: &str) -> Option<egui::Rect> {
    fn visit(shape: &egui::Shape, needle: &str) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(text_shape) => text_shape
                .galley
                .job
                .text
                .contains(needle)
                .then(|| egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size())),
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| visit(shape, needle)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|clipped| visit(&clipped.shape, needle))
}

/// Every painted text with its position: `(top-left, text)`.
pub fn text_shapes(output: &egui::FullOutput) -> Vec<(egui::Pos2, String)> {
    fn visit(shape: &egui::Shape, found: &mut Vec<(egui::Pos2, String)>) {
        match shape {
            egui::Shape::Text(text_shape) => {
                found.push((text_shape.pos, text_shape.galley.job.text.clone()));
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, found);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut found);
    }
    found
}

/// The ends of the bridge a workspace's integration plugin would connect to.
pub struct FakePlugin {
    socket: WebSocket<TcpStream>,
}

impl FakePlugin {
    /// Connect to `workbench`'s bridge as its OpenCode plugin would.
    pub fn connect(workbench: &Workbench) -> Self {
        let content = workbench
            .terminal()
            .expect("terminal")
            .options()
            .env
            .iter()
            .find(|(key, _)| key == made_bridge::config::CONFIG_CONTENT_ENV)
            .expect("bridge config")
            .1
            .to_str()
            .expect("utf-8 config")
            .to_owned();
        let config: Value = serde_json::from_str(&content).unwrap();
        let options = config["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|entry| entry.get("options")?.get("made").cloned())
            .expect("bridge options");
        let url = options["bridgeUrl"].as_str().unwrap();
        let address = url
            .strip_prefix("ws://")
            .unwrap()
            .strip_suffix("/made")
            .unwrap();
        let stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let (socket, _) = tungstenite::client(url, stream).unwrap();
        let mut plugin = Self { socket };
        plugin.send(json!({"type":"hello", "protocolVersion":1, "token":options["token"], "paneId":options["paneId"], "pluginVersion":"test", "opencodeVersion":"2.1.4", "pid":123, "cwd":"/"}));
        assert_eq!(plugin.read()["type"], "welcome");
        plugin
    }

    fn send(&mut self, value: Value) {
        self.socket
            .send(Message::Text(value.to_string().into()))
            .unwrap();
    }

    fn read(&mut self) -> Value {
        for _ in 0..16 {
            if let Message::Text(text) = self.socket.read().unwrap() {
                let value: Value = serde_json::from_str(&text).unwrap();
                if value["type"] == "ping" {
                    self.send(json!({"type":"pong", "nonce":value["nonce"]}));
                } else {
                    return value;
                }
            }
        }
        panic!("too many control frames");
    }

    /// Report a session whose directory is `directory`.
    pub fn send_state(&mut self, revision: u64, directory: &Path) {
        self.send(json!({"type":"state", "revision":revision, "activeSessionID":"ui-session", "tabsEnabled":true,
        "sessions":[{"sessionID":"ui-session", "title":"Owned session", "active":true, "busy":false, "attention":false, "unread":false,
        "promptPulse":0, "renaming":false, "directory":directory, "subpath":null, "projectID":null}]}));
    }
}

// ── B2.1: the editing contract ──────────────────────────────────────────────

#[test]
fn the_action_set_includes_save_and_keeps_the_existing_actions() {
    assert_eq!(PREVIEW_ACTIONS.len(), 4);
    for action in [
        PreviewAction::Save,
        PreviewAction::Refresh,
        PreviewAction::CopyPath,
        PreviewAction::Close,
    ] {
        assert!(PREVIEW_ACTIONS.contains(&action), "{action:?}");
    }
    assert_eq!(PreviewAction::Save.label(), "Save");
    assert_eq!(PreviewAction::Refresh.label(), "Refresh");
    assert_eq!(PreviewAction::CopyPath.label(), "Copy path");
    assert_eq!(PreviewAction::Close.label(), "Close");
    for action in PREVIEW_ACTIONS {
        let label = action.label().to_ascii_lowercase();
        assert!(
            !label.contains("edit") && !label.contains("write") && !label.contains("delete"),
            "the file view exposes only Save, Refresh, Copy path and Close: {label}"
        );
    }
}

#[test]
fn the_save_shortcut_maps_to_save_only_while_the_file_view_is_visible() {
    let ctrl = Modifiers {
        ctrl: true,
        command: true,
        ..Modifiers::NONE
    };
    let cmd = Modifiers {
        mac_cmd: true,
        command: true,
        ..Modifiers::NONE
    };
    assert_eq!(
        preview_shortcut_action(Key::S, ctrl, true),
        Some(PreviewAction::Save)
    );
    assert_eq!(
        preview_shortcut_action(Key::S, cmd, true),
        Some(PreviewAction::Save)
    );
    assert_eq!(
        preview_shortcut_action(Key::S, COMMAND, true),
        Some(PreviewAction::Save)
    );

    // The terminal is the visible surface: Ctrl+S is the terminal's.
    assert_eq!(preview_shortcut_action(Key::S, ctrl, false), None);
    assert_eq!(preview_shortcut_action(Key::S, cmd, false), None);

    // Only the plain save chord: no bare S, no Ctrl on macOS, no other chord.
    assert_eq!(preview_shortcut_action(Key::S, Modifiers::NONE, true), None);
    let mac_ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::NONE
    };
    assert_eq!(preview_shortcut_action(Key::S, mac_ctrl, true), None);
    let shifted = Modifiers {
        shift: true,
        ..COMMAND
    };
    assert_eq!(preview_shortcut_action(Key::S, shifted, true), None);
    let alt = Modifiers {
        alt: true,
        ..COMMAND
    };
    assert_eq!(preview_shortcut_action(Key::S, alt, true), None);
}

#[test]
fn refresh_and_copy_path_shortcuts_keep_their_actions() {
    assert_eq!(
        preview_shortcut_action(Key::F5, Modifiers::NONE, true),
        Some(PreviewAction::Refresh)
    );
    assert_eq!(
        preview_shortcut_action(
            Key::C,
            Modifiers {
                command: true,
                shift: true,
                ..Modifiers::NONE
            },
            true
        ),
        Some(PreviewAction::CopyPath)
    );
    assert_eq!(preview_shortcut_action(Key::C, COMMAND, true), None);
    assert_eq!(
        preview_shortcut_action(Key::F5, Modifiers::NONE, false),
        None,
        "nothing is a file view shortcut while the terminal is visible"
    );
}

#[test]
fn loading_and_rendering_a_text_file_never_modifies_it() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("main.rs");
    let original = "fn main() {\n    println!(\"hello\");\n}\n";
    fs::write(&file, original).unwrap();
    let before = fs::read(&file).unwrap();

    let loader = PreviewLoader::new(temp.path()).unwrap();
    let preview = loader.load(&file);
    let highlighter = no_time_limit();
    let document = PreviewDocument::from_preview(preview, &highlighter);

    assert!(document.is_text());
    assert_eq!(document_text(&document), original.trim_end_matches('\n'));
    assert!(document.line_count() >= 3);
    assert_eq!(fs::read(&file).unwrap(), before, "loading wrote the file");
}

#[test]
fn binary_files_return_a_safe_message_and_no_content() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("image.bin");
    fs::write(&file, [0_u8, 1, 2, 3, 0, 4, 5]).unwrap();

    let loader = PreviewLoader::new(temp.path()).unwrap();
    let document = PreviewDocument::from_preview(loader.load(&file), &no_time_limit());

    assert!(!document.is_text());
    assert!(document.lines.is_empty());
    assert!(
        document
            .message
            .as_deref()
            .is_some_and(|message| message.contains("Binary")),
        "unexpected binary message: {:?}",
        document.message
    );
}

#[test]
fn oversized_files_return_a_size_message_and_no_content() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("large.txt");
    let handle = fs::File::create(&file).unwrap();
    handle.set_len(PREVIEW_SIZE_LIMIT + 1024).unwrap();
    drop(handle);

    let loader = PreviewLoader::new(temp.path()).unwrap();
    let preview = loader.load(&file);
    assert!(!preview.is_text());
    let document = PreviewDocument::from_preview(preview, &no_time_limit());

    assert!(document.lines.is_empty());
    let message = document.message.expect("size message");
    assert!(
        message.contains("limit") || message.contains("limited"),
        "{message}"
    );
    assert!(message.contains(&PREVIEW_SIZE_LIMIT.to_string()));
}

#[test]
fn invalid_utf8_and_missing_files_are_safe() {
    let temp = tempfile::tempdir().unwrap();
    let invalid = temp.path().join("invalid.txt");
    let mut file = fs::File::create(&invalid).unwrap();
    file.write_all(&[0xff, 0xfe, 0xfd]).unwrap();
    drop(file);

    let loader = PreviewLoader::new(temp.path()).unwrap();
    let highlighter = no_time_limit();
    let document = PreviewDocument::from_preview(loader.load(&invalid), &highlighter);
    assert!(!document.is_text());
    assert!(document.lines.is_empty());
    assert!(document
        .message
        .as_deref()
        .is_some_and(|message| message.contains("UTF-8")));

    let missing = temp.path().join("gone.txt");
    let document = PreviewDocument::from_preview(loader.load(&missing), &highlighter);
    assert!(!document.is_text());
    assert!(document.lines.is_empty());
    assert!(document
        .message
        .as_deref()
        .is_some_and(|message| message.contains("missing")));
}

// ── B2.3: headless UI tests ─────────────────────────────────────────────────

fn open_note(content: &[u8]) -> (tempfile::TempDir, std::path::PathBuf, PaneHarness) {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "ws", &[("note.txt", content)]);
    let file = root.join("note.txt");
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    harness.open(&file);
    (temp, file, harness)
}

#[test]
fn a_writable_text_file_opens_editable_with_a_disabled_save_and_no_read_only_label() {
    let (_temp, _file, mut harness) = open_note(b"hello\nworld\n");

    let text = output_text(&harness.render());
    for expected in ["EDITOR", "note.txt"] {
        assert!(text.contains(expected), "missing {expected:?} in {text:?}");
    }
    for action in [
        PreviewAction::Save,
        PreviewAction::Refresh,
        PreviewAction::Close,
    ] {
        assert!(
            harness.has_widget(harness.action_id(action)),
            "missing icon button for {action:?}"
        );
    }
    assert!(
        !text.contains("Copy path"),
        "the path is copied from the explorer's context menu: {text:?}"
    );
    assert!(text.contains("hello") && text.contains("world"), "{text:?}");
    assert!(
        !text.contains("read-only"),
        "a writable file shows no read-only label: {text:?}"
    );
    let save = harness.response(harness.action_id(PreviewAction::Save));
    assert!(
        !save.enabled(),
        "Save is disabled while the document is clean"
    );
    assert!(
        !harness.has_widget(harness.pane.unsaved_indicator_id()),
        "no unsaved-changes indicator while clean"
    );
    assert!(!harness.pane.has_unsaved_edits());
    assert_eq!(harness.pane.editor_text(), Some("hello\nworld\n"));
}

#[test]
fn the_unsaved_changes_dot_and_the_save_control_follow_the_edit_state() {
    let (_temp, file, mut harness) = open_note(b"start\n");
    harness.focus_editor();

    harness.type_text("x");
    assert!(harness.pane.has_unsaved_edits());
    harness.settle();
    assert!(
        harness.has_widget(harness.pane.unsaved_indicator_id()),
        "the dot appears after the first edit"
    );
    assert!(
        harness
            .response(harness.action_id(PreviewAction::Save))
            .enabled(),
        "Save is enabled while dirty"
    );

    // The dot is named by its tooltip, so the state never relies on color.
    let dot = harness.response(harness.pane.unsaved_indicator_id()).rect;
    harness.frame(vec![egui::Event::PointerMoved(dot.center())]);
    let mut shown = false;
    // The tooltip appears once the pointer has rested for a moment.
    for _ in 0..120 {
        if output_text(&harness.render()).contains("Unsaved changes") {
            shown = true;
            break;
        }
    }
    assert!(shown, "the dot's tooltip is `Unsaved changes`");

    harness.frame(vec![egui::Event::PointerMoved(egui::pos2(2.0, 590.0))]);
    harness.save_shortcut();
    harness.wait_saved();
    harness.settle();
    assert!(!harness.pane.has_unsaved_edits());
    assert!(
        !harness.has_widget(harness.pane.unsaved_indicator_id()),
        "the dot clears after the save"
    );
    assert!(!harness
        .response(harness.action_id(PreviewAction::Save))
        .enabled());
    assert_eq!(fs::read(&file).unwrap(), b"start\nx");

    harness.focus_editor();
    harness.type_text("y");
    harness.settle();
    assert!(harness.has_widget(harness.pane.unsaved_indicator_id()));
}

#[test]
fn the_save_shortcut_and_the_save_control_each_write_the_current_text() {
    let (_temp, file, mut harness) = open_note(b"hello\n");
    harness.focus_editor();

    harness.type_text("first");
    assert_eq!(
        fs::read(&file).unwrap(),
        b"hello\n",
        "typing writes nothing"
    );
    harness.save_shortcut();
    harness.wait_saved();
    assert_eq!(fs::read(&file).unwrap(), b"hello\nfirst");
    assert!(!harness.pane.has_unsaved_edits());

    harness.focus_editor();
    harness.type_text(" second");
    assert!(harness.pane.has_unsaved_edits());
    harness.click_action(PreviewAction::Save);
    harness.wait_saved();
    assert_eq!(fs::read(&file).unwrap(), b"hello\nfirst second");
    assert!(!harness.pane.has_unsaved_edits());

    // The shortcut saves wherever focus is inside the file view.
    harness.focus_editor();
    harness.type_text("!");
    harness.ctx.memory_mut(|memory| {
        let focus = memory.focused();
        if let Some(focus) = focus {
            memory.surrender_focus(focus);
        }
    });
    harness.render();
    harness.save_shortcut();
    harness.wait_saved();
    assert_eq!(fs::read(&file).unwrap(), b"hello\nfirst second!");
}

#[test]
fn nothing_is_written_without_an_explicit_save() {
    let (_temp, file, mut harness) = open_note(b"keep me\n");
    harness.focus_editor();
    harness.type_text("unsaved");

    for _ in 0..30 {
        harness.advance(10.0);
    }
    // Focus loss is not a trigger either.
    harness.ctx.memory_mut(|memory| {
        if let Some(focus) = memory.focused() {
            memory.surrender_focus(focus);
        }
    });
    for _ in 0..10 {
        harness.advance(60.0);
    }

    assert_eq!(fs::read(&file).unwrap(), b"keep me\n");
    assert!(harness.pane.has_unsaved_edits());
    assert!(!harness.pane.save_in_flight());
}

#[test]
fn saving_a_clean_document_writes_nothing() {
    let (_temp, file, mut harness) = open_note(b"clean\n");
    let before = fs::metadata(&file).unwrap().modified().unwrap();

    harness.focus_editor();
    harness.save_shortcut();
    harness.click_action(PreviewAction::Save);
    for _ in 0..10 {
        harness.render();
    }

    assert!(!harness.pane.save_in_flight());
    assert_eq!(fs::read(&file).unwrap(), b"clean\n");
    assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), before);
}

#[cfg(unix)]
#[test]
fn a_file_the_user_cannot_write_opens_read_only_with_no_save_path() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "ws", &[("locked.txt", b"read me\n")]);
    let file = root.join("locked.txt");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    if fs::OpenOptions::new().write(true).open(&file).is_ok() {
        return;
    }
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    harness.open(&file);

    let text = output_text(&harness.render());
    assert!(text.contains("read-only"), "{text:?}");
    assert!(text.contains("read me"), "{text:?}");
    assert!(
        !harness.has_widget(harness.action_id(PreviewAction::Save)),
        "no Save control for a read-only file"
    );
    harness.save_shortcut();
    harness.type_text("typed");
    for _ in 0..10 {
        harness.render();
    }
    assert!(!harness.pane.has_unsaved_edits());
    assert_eq!(fs::read(&file).unwrap(), b"read me\n");
}

/// A throw-away disk image attached at a temporary folder, to give a test a
/// filesystem that is read-only or full without touching a real one. macOS
/// only (`hdiutil`); `None` elsewhere, and the caller skips.
struct DiskImage {
    folder: tempfile::TempDir,
    mount: std::path::PathBuf,
    attached: bool,
}

impl DiskImage {
    fn create() -> Option<Self> {
        if !cfg!(target_os = "macos") {
            eprintln!("skipped: throw-away disk images need macOS hdiutil");
            return None;
        }
        let folder = tempfile::tempdir().unwrap();
        let created = std::process::Command::new("hdiutil")
            .args([
                "create", "-quiet", "-size", "2m", "-fs", "HFS+", "-volname", "madetest",
            ])
            .arg(folder.path().join("test.dmg"))
            .status();
        if !created.is_ok_and(|status| status.success()) {
            eprintln!("skipped: hdiutil could not create a disk image");
            return None;
        }
        let mount = folder.path().join("mount");
        fs::create_dir(&mount).unwrap();
        let mut image = Self {
            folder,
            mount,
            attached: false,
        };
        image.attach(false).then_some(image)
    }

    fn attach(&mut self, read_only: bool) -> bool {
        let mut command = std::process::Command::new("hdiutil");
        command.args(["attach", "-quiet", "-nobrowse", "-noverify"]);
        if read_only {
            command.arg("-readonly");
        }
        let attached = command
            .arg("-mountpoint")
            .arg(&self.mount)
            .arg(self.folder.path().join("test.dmg"))
            .status()
            .is_ok_and(|status| status.success());
        self.attached = attached;
        if !attached {
            eprintln!("skipped: hdiutil could not attach the disk image");
        }
        attached
    }

    fn detach(&mut self) {
        if self.attached {
            let _ = std::process::Command::new("hdiutil")
                .args(["detach", "-quiet", "-force"])
                .arg(&self.mount)
                .status();
            self.attached = false;
        }
    }

    /// The mounted folder, as the app sees it.
    fn root(&self) -> std::path::PathBuf {
        self.mount.canonicalize().unwrap()
    }
}

impl Drop for DiskImage {
    fn drop(&mut self) {
        self.detach();
    }
}

#[test]
fn a_file_on_a_read_only_filesystem_opens_read_only_with_no_save_path() {
    let Some(mut image) = DiskImage::create() else {
        return;
    };
    fs::write(image.root().join("fixed.txt"), b"read me\n").unwrap();
    image.detach();
    if !image.attach(true) {
        return;
    }
    let root = image.root();
    let file = root.join("fixed.txt");
    assert!(
        fs::OpenOptions::new().write(true).open(&file).is_err(),
        "the image is mounted read-only"
    );
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    harness.open(&file);

    let text = output_text(&harness.render());
    assert!(text.contains("read-only"), "{text:?}");
    assert!(text.contains("read me"), "{text:?}");
    assert!(
        !harness.has_widget(harness.action_id(PreviewAction::Save)),
        "no Save control on a read-only filesystem"
    );
    harness.save_shortcut();
    harness.type_text("typed");
    for _ in 0..10 {
        harness.render();
    }
    assert!(!harness.pane.has_unsaved_edits());
    assert_eq!(fs::read(&file).unwrap(), b"read me\n");
}

#[test]
fn a_save_to_a_full_filesystem_fails_clearly_and_keeps_the_edits() {
    use std::io::Write;

    let Some(image) = DiskImage::create() else {
        return;
    };
    let root = image.root();
    let file = root.join("note.txt");
    fs::write(&file, b"alpha\n").unwrap();
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    harness.open(&file);
    harness.focus_editor();
    harness.type_text(&"edited line of text\n".repeat(200));
    harness.settle();
    assert!(harness.pane.has_unsaved_edits());

    // The disk fills up before the user saves.
    let mut filler = fs::File::create(root.join("filler.bin")).unwrap();
    for chunk in [vec![0_u8; 64 * 1024], vec![0_u8; 512], vec![0_u8; 1]] {
        while filler.write_all(&chunk).is_ok() && filler.flush().is_ok() {}
    }
    drop(filler);

    harness.save_shortcut();
    harness.wait_saved();
    harness.pump_until(|harness| matches!(harness.pane.notice(), Some(Notice::SaveFailed(_))));

    let Some(Notice::SaveFailed(reason)) = harness.pane.notice() else {
        unreachable!("waited for the failure");
    };
    assert!(
        reason.to_lowercase().contains("space"),
        "the reason says why: {reason:?}"
    );
    assert_eq!(fs::read(&file).unwrap(), b"alpha\n", "the file is intact");
    assert!(harness.pane.has_unsaved_edits(), "the edits are kept");
    assert!(harness
        .pane
        .editor_text()
        .is_some_and(|text| text.starts_with("alpha\nedited line")));
    let leftovers: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("made-save"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "no temporary file is left: {leftovers:?}"
    );
}

#[test]
fn tab_inserts_a_tab_and_escape_moves_focus_to_the_card_without_closing() {
    let (_temp, _file, mut harness) = open_note(b"x\n");
    harness.focus_editor();
    assert!(harness.editor_has_focus());

    harness.press(Key::Tab);
    assert!(
        harness
            .pane
            .editor_text()
            .is_some_and(|text| text.contains('\t')),
        "Tab inserts a tab character: {:?}",
        harness.pane.editor_text()
    );
    assert!(harness.editor_has_focus(), "Tab does not move focus away");

    harness.press(Key::Escape);
    harness.render();
    assert_eq!(
        harness.focused(),
        Some(harness.pane.preview_focus_id()),
        "Escape moves focus from the text to the file view card"
    );
    assert!(
        harness.pane.preview_path().is_some() && harness.last_action == PreviewUiAction::None,
        "Escape does not close the file view"
    );

    harness.press(Key::Tab);
    harness.render();
    let header_actions = [
        PreviewAction::Save,
        PreviewAction::Refresh,
        PreviewAction::Close,
    ]
    .map(|action| harness.action_id(action));
    assert!(
        harness
            .focused()
            .is_some_and(|focused| header_actions.contains(&focused)),
        "the next Tab focuses a header action, got {:?}",
        harness.focused()
    );
}

#[test]
fn the_compact_header_keeps_save_and_close_visible_with_unsaved_edits() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(
        temp.path(),
        "ws",
        &[("a-longer-file-name.rs", b"fn a() {}\n")],
    );
    let file = root.join("a-longer-file-name.rs");
    // The left card of a 720x480 window: the window less the 288pt explorer.
    let mut harness = PaneHarness::new(&root, 420.0, 480.0);
    harness.layout = made_app::theme::Layout::for_window(720.0, 480.0);
    harness.open(&file);
    harness.focus_editor();
    harness.type_text("x");
    harness.settle();
    let output = harness.render();

    let header = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(420.0, harness.layout.card_header_height),
    );
    let save = harness
        .response(harness.action_id(PreviewAction::Save))
        .rect;
    let close = harness
        .response(harness.action_id(PreviewAction::Close))
        .rect;
    let dot = harness.response(harness.pane.unsaved_indicator_id()).rect;
    for (name, rect) in [("Save", save), ("Close", close), ("dot", dot)] {
        assert!(
            header.contains_rect(rect),
            "{name} {rect:?} is clipped by the header {header:?}"
        );
    }
    assert!(save.right() <= close.left() + 0.5, "Save and Close overlap");
    assert!(
        dot.right() <= save.left(),
        "the dot sits before the actions"
    );
    let name = text_rect(&output, ".rs").expect("the file name is painted");
    assert!(header.contains_rect(name), "the file name is clipped");
    assert!(name.right() <= save.left() + 0.5, "the name overlaps Save");

    let refresh = harness
        .response(harness.action_id(PreviewAction::Refresh))
        .rect;
    assert!(
        header.contains_rect(refresh) && name.right() <= refresh.left() + 0.5,
        "Refresh {refresh:?} is clipped or overlaps the name {name:?}"
    );
    assert!(
        !harness.has_widget(harness.action_id(PreviewAction::Refresh).with("menu")),
        "no overflow menu is left"
    );
}

#[test]
fn clipboard_cut_copy_and_paste_work_inside_the_editor() {
    let (_temp, _file, mut harness) = open_note(b"alpha beta\n");
    harness.focus_editor();
    harness.select_all();

    harness.key(Key::C, COMMAND);
    let copied = harness.copied_text();
    assert_eq!(
        copied.as_deref(),
        Some("alpha beta\n"),
        "Cmd/Ctrl+C copies the selection"
    );
    assert!(!harness.pane.has_unsaved_edits(), "copy edits nothing");

    harness.key(Key::X, COMMAND);
    assert_eq!(
        harness.pane.editor_text(),
        Some(""),
        "Cmd/Ctrl+X cuts the selection"
    );
    assert!(harness.pane.has_unsaved_edits());

    harness.set_clipboard("from the clipboard");
    harness.key(Key::V, COMMAND);
    assert_eq!(
        harness.pane.editor_text(),
        Some("from the clipboard"),
        "Cmd/Ctrl+V pastes the system clipboard"
    );

    // A paste event (for example from an input method) is handled natively.
    harness.frame(vec![egui::Event::Paste("!".to_owned())]);
    assert_eq!(harness.pane.editor_text(), Some("from the clipboard!"));
}

#[test]
fn the_clipboard_keys_do_nothing_while_the_editor_has_no_focus() {
    let (_temp, _file, mut harness) = open_note(b"keep\n");
    harness.focus_editor();
    harness.select_all();
    harness.ctx.memory_mut(|memory| {
        if let Some(focus) = memory.focused() {
            memory.surrender_focus(focus);
        }
    });
    harness.render();
    harness.set_clipboard("intruder");

    let output = harness.key(Key::X, COMMAND);
    harness.key(Key::V, COMMAND);

    assert_eq!(harness.pane.editor_text(), Some("keep\n"));
    assert!(!output
        .platform_output
        .commands
        .iter()
        .any(|command| matches!(command, egui::OutputCommand::CopyText(_))));
}

#[test]
fn undo_and_redo_step_through_the_edits_since_the_file_was_opened() {
    let (_temp, _file, mut harness) = open_note(b"base\n");
    harness.focus_editor();

    harness.type_text("one");
    harness.advance(2.0);
    harness.type_text(" two");
    harness.advance(2.0);
    assert_eq!(harness.pane.editor_text(), Some("base\none two"));

    harness.key(Key::Z, COMMAND);
    assert_eq!(harness.pane.editor_text(), Some("base\none"));
    harness.key(Key::Z, COMMAND);
    assert_eq!(harness.pane.editor_text(), Some("base\n"));
    assert!(
        !harness.pane.has_unsaved_edits(),
        "undoing back to the saved text leaves nothing unsaved"
    );
    harness.key(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!(harness.pane.editor_text(), Some("base\none"));
    assert!(harness.pane.has_unsaved_edits());
}

#[test]
fn keystrokes_show_at_once_and_the_colors_follow_the_highlighter() {
    let temp = tempfile::tempdir().unwrap();
    let source = b"fn main() {\n    let answer = 42;\n}\n";
    let root = workspace(temp.path(), "ws", &[("main.rs", source)]);
    let file = root.join("main.rs");
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    harness.open(&file);
    harness.pump_until(|harness| harness.pane.editor_highlight_is_current());
    let before = section_color(&harness.render(), "let").expect("let is painted");
    assert_ne!(
        Some(before),
        section_color(&harness.render(), "answer"),
        "the highlighter colors keywords apart from names"
    );

    // Open a block comment at the very top.
    harness.focus_editor();
    harness.set_editor_cursor(0);
    let output = harness.type_text("/*");
    assert!(
        output_text(&output).contains("/*fn main"),
        "the keystroke is on screen in the same frame"
    );
    assert!(
        !harness.pane.editor_highlight_is_current(),
        "the highlight for the new text has not arrived yet"
    );
    assert_eq!(
        section_color(&output, "let"),
        Some(before),
        "colors of untouched lines are kept while the highlighter catches up"
    );

    harness.pump_until(|harness| harness.pane.editor_highlight_is_current());
    let after = section_color(&harness.render(), "let").expect("let is still painted");
    assert_ne!(
        after, before,
        "the lines inside the new comment are recolored shortly after the edit"
    );
}

#[test]
fn a_clean_document_follows_the_disk_and_reports_a_deleted_file() {
    let (_temp, file, mut harness) = open_note(b"version one\n");

    // Another program rewrites the file.
    fs::write(&file, b"version two\n").unwrap();
    let started = std::time::Instant::now();
    harness.pump_until(|harness| harness.pane.editor_text() == Some("version two\n"));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "the document shows the new content within a second: {:?}",
        started.elapsed()
    );
    assert!(!harness.pane.has_unsaved_edits());
    assert!(output_text(&harness.settle()).contains("version two"));

    // Then deletes it.
    fs::remove_file(&file).unwrap();
    harness.pump_until(|harness| {
        harness
            .pane
            .preview_document()
            .is_some_and(|document| document.kind == made_explorer::preview::PreviewKind::Missing)
    });
    let text = output_text(&harness.settle());
    assert!(
        text.contains("File unavailable"),
        "the deletion shows an unavailable-file message: {text:?}"
    );
    assert!(harness.pane.editor_text().is_none(), "nothing is editable");
    assert_eq!(
        harness.last_action,
        PreviewUiAction::None,
        "the app stays usable"
    );
}

#[test]
fn binary_oversized_and_invalid_files_show_a_message_and_cannot_be_edited() {
    let temp = tempfile::tempdir().unwrap();
    let large = vec![b'a'; (PREVIEW_SIZE_LIMIT + 10) as usize];
    let root = workspace(
        temp.path(),
        "ws",
        &[
            ("data.bin", b"\x00\x01binary\x00".as_slice()),
            ("big.txt", large.as_slice()),
            ("latin1.txt", &[0x66, 0xe9, 0x80]),
        ],
    );
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    for (name, heading, detail) in [
        ("data.bin", "Binary file", "Binary file"),
        ("big.txt", "File too large", "2 MiB"),
        ("latin1.txt", "Unsupported text encoding", "UTF-8"),
    ] {
        let path = root.join(name);
        let before = fs::read(&path).unwrap();
        harness.open(&path);
        let text = output_text(&harness.settle());
        assert!(text.contains(heading), "{name}: {text:?}");
        assert!(text.contains(detail), "{name}: {text:?}");
        assert!(
            harness.pane.editor_text().is_none(),
            "{name} is not editable"
        );
        assert!(
            !harness.has_widget(harness.action_id(PreviewAction::Save)),
            "{name} has no Save control"
        );
        harness.type_text("typed");
        harness.save_shortcut();
        harness.settle();
        assert_eq!(fs::read(&path).unwrap(), before, "{name} was not written");
    }
}

#[test]
fn the_header_shows_no_age_counter_and_no_terminal_action() {
    let (_temp, file, mut harness) = open_note(b"a\n");
    for round in 0..3 {
        fs::write(&file, format!("changed {round}\n")).unwrap();
        harness.pump_until(|harness| {
            harness.pane.editor_text() == Some(format!("changed {round}\n").as_str())
        });
        harness.advance(30.0);
        let text = output_text(&harness.settle());
        for retired in ["updated", " ago", "Terminal"] {
            assert!(!text.contains(retired), "{retired:?} in {text:?}");
        }
        assert!(text.contains("note.txt"), "note.txt in {text:?}");
        for action in [
            PreviewAction::Save,
            PreviewAction::Refresh,
            PreviewAction::Close,
        ] {
            assert!(
                harness.has_widget(harness.action_id(action)),
                "missing {action:?} icon"
            );
        }
    }
}

#[test]
fn a_file_with_an_unknown_extension_is_shown_as_plain_editable_text() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "ws", &[("notes.zzunknown", b"just words\n")]);
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    harness.open(&root.join("notes.zzunknown"));
    let output = harness.settle();

    assert!(output_text(&output).contains("just words"));
    assert!(
        harness.pane.editor_text().is_some(),
        "plain text is editable"
    );
    assert!(harness.pane.editor_highlight_is_current());
}

// ── B2.3: the file view and the terminal ────────────────────────────────────

#[test]
fn the_file_view_keeps_the_terminal_running_and_its_input_isolated() {
    if isolated("the_file_view_keeps_the_terminal_running_and_its_input_isolated") {
        return;
    }
    if !std::path::Path::new("/bin/bash").exists() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "ws", &[("note.txt", b"fixture\n")]);
    let note = root.join("note.txt");
    let marker = temp.path().join("terminal-saw");
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(&root);
    app.wait_ready(id);
    // The terminal program records, as octal and characters, every line it is
    // sent. Ctrl+S is XOFF only while the terminal driver's flow control is on.
    app.shell(
        id,
        &format!(
            "stty -ixon; while IFS= read -r line; do printf '%s' \"$line\" | od -An -c >> '{}'; done",
            marker.display()
        ),
    );
    app.shell_output_settles(id);
    let pid = app.workbench(id).terminal().unwrap().pid();

    app.open_row(id, 0);
    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Preview
    );
    app.pump_until(|app| app.explorer(id).preview_document().is_some());
    let editor = app.explorer(id).editor_id();
    app.focus(editor);

    // Typing, Enter, select all, copy, Escape and the save shortcut while the
    // file view is selected.
    app.type_text("leaked");
    app.key(Key::Enter, Modifiers::NONE);
    app.type_text("more");
    // A paste and an undo belong to the editor too.
    app.workbench_mut(id)
        .explorer_mut()
        .unwrap()
        .set_paste_source(|| Some("pasted-text".to_owned()));
    app.time += 2.0;
    app.key(Key::V, COMMAND);
    assert!(app
        .explorer(id)
        .editor_text()
        .is_some_and(|text| text.contains("pasted-text")));
    app.time += 2.0;
    app.key(Key::Z, COMMAND);
    assert!(app
        .explorer(id)
        .editor_text()
        .is_some_and(|text| text.contains("leaked") && !text.contains("pasted-text")));
    app.key(Key::A, COMMAND);
    app.key(Key::C, COMMAND);
    app.key(Key::Escape, Modifiers::NONE);
    app.focus(editor);
    app.type_text("!");
    app.key(Key::S, COMMAND);
    app.pump_until(|app| !app.explorer(id).has_unsaved_edits());
    assert!(
        fs::read_to_string(&note).unwrap().contains("leaked"),
        "the keystrokes were typed into the document and saved"
    );
    let terminal = app.workbench(id).terminal().unwrap();
    assert_eq!(terminal.pid(), pid, "the shell process stays alive");
    assert!(!terminal.is_focused(), "the hidden terminal has no focus");

    // Back to the same live terminal: Ctrl+S now reaches its program.
    app.click(app.explorer(id).preview_action_id(PreviewAction::Close));
    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Terminal
    );
    for _ in 0..6 {
        app.render();
    }
    assert!(app.workbench(id).terminal().unwrap().is_focused());
    assert_eq!(app.workbench(id).terminal().unwrap().pid(), pid);
    app.render_events(vec![
        egui::Event::Key {
            key: Key::S,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
        },
        egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
    ]);
    app.pump_until(|_| fs::read_to_string(&marker).is_ok_and(|seen| seen.contains("023")));
    let seen = fs::read_to_string(&marker).unwrap();
    assert_eq!(
        seen.split_whitespace().collect::<Vec<_>>(),
        ["023"],
        "the terminal program saw Ctrl+S (octal 023) and none of the file view's keystrokes, paste or undo"
    );
}

#[test]
fn a_running_command_keeps_producing_output_behind_the_file_view() {
    if isolated("a_running_command_keeps_producing_output_behind_the_file_view") {
        return;
    }
    if !std::path::Path::new("/bin/bash").exists() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "ws", &[("note.txt", b"fixture\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(&root);
    app.wait_ready(id);
    app.shell(id, "while :; do echo tick; sleep 0.01; done");
    app.open_row(id, 0);
    app.pump_until(|app| app.explorer(id).preview_document().is_some());
    let editor = app.explorer(id).editor_id();
    app.focus(editor);

    let before = app.workbench(id).terminal().unwrap().output_bytes();
    let paints = app.workbench(id).terminal().unwrap().grid_paint_count();
    app.type_text("typing while the command runs");
    app.key(Key::S, COMMAND);
    app.pump_until(|app| {
        app.workbench(id).terminal().unwrap().output_bytes() > before
            && !app.explorer(id).save_in_flight()
    });
    assert_eq!(
        app.workbench(id).terminal().unwrap().grid_paint_count(),
        paints,
        "the hidden terminal paints nothing"
    );
    assert!(app.workbench(id).terminal().unwrap().is_running());
}

// ── Text paints for every visible line, in step with the gutter ────────────

/// About 200 lines of Markdown with a few very long lines and emoji headings,
/// like a real README.
fn readme_like() -> String {
    let mut text = String::new();
    for index in 1..=200 {
        let line = match index {
            3 | 16 | 51 | 53 => format!(
                "Long line {index}: {}",
                "lorem ipsum dolor sit amet, consectetur adipiscing elit ".repeat(8)
            ),
            1 | 20 | 40 | 60 | 80 => format!("## \u{1f680} Heading {index} \u{2728}"),
            _ => format!("Line {index} of the README with `code` and **bold** text."),
        };
        text.push_str(&line);
        text.push('\n');
    }
    text
}

fn painted_line_numbers_and_text(
    output: &egui::FullOutput,
    last: usize,
) -> (Vec<usize>, Vec<usize>) {
    let text = output_text(output);
    let gutter: Vec<usize> = (1..=last)
        .filter(|n| text.lines().any(|line| line.trim() == n.to_string()))
        .collect();
    let body: Vec<usize> = (1..=last)
        .filter(|n| {
            text.contains(&format!("Line {n} of the README"))
                || text.contains(&format!("Long line {n}:"))
                || text.contains(&format!("Heading {n} "))
        })
        .collect();
    (gutter, body)
}

#[test]
fn text_paints_for_every_visible_line_in_step_with_the_gutter() {
    let temp = tempfile::tempdir().unwrap();
    let content = readme_like();
    let root = workspace(temp.path(), "ws", &[("README.md", content.as_bytes())]);
    let file = root.join("README.md");
    let mut harness = PaneHarness::new(&root, 900.0, 1400.0);
    harness.open(&file);
    // A Markdown file opens rendered; the gutter belongs to its source.
    harness
        .pane
        .set_doc_mode(made_app::rendered_view::DocMode::Source);
    harness.pump_until(|harness| harness.pane.editor_highlight_is_current());
    let output = harness.settle();

    let (gutter, body) = painted_line_numbers_and_text(&output, 200);
    let last_numbered = *gutter.last().expect("a gutter is painted");
    assert!(
        last_numbered > 60,
        "the viewport shows many lines: {gutter:?}"
    );
    let missing: Vec<usize> = gutter
        .iter()
        .copied()
        .filter(|n| !body.contains(n))
        .collect();
    assert!(
        missing.is_empty(),
        "lines numbered in the gutter but with no text painted: {missing:?}"
    );
}

#[cfg(unix)]
#[test]
fn read_only_text_paints_for_every_visible_line_in_step_with_the_gutter() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let content = readme_like();
    let root = workspace(temp.path(), "ws", &[("README.md", content.as_bytes())]);
    let file = root.join("README.md");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    if fs::OpenOptions::new().write(true).open(&file).is_ok() {
        return;
    }
    let mut harness = PaneHarness::new(&root, 900.0, 1400.0);
    harness.open(&file);
    let output = harness.settle();

    let (gutter, body) = painted_line_numbers_and_text(&output, 200);
    let missing: Vec<usize> = gutter
        .iter()
        .copied()
        .filter(|n| !body.contains(n))
        .collect();
    assert!(
        missing.is_empty(),
        "lines numbered in the gutter but with no text painted: {missing:?}"
    );
}

fn scroll_down(harness: &mut PaneHarness, points: f32) {
    harness.frame(vec![egui::Event::PointerMoved(egui::pos2(500.0, 500.0))]);
    harness.frame(vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -points),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    }]);
}

/// The first gutter number painted, and whether the text of every line
/// numbered in the gutter is painted level with its number.
fn gutter_and_text_agree(output: &egui::FullOutput, editable: bool) -> (usize, Vec<usize>) {
    let shapes = text_shapes(output);
    let numbered: Vec<(usize, f32)> = shapes
        .iter()
        .filter_map(|(pos, text)| {
            let number = text.trim().parse::<usize>().ok()?;
            (text.len() == 5).then_some((number, pos.y))
        })
        .collect();
    let first = numbered.first().map_or(0, |(number, _)| *number);
    let mut off = Vec::new();
    for (number, gutter_y) in &numbered {
        let needle = [
            format!("Line {number} of the README"),
            format!("Long line {number}:"),
            format!("Heading {number} "),
        ];
        let line_y = if editable {
            // One galley holds every line; its rows are 18 points apart.
            shapes.iter().find_map(|(pos, text)| {
                (text.contains("Line 2 of the README"))
                    .then_some(pos.y + (*number as f32 - 1.0) * 18.0)
            })
        } else {
            shapes.iter().find_map(|(pos, text)| {
                needle
                    .iter()
                    .any(|needle| text.contains(needle.as_str()))
                    .then_some(pos.y)
            })
        };
        match line_y {
            // The number is painted 2 points below the top of its row.
            Some(line_y) if (gutter_y - 2.0 - line_y).abs() <= 3.0 => {}
            _ => off.push(*number),
        }
    }
    (first, off)
}

#[test]
fn the_editor_keeps_text_and_gutter_in_step_at_rest_and_while_scrolling() {
    let temp = tempfile::tempdir().unwrap();
    let content = readme_like();
    let root = workspace(temp.path(), "ws", &[("README.txt", content.as_bytes())]);
    let file = root.join("README.txt");
    let mut harness = PaneHarness::new(&root, 900.0, 700.0);
    harness.open(&file);
    let at_rest = harness.settle();
    let (first, off) = gutter_and_text_agree(&at_rest, true);
    assert_eq!(first, 1);
    assert!(
        off.is_empty(),
        "gutter numbers not level with their text: {off:?}"
    );

    scroll_down(&mut harness, 1500.0);
    let scrolled = harness.settle();
    let (first, off) = gutter_and_text_agree(&scrolled, true);
    assert!(first > 20, "the view scrolled: first number {first}");
    assert!(off.is_empty(), "after scrolling, not level: {off:?}");
}

/// The x of the first gutter number and of the text shape holding `needle`.
#[cfg(unix)]
fn code_start(output: &egui::FullOutput, needle: &str) -> (f32, f32) {
    let shapes = text_shapes(output);
    let gutter = shapes
        .iter()
        .find(|(_, text)| text.len() == 5 && text.trim().parse::<usize>().is_ok())
        .map(|(pos, _)| pos.x)
        .expect("a gutter number is painted");
    let line = shapes
        .iter()
        .find(|(_, text)| text.contains(needle))
        .map(|(pos, _)| pos.x)
        .unwrap_or_else(|| panic!("{needle:?} is painted"));
    (gutter, line)
}

#[cfg(unix)]
#[test]
fn read_only_text_keeps_text_and_gutter_in_step_while_scrolling() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let content = readme_like();
    let root = workspace(temp.path(), "ws", &[("README.txt", content.as_bytes())]);
    let file = root.join("README.txt");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    if fs::OpenOptions::new().write(true).open(&file).is_ok() {
        return;
    }
    let mut harness = PaneHarness::new(&root, 900.0, 700.0);
    harness.open(&file);
    harness.settle();

    // Every line starts at the gutter's edge, short or long, and a long
    // line's start can be scrolled back into view horizontally.
    let at_rest = harness.settle();
    let (gutter_x, short_x) = code_start(&at_rest, "Line 2 of the README");
    let (_, long_x) = code_start(&at_rest, "Long line 3:");
    let (_, heading_x) = code_start(&at_rest, "Heading 1 ");
    assert!(
        (30.0..=60.0).contains(&(short_x - gutter_x)),
        "a short line starts at the gutter edge: gutter {gutter_x}, line {short_x}"
    );
    assert_eq!(long_x, short_x, "a long line starts where a short one does");
    assert_eq!(heading_x, short_x);
    harness.frame(vec![egui::Event::PointerMoved(egui::pos2(500.0, 500.0))]);
    harness.frame(vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(-300.0, 0.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    }]);
    for _ in 0..30 {
        harness.frame(Vec::new());
    }
    let sideways = harness.settle();
    let (_, long_scrolled) = code_start(&sideways, "Long line 3:");
    assert!(
        (long_x - long_scrolled - 300.0).abs() <= 2.0,
        "horizontal scrolling moves the line: {long_x} -> {long_scrolled}"
    );
    harness.frame(vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(300.0, 0.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    }]);
    for _ in 0..30 {
        harness.frame(Vec::new());
    }
    for round in 0..3 {
        scroll_down(&mut harness, 900.0);
        let output = harness.settle();
        let (first, off) = gutter_and_text_agree(&output, false);
        assert!(first > 0);
        assert!(
            off.is_empty(),
            "round {round}: numbers without level text: {off:?} (first {first})"
        );
    }
}

// ── B3.8: workspace writes happen only on an explicit save ──────────────────

fn bash_available() -> bool {
    std::path::Path::new("/bin/bash").exists()
}

/// Open `root` as a workspace, open its first file and type `text` into it.
fn workspace_with_unsaved_edits(
    app: &mut AppHarness,
    root: &std::path::Path,
    text: &str,
) -> made_app::app::WorkspaceId {
    let id = app.open_workspace(root);
    app.wait_ready(id);
    app.model.switch_workspace(id);
    app.open_row(id, 0);
    app.pump_until(|app| app.explorer(id).preview_document().is_some());
    let editor = app.explorer(id).editor_id();
    app.focus(editor);
    app.type_text(text);
    app.settle();
    assert!(app.explorer(id).has_unsaved_edits());
    id
}

#[test]
fn nothing_but_the_user_writes_a_workspace_file() {
    if isolated("nothing_but_the_user_writes_a_workspace_file") {
        return;
    }
    if !bash_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = workspace(temp.path(), "a", &[("a.txt", b"alpha\n")]);
    let b = workspace(temp.path(), "b", &[("b.txt", b"beta\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id_a = workspace_with_unsaved_edits(&mut app, &a, "unsaved");
    let id_b = app.open_workspace(&b);
    app.wait_ready(id_b);
    app.model.switch_workspace(id_a);
    let mut plugin = FakePlugin::connect(app.workbench(id_a));
    let before = (snapshot(&a), snapshot(&b));

    // An integration client reports sessions, the terminal prints control
    // sequences and session reports, and the user changes tabs.
    plugin.send_state(1, &a);
    app.shell(
        id_a,
        "printf '\\033]7501;state=working:app=claude-code\\007\\033]0;title\\007\\033[2J'",
    );
    plugin.send_state(2, &a);
    for _ in 0..20 {
        app.render();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    app.model.switch_workspace(id_b);
    app.settle();
    app.model.switch_workspace(id_a);
    app.settle();

    assert_eq!(
        (snapshot(&a), snapshot(&b)),
        before,
        "no workspace file was written, created, renamed, moved or deleted"
    );
    assert!(app.explorer(id_a).has_unsaved_edits());
    assert_eq!(app.explorer(id_a).editor_text(), Some("alpha\nunsaved"));
}

#[cfg(unix)]
#[test]
fn a_save_cannot_reach_outside_the_root_through_an_escaping_symlink() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "ws", &[("doc.txt", b"inside\n")]);
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, b"secret\n").unwrap();
    let doc = root.join("doc.txt");
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    harness.open(&doc);
    harness.focus_editor();
    harness.type_text("typed");
    harness.settle();

    // The file is swapped for a symlink out of the root after it was opened,
    // in one step: a moment without the file would be told as its deletion.
    let link = temp.path().join("link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    fs::rename(&link, &doc).unwrap();
    harness.save_shortcut();
    harness.wait_saved();
    harness.settle();
    let notice = harness.pane.notice().cloned();

    assert_eq!(
        fs::read(&outside).unwrap(),
        b"secret\n",
        "nothing was written outside"
    );
    assert!(fs::symlink_metadata(&doc).unwrap().file_type().is_symlink());
    assert!(harness.pane.has_unsaved_edits(), "the edits are kept");
    assert!(
        matches!(&notice, Some(made_app::unsaved::Notice::SaveFailed(reason))
            if reason.contains("outside the workspace root")),
        "{notice:?}"
    );
}

#[test]
fn a_save_cannot_reach_outside_the_root_through_dot_dot_or_separators() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(
        temp.path(),
        "ws",
        &[("doc.txt", b"inside\n"), ("sub/keep.txt", b"k\n")],
    );
    let doc = root.join("doc.txt");
    let escape = temp.path().join("escaped.txt");
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    harness.open(&doc);
    harness.focus_editor();
    harness.type_text("typed");
    harness.settle();

    // An explorer rename that would carry the document out of the root, by
    // name or by path, is refused and the document keeps its path.
    for target in [
        root.join("..").join("escaped.txt"),
        root.join("sub").join("..").join("..").join("escaped.txt"),
        escape.clone(),
    ] {
        assert!(!harness.pane.retarget_document(&doc, &target), "{target:?}");
    }
    harness.save_shortcut();
    harness.wait_saved();
    assert_eq!(fs::read(&doc).unwrap(), b"inside\ntyped");
    assert!(!escape.exists(), "nothing was written outside the root");
    assert_eq!(fs::read(root.join("sub/keep.txt")).unwrap(), b"k\n");
}

// ── Media kinds in the file view dispatch (A2.8) ────────────────────────────

fn media_fixture(name: &str) -> Vec<u8> {
    fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("made-explorer")
            .join("tests")
            .join("fixtures")
            .join("media")
            .join(name),
    )
    .unwrap_or_else(|error| panic!("media fixture {name}: {error}"))
}

/// A workspace holding the named media fixtures, and a harness over it.
fn media_pane(temp: &Path, names: &[&str]) -> (PathBuf, PaneHarness) {
    let files: Vec<(&str, Vec<u8>)> = names
        .iter()
        .map(|name| (*name, media_fixture(name)))
        .collect();
    let files: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(name, bytes)| (*name, bytes.as_slice()))
        .collect();
    let root = workspace(temp, "root", &files);
    let harness = PaneHarness::new(&root, 900.0, 700.0);
    (root, harness)
}

impl PaneHarness {
    /// Open `path` and wait until its media (and, for an SVG, its document) is ready.
    fn open_media(&mut self, path: &Path) {
        made_app::isolated_render::set_program(env!("CARGO_BIN_EXE_made-app").into());
        self.pane.open_preview(path.to_path_buf());
        self.pump_until(|harness| {
            let ready = harness
                .pane
                .media()
                .is_some_and(|media| !media.is_loading() && !media.is_refreshing());
            let svg = harness
                .pane
                .media()
                .is_some_and(|media| media.svg().is_some());
            ready
                && !harness.pane.preview_loading()
                && (!svg || harness.pane.editor_text().is_some())
        });
        self.settle();
    }

    fn save_rendered(&self) -> bool {
        self.has_widget(self.action_id(PreviewAction::Save))
    }

    fn editor_rendered(&self) -> bool {
        self.has_widget(self.pane.editor_id())
    }

    fn indicator_rendered(&self) -> bool {
        self.has_widget(self.pane.unsaved_indicator_id())
    }

    /// Click the toggle labelled `label` the way a pointer would.
    fn click_toggle(&mut self, label: &str) {
        let output = self.render();
        let at = text_center(&output, label)
            .unwrap_or_else(|| panic!("no {label:?} toggle painted:\n{}", output_text(&output)));
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.frame(vec![pointer_button(at, true)]);
        self.frame(vec![pointer_button(at, false)]);
        self.settle();
    }
}

/// Center of the first painted text equal to `label`.
fn text_center(output: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
    fn visit(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.job.text == label => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| visit(shape, label)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|clipped| visit(&clipped.shape, label))
}

fn svg_text(fill: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\"><rect width=\"8\" height=\"8\" fill=\"{fill}\"/></svg>"
    )
}

// ── Raster images and fonts ─────────────────────────────────────────────────

#[test]
fn a_raster_image_opens_in_the_media_view_with_no_editor_and_no_save() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut harness) = media_pane(temp.path(), &["sample.png", "sample.jpg", "UPPER.PNG"]);
    for (name, format) in [
        ("sample.png", ImageFormat::Png),
        ("sample.jpg", ImageFormat::Jpeg),
        ("UPPER.PNG", ImageFormat::Png),
    ] {
        harness.open_media(&root.join(name));
        let media = harness.pane.media().expect("the media view is open");
        assert_eq!(media.kind(), Some(MediaKind::Image(format)), "{name}");
        assert!(harness.pane.editor_text().is_none(), "{name}: no editor");
        assert!(!harness.save_rendered(), "{name}: no Save control");
        assert!(!harness.indicator_rendered(), "{name}: no unsaved dot");
        assert!(!harness.pane.has_unsaved_edits());
        let text = output_text(&harness.render());
        assert!(
            text.contains(MediaKind::Image(format).label()),
            "{name}: meta line in\n{text}"
        );
    }
}

#[test]
fn a_font_opens_in_the_media_view_with_no_editor_and_no_save() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut harness) = media_pane(temp.path(), &["sample.ttf", "sample.woff2"]);
    for (name, format) in [
        ("sample.ttf", FontFormat::Ttf),
        ("sample.woff2", FontFormat::Woff2),
    ] {
        harness.open_media(&root.join(name));
        let media = harness.pane.media().expect("the media view is open");
        assert_eq!(media.kind(), Some(MediaKind::Font(format)), "{name}");
        assert!(harness.pane.editor_text().is_none(), "{name}");
        assert!(!harness.save_rendered(), "{name}: no Save control");
        assert!(harness.pane.media().unwrap().font().is_some());
    }
}

#[test]
fn a_broken_image_shows_the_safe_message_and_no_save() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut harness) = media_pane(temp.path(), &["truncated.png", "text.jpg"]);
    for name in ["truncated.png", "text.jpg"] {
        harness.open_media(&root.join(name));
        let media = harness.pane.media().unwrap();
        assert!(media.failure().is_some(), "{name}");
        assert!(!harness.save_rendered(), "{name}");
        let text = output_text(&harness.render());
        assert!(
            text.contains(&media_message(&harness)),
            "{name}: the safe message is painted"
        );
    }
}

fn media_message(harness: &PaneHarness) -> String {
    harness
        .pane
        .media()
        .and_then(|media| media.failure())
        .map(|failure| failure.message.clone())
        .unwrap_or_default()
}

#[test]
fn closing_an_image_never_asks_and_returns_to_the_terminal() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut harness) = media_pane(temp.path(), &["sample.png"]);
    harness.open_media(&root.join("sample.png"));
    harness.click_action(PreviewAction::Close);
    harness.settle();
    assert!(harness.pane.prompt_view().is_none());
    assert_eq!(harness.closes, 1);
    assert!(harness.pane.media().is_none(), "the view is gone");
}

#[test]
fn an_image_view_follows_a_disk_change_within_a_second() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut harness) = media_pane(temp.path(), &["sample.gif"]);
    let path = root.join("sample.gif");
    harness.open_media(&path);
    assert_eq!(harness.pane.media().unwrap().image().unwrap().width(), 32);
    std::thread::sleep(Duration::from_millis(250));

    let started = Instant::now();
    fs::write(&path, media_fixture("animated.gif")).unwrap();
    harness.pump_until(|harness| {
        harness
            .pane
            .media()
            .and_then(|media| media.image())
            .is_some_and(|image| image.width() == 16)
    });
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the new image shows within 1 s ({:?})",
        started.elapsed()
    );
}

#[test]
fn renaming_the_open_image_keeps_the_media_view_on_the_new_path() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut harness) = media_pane(temp.path(), &["sample.png"]);
    let old = root.join("sample.png");
    harness.open_media(&old);
    let new = root.join("renamed.png");
    fs::rename(&old, &new).unwrap();
    assert!(harness.pane.retarget_document(&old, &new));
    assert_eq!(harness.pane.media().unwrap().path(), new);
    assert_eq!(harness.pane.preview_path(), Some(new.as_path()));
}

// ── SVG ─────────────────────────────────────────────────────────────────────

#[test]
fn an_svg_opens_rendered_with_the_document_behind_it() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut harness) = media_pane(temp.path(), &["sample.svg"]);
    harness.open_media(&root.join("sample.svg"));
    assert_eq!(harness.pane.svg_mode(), Some(SvgMode::Rendered));
    assert!(!harness.editor_rendered(), "rendered mode shows no editor");
    assert!(
        harness.pane.editor_text().is_some(),
        "the document is loaded"
    );
    let text = output_text(&harness.render());
    assert!(text.contains("SVG"), "meta line in\n{text}");
    assert!(
        text.contains("Rendered") && text.contains("Source"),
        "the toggle in\n{text}"
    );
}

#[test]
fn the_toggle_switches_between_the_rendering_and_the_editor() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut harness) = media_pane(temp.path(), &["sample.svg"]);
    harness.open_media(&root.join("sample.svg"));

    harness.click_toggle("Source");
    assert_eq!(harness.pane.svg_mode(), Some(SvgMode::Source));
    assert!(harness.editor_rendered(), "source mode is the editor");

    harness.click_toggle("Rendered");
    assert_eq!(harness.pane.svg_mode(), Some(SvgMode::Rendered));
    assert!(!harness.editor_rendered());
}

#[test]
fn editing_the_source_updates_the_rendering_and_leaves_the_disk_alone() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(
        temp.path(),
        "root",
        &[("a.svg", svg_text("#cc2222").as_bytes())],
    );
    let mut harness = PaneHarness::new(&root, 900.0, 700.0);
    harness.open_media(&root.join("a.svg"));
    harness.pane.set_svg_mode(SvgMode::Source);
    harness.settle();
    harness.focus_editor();
    harness.select_all();
    harness.type_text(&svg_text("#2222cc"));
    harness.settle();

    assert!(harness.pane.has_unsaved_edits());
    harness.pane.set_svg_mode(SvgMode::Rendered);
    harness.settle();
    let media = harness.pane.media_mut().unwrap();
    let svg = media.svg_mut().unwrap();
    assert!(
        svg.source().contains("#2222cc"),
        "the rendering follows the edit"
    );
    let image = svg.render().as_ref().expect("edited source renders");
    let at = ((image.height / 2) * image.width + image.width / 2) as usize * 4;
    assert!(image.rgba()[at + 2] > 150 && image.rgba()[at] < 80, "blue");
    assert_eq!(
        fs::read_to_string(root.join("a.svg")).unwrap(),
        svg_text("#cc2222"),
        "disk unchanged until saved"
    );
}

#[test]
fn an_edited_svg_shows_the_indicator_and_save_in_both_modes_and_cmd_s_saves() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(
        temp.path(),
        "root",
        &[("a.svg", svg_text("#cc2222").as_bytes())],
    );
    let mut harness = PaneHarness::new(&root, 900.0, 700.0);
    harness.open_media(&root.join("a.svg"));
    assert!(!harness.indicator_rendered(), "clean: no dot");

    harness.pane.set_svg_mode(SvgMode::Source);
    harness.settle();
    harness.focus_editor();
    harness.select_all();
    harness.type_text(&svg_text("#2222cc"));
    harness.settle();
    assert!(harness.indicator_rendered(), "dot in source mode");
    assert!(harness.save_rendered(), "Save in source mode");

    harness.pane.set_svg_mode(SvgMode::Rendered);
    harness.settle();
    assert!(harness.indicator_rendered(), "dot in rendered mode");
    assert!(harness.save_rendered(), "Save in rendered mode");
    assert!(harness.pane.media().unwrap().has_unsaved_edits());

    harness.save_shortcut();
    harness.wait_saved();
    harness.settle();
    assert_eq!(
        fs::read_to_string(root.join("a.svg")).unwrap(),
        svg_text("#2222cc"),
        "Cmd/Ctrl+S saved from the rendered mode"
    );
    assert!(!harness.indicator_rendered(), "saved: no dot");
    assert!(!harness.pane.has_unsaved_edits());
    assert!(!harness.pane.media().unwrap().has_unsaved_edits());
}

#[test]
fn the_save_control_saves_an_svg_from_the_rendered_mode() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(
        temp.path(),
        "root",
        &[("a.svg", svg_text("#cc2222").as_bytes())],
    );
    let mut harness = PaneHarness::new(&root, 900.0, 700.0);
    harness.open_media(&root.join("a.svg"));
    harness.pane.set_svg_mode(SvgMode::Source);
    harness.settle();
    harness.focus_editor();
    harness.select_all();
    harness.type_text(&svg_text("#22cc22"));
    harness.pane.set_svg_mode(SvgMode::Rendered);
    harness.settle();
    harness.click_action(PreviewAction::Save);
    harness.wait_saved();
    assert_eq!(
        fs::read_to_string(root.join("a.svg")).unwrap(),
        svg_text("#22cc22")
    );
}

#[test]
fn closing_an_edited_svg_from_the_rendered_mode_asks_first() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(
        temp.path(),
        "root",
        &[("a.svg", svg_text("#cc2222").as_bytes())],
    );
    let mut harness = PaneHarness::new(&root, 900.0, 700.0);
    harness.open_media(&root.join("a.svg"));
    harness.pane.set_svg_mode(SvgMode::Source);
    harness.settle();
    harness.focus_editor();
    harness.select_all();
    harness.type_text(&svg_text("#2222cc"));
    harness.pane.set_svg_mode(SvgMode::Rendered);
    harness.settle();

    harness.click_action(PreviewAction::Close);
    harness.settle();
    let prompt = harness
        .pane
        .prompt_view()
        .expect("the unsaved-edits prompt");
    assert_eq!(prompt.intent, Intent::Close);
    assert_eq!(harness.last_action, PreviewUiAction::None);
    assert_eq!(harness.closes, 0, "nothing closed yet");

    // Cancel keeps the view and the edits.
    harness.pane.answer_prompt(Choice::Cancel);
    harness.settle();
    assert!(harness.pane.has_unsaved_edits());
    assert!(harness.pane.media().is_some());
}

#[test]
fn opening_another_file_over_an_edited_svg_asks_first() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(
        temp.path(),
        "root",
        &[
            ("a.svg", svg_text("#cc2222").as_bytes()),
            ("b.txt", b"other"),
        ],
    );
    let mut harness = PaneHarness::new(&root, 900.0, 700.0);
    harness.open_media(&root.join("a.svg"));
    harness.pane.set_svg_mode(SvgMode::Source);
    harness.settle();
    harness.focus_editor();
    harness.type_text("<!-- edit -->");
    harness.pane.set_svg_mode(SvgMode::Rendered);
    harness.settle();

    harness.pane.open_preview(root.join("b.txt"));
    harness.settle();
    let prompt = harness.pane.prompt_view().expect("the prompt");
    assert_eq!(prompt.intent, Intent::OpenFile(root.join("b.txt")));
}

#[test]
fn an_invalid_svg_says_so_rendered_and_shows_its_text_as_source() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut harness) = media_pane(temp.path(), &["malformed.svg"]);
    harness.open_media(&root.join("malformed.svg"));
    harness.pump_until(|harness| output_text(&harness.render()).contains("could not be rendered"));
    harness.pane.set_svg_mode(SvgMode::Source);
    harness.settle();
    assert!(harness.editor_rendered(), "the source stays available");
    assert!(harness
        .pane
        .editor_text()
        .unwrap()
        .contains("<rect width=\"4\""));
}

#[test]
fn an_svg_above_the_text_limit_renders_with_no_source_and_no_save() {
    let temp = tempfile::tempdir().unwrap();
    let mut source = String::from(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\"><rect width=\"8\" height=\"8\" fill=\"#cc2222\"/><!--",
    );
    source.push_str(&"x".repeat(3 * 1024 * 1024));
    source.push_str("--></svg>");
    let root = workspace(temp.path(), "root", &[("big.svg", source.as_bytes())]);
    let mut harness = PaneHarness::new(&root, 900.0, 700.0);
    harness.pane.open_preview(root.join("big.svg"));
    harness.pump_until(|harness| {
        harness
            .pane
            .media()
            .is_some_and(|media| !media.is_loading())
            && !harness.pane.preview_loading()
    });
    harness.settle();
    assert!(harness.pane.editor_text().is_none(), "no document to edit");
    assert!(!harness.save_rendered());
    let text = output_text(&harness.render());
    assert!(
        text.contains("Rendered") && !text.contains("Source"),
        "{text}"
    );
    harness.pane.set_svg_mode(SvgMode::Source);
    assert_eq!(harness.pane.svg_mode(), Some(SvgMode::Rendered));
}

#[test]
fn a_clean_svg_follows_a_disk_change_in_the_rendering() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(
        temp.path(),
        "root",
        &[("a.svg", svg_text("#cc2222").as_bytes())],
    );
    let mut harness = PaneHarness::new(&root, 900.0, 700.0);
    harness.open_media(&root.join("a.svg"));
    std::thread::sleep(Duration::from_millis(250));
    fs::write(root.join("a.svg"), svg_text("#2222cc")).unwrap();
    harness.pump_until(|harness| {
        harness
            .pane
            .media()
            .and_then(|media| media.svg())
            .is_some_and(|svg| svg.source().contains("#2222cc"))
    });
}

#[test]
fn a_plain_text_file_still_opens_in_the_editor_with_no_media_view() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "root", &[("a.txt", b"hello")]);
    let mut harness = PaneHarness::new(&root, 900.0, 700.0);
    harness.open(&root.join("a.txt"));
    assert!(harness.pane.media().is_none());
    assert!(harness.pane.editor_text().is_some());
}

// ── Header label (A1) ───────────────────────────────────────────────────────

/// The header's mode label in `text`: exactly one of the three.
fn header_label(text: &str) -> &'static str {
    let labels: Vec<_> = ["EDITOR", "PREVIEW", "DIFF"]
        .into_iter()
        .filter(|label| text.contains(label))
        .collect();
    assert_eq!(labels.len(), 1, "one mode label in {text:?}");
    labels[0]
}

#[test]
fn a_text_file_is_labeled_editor_before_and_after_an_edit() {
    let (_temp, _file, mut harness) = open_note(b"hello\n");
    assert_eq!(header_label(&output_text(&harness.render())), "EDITOR");

    harness.focus_editor();
    harness.type_text("x");
    harness.settle();
    assert!(harness.pane.has_unsaved_edits());
    assert_eq!(header_label(&output_text(&harness.render())), "EDITOR");
}

#[cfg(unix)]
#[test]
fn a_read_only_text_file_is_labeled_preview_beside_its_read_only_label() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "ws", &[("locked.txt", b"read me\n")]);
    let file = root.join("locked.txt");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    if fs::OpenOptions::new().write(true).open(&file).is_ok() {
        return;
    }
    let mut harness = PaneHarness::new(&root, 900.0, 600.0);
    harness.open(&file);

    let text = output_text(&harness.render());
    assert_eq!(header_label(&text), "PREVIEW");
    assert!(text.contains("read-only"), "{text:?}");
}

#[test]
fn an_svg_is_a_preview_rendered_and_the_editor_in_source_even_when_edited() {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut harness) = media_pane(temp.path(), &["sample.svg"]);
    harness.open_media(&root.join("sample.svg"));
    assert_eq!(header_label(&output_text(&harness.render())), "PREVIEW");

    harness.pane.set_svg_mode(SvgMode::Source);
    harness.settle();
    assert_eq!(header_label(&output_text(&harness.render())), "EDITOR");

    harness.focus_editor();
    harness.type_text("x");
    harness.settle();
    harness.pane.set_svg_mode(SvgMode::Rendered);
    harness.settle();
    let text = output_text(&harness.render());
    assert!(harness.pane.has_unsaved_edits());
    assert_eq!(header_label(&text), "PREVIEW");
    assert!(
        harness.has_widget(harness.action_id(PreviewAction::Save)),
        "Save icon stays in Rendered"
    );
}

#[test]
fn file_view_header_action_icons_expose_tooltips() {
    let (_temp, _file, mut harness) = open_note(b"hello\n");
    let refresh_rect = harness
        .response(harness.action_id(PreviewAction::Refresh))
        .rect;
    let save_rect = harness
        .response(harness.action_id(PreviewAction::Save))
        .rect;
    let close_rect = harness
        .response(harness.action_id(PreviewAction::Close))
        .rect;
    assert_eq!(save_rect.width(), 24.0);
    assert_eq!(save_rect.left() - refresh_rect.right(), 4.0);
    assert_eq!(close_rect.left() - save_rect.right(), 4.0);
    for (action, expected) in [
        (PreviewAction::Refresh, "Refresh"),
        (PreviewAction::Save, "Save"),
        (PreviewAction::Close, "Close"),
    ] {
        let rect = harness.response(harness.action_id(action)).rect;
        harness.frame(vec![egui::Event::PointerMoved(rect.center())]);
        let mut shown = false;
        for _ in 0..120 {
            if output_text(&harness.render()).contains(expected) {
                shown = true;
                break;
            }
        }
        assert!(
            shown,
            "hovering {action:?} icon must show tooltip {expected:?}"
        );
        harness.frame(vec![egui::Event::PointerMoved(egui::pos2(2.0, 590.0))]);
        harness.render();
    }
}

#[test]
fn editor_context_menu_supports_select_all_copy_paste_and_undo() {
    let (_temp, _file, mut harness) = open_note(b"hello world");
    harness
        .pane
        .set_paste_source(|| Some("REPLACED_LONGER_TEXT".to_owned()));
    let editor_id = harness.pane.editor_id();
    let editor_rect = harness.response(editor_id).rect;
    let at = editor_rect.center();
    let menu_id = editor_id.with("made-editor-menu");

    let right_click = |harness: &mut PaneHarness| {
        harness.frame(vec![
            egui::Event::PointerMoved(at),
            egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        harness.render()
    };

    // Right-click inside the focused editor to open the context menu.
    harness.focus_editor();
    let menu_text = output_text(&right_click(&mut harness));
    for item in ["Cut", "Copy", "Paste", "Select All", "Undo", "Redo"] {
        assert!(
            menu_text.contains(item),
            "editor context menu missing {item:?}: {menu_text:?}"
        );
    }
    // Menu rows fit their labels snugly with uniform width and disabled items are not enabled.
    let cut_resp = harness.response(menu_id.with("cut"));
    let select_all_resp = harness.response(menu_id.with("select-all"));
    assert_eq!(
        cut_resp.rect.width(),
        select_all_resp.rect.width(),
        "menu rows share one uniform width"
    );
    assert!(
        cut_resp.rect.width() > 40.0 && cut_resp.rect.width() <= 120.0,
        "context menu should fit item text, got width {}",
        cut_resp.rect.width()
    );
    assert!(!cut_resp.enabled(), "Cut is disabled without selection");

    // Pressing Escape dismisses the menu without losing editor focus.
    assert!(egui::Popup::is_id_open(&harness.ctx, menu_id));
    harness.key(Key::Escape, Modifiers::NONE);
    harness.render();
    assert!(!egui::Popup::is_id_open(&harness.ctx, menu_id));
    assert!(
        harness.ctx.memory(|memory| memory.has_focus(editor_id)),
        "Escape closed the menu without surrendering editor focus"
    );

    // Select All, then Copy via context menu.
    right_click(&mut harness);
    harness.click(menu_id.with("select-all"));
    harness.render();
    let after_select =
        egui::TextEdit::load_state(&harness.ctx, editor_id).and_then(|s| s.cursor.char_range());
    assert!(
        after_select.is_some_and(|r| r.primary.index != r.secondary.index),
        "Select All must select the full document, got {after_select:?}"
    );

    right_click(&mut harness);
    harness.click(menu_id.with("copy"));
    harness.render();
    assert_eq!(harness.copied_text().as_deref(), Some("hello world"));

    // Paste over selection, then Undo and Redo via context menu.
    right_click(&mut harness);
    harness.click(menu_id.with("paste"));
    harness.settle();
    harness.advance(2.0);
    assert_eq!(harness.pane.editor_text(), Some("REPLACED_LONGER_TEXT"));
    assert!(
        harness.ctx.memory(|memory| memory.has_focus(editor_id)),
        "Paste restores focus to the editor"
    );

    right_click(&mut harness);
    harness.click(menu_id.with("undo"));
    harness.settle();
    assert_eq!(harness.pane.editor_text(), Some("hello world"));

    right_click(&mut harness);
    harness.render();
    assert!(
        harness.response(menu_id.with("redo")).enabled(),
        "Redo must be enabled after Undo"
    );
    harness.click(menu_id.with("redo"));
    harness.settle();
    assert_eq!(harness.pane.editor_text(), Some("REPLACED_LONGER_TEXT"));
}

/// A highlighter that never gives up on the clock: the first parse with a
/// grammar compiles its patterns, which in a debug build under load can take
/// longer than the time limit, and these tests assert colors.
fn no_time_limit() -> Highlighter {
    Highlighter::new().with_time_limit(Duration::MAX)
}

// ── The one thin row of Markdown, HTML and SVG ──────────────────────────────

/// The info text at the left and the `Rendered`/`Source` toggle at the right
/// end of the same row, in both modes and at every width, with the content
/// right below it. These read what a frame painted: text shapes and their
/// rectangles.
mod info_row {
    use eframe::egui::{self, Key, Modifiers, Rect};
    use made_app::media_view::SvgMode;
    use made_app::rendered_view::DocMode;

    use std::fs;
    use std::time::Duration;

    use made_app::unsaved::{Notice, NoticeAction};

    use super::{output_text, workspace, PaneHarness};

    /// The pane reloads a file once more soon after it opens (the watcher), and
    /// while it loads no toggle is painted. Everything here reads a frame only
    /// when the pane is not loading, so a reload never lands in a reading.
    trait Settled {
        fn busy(&self) -> bool;
        /// A frame in which nothing is loading.
        fn render_loaded(&mut self) -> egui::FullOutput;
        /// The same, with the toggle painted as well.
        fn render_toggle(&mut self) -> egui::FullOutput;
        /// The same with `events` in it, the events sent again for every try.
        fn frame_loaded(&mut self, events: &dyn Fn() -> Vec<egui::Event>) -> egui::FullOutput;
        /// Frames, until forty in a row are quiet: a reload that starts after
        /// the open has begun by then.
        fn quiet(&mut self);
    }

    impl Settled for PaneHarness {
        fn busy(&self) -> bool {
            self.pane.preview_loading()
                || self
                    .pane
                    .media()
                    .is_some_and(|media| media.is_loading() || media.is_refreshing())
        }

        fn render_loaded(&mut self) -> egui::FullOutput {
            self.frame_loaded(&Vec::new)
        }

        fn render_toggle(&mut self) -> egui::FullOutput {
            let started = std::time::Instant::now();
            loop {
                let output = self.render_loaded();
                let top = self.layout.card_header_height;
                if text_shapes(&output)
                    .iter()
                    .any(|(text, rect)| text == "Rendered" && rect.center().y > top)
                {
                    return output;
                }
                assert!(started.elapsed() < Duration::from_secs(20), "no toggle");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn frame_loaded(&mut self, events: &dyn Fn() -> Vec<egui::Event>) -> egui::FullOutput {
            let started = std::time::Instant::now();
            loop {
                let output = self.frame(events());
                if !self.busy() {
                    return output;
                }
                assert!(started.elapsed() < Duration::from_secs(20), "still loading");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn quiet(&mut self) {
            let started = std::time::Instant::now();
            let mut quiet = 0;
            while quiet < 40 {
                self.render();
                quiet = if self.busy() { 0 } else { quiet + 1 };
                assert!(started.elapsed() < Duration::from_secs(20), "never quiet");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// The most a "thin" row may be: no taller than the tree rows and buttons
    /// of the app.
    const THIN: f32 = 26.0;
    const WIDTHS: [f32; 5] = [900.0, 720.0, 480.0, 340.0, 260.0];
    const HEIGHTS: [f32; 2] = [700.0, 480.0];

    const MARKDOWN: &[u8] = b"# Notes\n\nSome text.\n\n- one\n- two\n";
    const HTML: &[u8] = b"<h1>Title</h1><p>Some text.</p>";
    const SVG: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"120\" height=\"80\"><rect width=\"120\" height=\"80\" fill=\"#cc2222\"/></svg>";

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Kind {
        Markdown,
        Html,
        Svg,
    }

    impl Kind {
        const ALL: [Self; 3] = [Self::Markdown, Self::Html, Self::Svg];

        fn file(self) -> (&'static str, &'static [u8]) {
            match self {
                Self::Markdown => ("notes.md", MARKDOWN),
                Self::Html => ("page.html", HTML),
                Self::Svg => ("pic.svg", SVG),
            }
        }
    }

    fn text_shapes(output: &egui::FullOutput) -> Vec<(String, Rect)> {
        fn visit(shape: &egui::Shape, into: &mut Vec<(String, Rect)>) {
            match shape {
                egui::Shape::Text(text) => into.push((
                    text.galley.job.text.clone(),
                    text.galley.rect.translate(text.pos.to_vec2()),
                )),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, into)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut found);
        }
        found
    }

    fn open(kind: Kind, width: f32, height: f32) -> (tempfile::TempDir, PaneHarness) {
        open_with(kind, width, height, false)
    }

    fn open_with(
        kind: Kind,
        width: f32,
        height: f32,
        read_only: bool,
    ) -> (tempfile::TempDir, PaneHarness) {
        made_app::isolated_render::set_program(env!("CARGO_BIN_EXE_made-app").into());
        let temp = tempfile::tempdir().unwrap();
        let (name, bytes) = kind.file();
        let root = workspace(temp.path(), "root", &[(name, bytes)]);
        if read_only {
            let file = root.join(name);
            let mut permissions = fs::metadata(&file).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(&file, permissions).unwrap();
        }
        let mut harness = PaneHarness::new(&root, width, height);
        harness.pane.open_preview(root.join(name));
        harness.pump_until(|harness| {
            let ready = !harness.pane.preview_loading()
                && harness.pane.preview_document().is_some()
                && harness
                    .pane
                    .media()
                    .is_none_or(|media| !media.is_loading() && !media.is_refreshing());
            let drawn = match kind {
                Kind::Svg => harness.pane.editor_text().is_some(),
                _ => harness.pane.rendered_view().is_some_and(|view| {
                    view.document()
                        .is_some_and(|document| document.is_current(view.current_key()))
                }),
            };
            ready && drawn
        });
        harness.settle();
        harness.quiet();
        (temp, harness)
    }

    fn set_mode(harness: &mut PaneHarness, kind: Kind, source: bool) {
        match kind {
            Kind::Svg => harness.pane.set_svg_mode(if source {
                SvgMode::Source
            } else {
                SvgMode::Rendered
            }),
            _ => harness.pane.set_doc_mode(if source {
                DocMode::Source
            } else {
                DocMode::Rendered
            }),
        }
        // A rendering is drawn away from the frame: wait for it.
        harness.pump_until(|harness| {
            harness.pane.media().is_none_or(|media| {
                media.svg().is_none()
                    || source
                    || media
                        .info_line()
                        .is_some_and(|line| line.contains('\u{d7}'))
            })
        });
        harness.settle();
        harness.settle();
    }

    struct Row {
        info: Vec<(String, Rect)>,
        rendered: Rect,
        source: Option<Rect>,
        header_bottom: f32,
        /// The top of the row: the header, and the notice band when there is one.
        top: f32,
        /// The vertical center of the selected button's fill.
        fill_center: Option<f32>,
        /// The top of the first text of the content, when there is one.
        content_top: Option<f32>,
    }

    /// The height of the notice band of a stale, conflicting or lost document.
    const NOTICE_BAND: f32 = 30.0;

    fn read_row(harness: &mut PaneHarness) -> Row {
        read_row_below(harness, 0.0)
    }

    fn read_row_below(harness: &mut PaneHarness, band: f32) -> Row {
        let output = harness.render_toggle();
        let shapes = text_shapes(&output);
        let header_bottom = harness.layout.card_header_height;
        let top = header_bottom + band;
        let find = |label: &str| {
            shapes
                .iter()
                .find(|(text, rect)| text == label && rect.center().y > top)
                .map(|(_, rect)| *rect)
        };
        let rendered =
            find("Rendered").unwrap_or_else(|| panic!("no Rendered toggle in {shapes:?}"));
        let source = find("Source");
        let info: Vec<(String, Rect)> = shapes
            .iter()
            .filter(|(text, rect)| text.contains(" \u{b7} ") && rect.center().y > top)
            .cloned()
            .collect();
        let content_top = shapes
            .iter()
            .filter(|(text, rect)| {
                text != "Rendered"
                    && text != "Source"
                    && !text.contains(" \u{b7} ")
                    && rect.top() > top + THIN - 6.0
            })
            .map(|(_, rect)| rect.top())
            .fold(None, |least: Option<f32>, top| {
                Some(least.map_or(top, |least| least.min(top)))
            });
        // Only the selected button paints a fill.
        let fill_center = output
            .shapes
            .iter()
            .flat_map(|clipped| rects(&clipped.shape))
            .filter(|rect| rect.height() < 24.0 && rect.height() > 12.0)
            .find(|rect| {
                rect.contains_rect(rendered) || source.is_some_and(|s| rect.contains_rect(s))
            })
            .map(|rect| rect.center().y);
        Row {
            info,
            rendered,
            source,
            header_bottom,
            top,
            fill_center,
            content_top,
        }
    }

    #[track_caller]
    fn check(row: &Row, width: f32, what: &str) {
        let toggle_right = row.source.unwrap_or(row.rendered).right();
        // One row: the toggle sits in the thin band right below the header
        // (and the notice band, when there is one).
        assert!(
            row.rendered.top() >= row.top - 0.5 && row.rendered.bottom() <= row.top + THIN + 0.5,
            "{what}: the toggle is not in one thin row below the header: {:?}",
            row.rendered
        );
        assert_eq!(
            row.info.len(),
            1,
            "{what}: one info text, got {:?}",
            row.info
        );
        let (_, info) = &row.info[0];
        // One vertical center for the info text, the labels and the fill.
        let center = row.rendered.center().y;
        assert!(
            (info.center().y - center).abs() <= 0.5,
            "{what}: info {info:?} and toggle {:?} do not share a center",
            row.rendered
        );
        if let Some(source) = row.source {
            assert!((source.center().y - center).abs() <= 0.5, "{what}");
        }
        let fill = row.fill_center.unwrap_or_else(|| panic!("{what}: no fill"));
        assert!(
            (fill - center).abs() <= 0.5,
            "{what}: the fill is centered at {fill}, the labels at {center}"
        );
        // Right aligned, inside the card.
        assert!(
            toggle_right <= width && toggle_right >= width - 40.0,
            "{what}: toggle ends at {toggle_right}, card is {width} wide"
        );
        // Nothing overlaps.
        assert!(
            info.right() <= row.rendered.left() - 2.0,
            "{what}: info {info:?} overlaps the toggle {:?}",
            row.rendered
        );
        if let Some(source) = row.source {
            assert!(
                row.rendered.right() <= source.left(),
                "{what}: the toggle buttons overlap"
            );
        }
        assert!(info.left() >= 0.0 && row.rendered.left() >= 0.0, "{what}");
        // The content starts right below the row.
        if let Some(top) = row.content_top {
            assert!(
                top <= row.top + THIN + 18.0,
                "{what}: the content starts at {top}, the row ends at {}",
                row.top + THIN
            );
        }
    }

    #[test]
    fn the_info_and_the_toggle_share_one_thin_row_at_every_width_in_both_modes() {
        for kind in Kind::ALL {
            for height in HEIGHTS {
                for width in WIDTHS {
                    let (_temp, mut harness) = open(kind, width, height);
                    for source in [false, true] {
                        set_mode(&mut harness, kind, source);
                        let row = read_row(&mut harness);
                        check(
                            &row,
                            width,
                            &format!("{kind:?} {width}x{height} source={source}"),
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_toggle_does_not_move_between_rendered_and_source() {
        for kind in Kind::ALL {
            for width in WIDTHS {
                let (_temp, mut harness) = open(kind, width, 700.0);
                set_mode(&mut harness, kind, false);
                let rendered = read_row(&mut harness);
                set_mode(&mut harness, kind, true);
                let source = read_row(&mut harness);
                assert_eq!(
                    (rendered.rendered, rendered.source),
                    (source.rendered, source.source),
                    "{kind:?} at {width}"
                );
            }
        }
    }

    #[test]
    fn an_svg_shows_one_info_text_that_follows_the_mode() {
        let (_temp, mut harness) = open(Kind::Svg, 900.0, 700.0);
        set_mode(&mut harness, Kind::Svg, false);
        let rendered = read_row(&mut harness);
        assert_eq!(rendered.info.len(), 1, "{:?}", rendered.info);
        let text = &rendered.info[0].0;
        assert!(
            text.contains("SVG") && text.contains("120\u{d7}80") && text.contains(" B"),
            "the picture facts in Rendered, got {text:?}"
        );
        set_mode(&mut harness, Kind::Svg, true);
        let source = read_row(&mut harness);
        assert_eq!(source.info.len(), 1, "{:?}", source.info);
        let text = &source.info[0].0;
        assert!(
            text.contains("line") && !text.contains("SVG ") && !text.contains('\u{d7}'),
            "the text facts in Source, got {text:?}"
        );
        assert_eq!(
            text.matches(" B").count(),
            1,
            "the byte count appears once: {text:?}"
        );
    }

    #[test]
    fn nothing_else_is_painted_in_the_row() {
        // No second row: only the info and the toggle are painted in the band.
        for kind in [Kind::Markdown, Kind::Html] {
            let (_temp, mut harness) = open(kind, 900.0, 700.0);
            set_mode(&mut harness, kind, true);
            let output = harness.render_loaded();
            let header_bottom = harness.layout.card_header_height;
            let strays: Vec<_> = text_shapes(&output)
                .into_iter()
                .filter(|(text, rect)| {
                    rect.top() > header_bottom
                        && rect.bottom() < header_bottom + THIN
                        && text != "Rendered"
                        && text != "Source"
                        && !text.contains(" \u{b7} ")
                })
                .collect();
            assert!(strays.is_empty(), "{kind:?}: {strays:?}");
        }
    }

    const _: () = assert!(made_app::explorer_view::FILE_INFO_ROW_HEIGHT <= THIN);
    const _: () = assert!(made_app::explorer_view::FILE_INFO_ROW_HEIGHT >= 24.0);

    fn rects(shape: &egui::Shape) -> Vec<Rect> {
        match shape {
            egui::Shape::Rect(rect) => vec![rect.rect],
            egui::Shape::Vec(shapes) => shapes.iter().flat_map(rects).collect(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn the_selected_segment_paints_a_fill_lower_than_the_old_24px_button() {
        let (_temp, mut harness) = open(Kind::Markdown, 900.0, 700.0);
        let output = harness.render_loaded();
        let rendered = text_shapes(&output)
            .into_iter()
            .find(|(text, _)| text == "Rendered")
            .unwrap()
            .1;
        let fills: Vec<Rect> = output
            .shapes
            .iter()
            .flat_map(|clipped| rects(&clipped.shape))
            .filter(|rect| rect.contains_rect(rendered) && rect.height() < 24.0)
            .collect();
        assert!(
            !fills.is_empty(),
            "no fill under the Rendered label is thinner than 24"
        );
    }

    #[test]
    fn the_toggle_works_from_the_keyboard_with_a_24px_target() {
        let (_temp, mut harness) = open(Kind::Markdown, 900.0, 700.0);
        let source = read_row(&mut harness).source.unwrap();
        let mut reached = false;
        for _ in 0..16 {
            harness.key(Key::Tab, Modifiers::NONE);
            let focused = harness.ctx.memory(|memory| memory.focused());
            if let Some(response) = focused.and_then(|id| harness.ctx.read_response(id)) {
                if response.rect.contains(source.center()) {
                    assert!(
                        response.rect.height() >= 24.0 && response.rect.width() >= 24.0,
                        "{:?}",
                        response.rect
                    );
                    reached = true;
                    break;
                }
            }
        }
        assert!(reached, "Tab never reached the Source button");
        harness.key(Key::Enter, Modifiers::NONE);
        harness.settle();
        assert_eq!(harness.pane.doc_mode(), Some(DocMode::Source));
    }

    #[test]
    fn a_file_without_a_toggle_keeps_its_single_info_row() {
        let temp = tempfile::tempdir().unwrap();
        let root = workspace(temp.path(), "root", &[("a.txt", b"hello\nworld\n")]);
        let mut harness = PaneHarness::new(&root, 900.0, 700.0);
        harness.open(&root.join("a.txt"));
        harness.quiet();
        let output = harness.render_loaded();
        let shapes = text_shapes(&output);
        assert!(!shapes
            .iter()
            .any(|(text, _)| text == "Rendered" || text == "Source"));
        let header_bottom = harness.layout.card_header_height;
        let info: Vec<_> = shapes
            .iter()
            .filter(|(text, _)| text.contains(" \u{b7} "))
            .collect();
        assert_eq!(info.len(), 1, "{info:?}");
        assert!(
            (info[0].1.center().y - (header_bottom + 9.0)).abs() < 1.0,
            "{:?}",
            info[0].1
        );
    }

    /// A document that changed on disk, one whose save found a conflict, and a
    /// read-only one: the notice bands keep their place and the row is below.
    #[test]
    fn the_row_sits_below_a_stale_notice_and_a_conflict_band() {
        for kind in [Kind::Markdown, Kind::Svg] {
            for width in [900.0, 480.0, 340.0] {
                let (temp, mut harness) = open(kind, width, 700.0);
                set_mode(&mut harness, kind, true);
                harness.focus_editor();
                harness.type_text("<!-- mine -->");
                let file = temp.path().join("root").join(kind.file().0);
                fs::write(&file, b"theirs, by someone else\n").unwrap();
                harness.pump_until(|harness| harness.pane.notice() == Some(&Notice::DiskChanged));
                harness.settle();
                for source in [true, false] {
                    set_mode(&mut harness, kind, source);
                    let row = read_row_below(&mut harness, NOTICE_BAND);
                    check(
                        &row,
                        width,
                        &format!("{kind:?} stale {width} source={source}"),
                    );
                    assert_band_above(&mut harness, &row, "changed on disk");
                }

                harness.pane.answer_notice(NoticeAction::KeepMyEdits);
                harness.save_shortcut();
                harness.pump_until(|harness| harness.pane.notice() == Some(&Notice::Conflict));
                harness.settle();
                for source in [true, false] {
                    set_mode(&mut harness, kind, source);
                    let row = read_row_below(&mut harness, NOTICE_BAND);
                    check(
                        &row,
                        width,
                        &format!("{kind:?} conflict {width} source={source}"),
                    );
                }
            }
        }
    }

    /// The band's text is painted inside the band, above the row, and does not
    /// reach into it.
    #[track_caller]
    fn assert_band_above(harness: &mut PaneHarness, row: &Row, words: &str) {
        let output = harness.render_loaded();
        let band: Vec<_> = text_shapes(&output)
            .into_iter()
            .filter(|(text, rect)| {
                rect.top() >= row.header_bottom && rect.center().y < row.top && !text.is_empty()
            })
            .collect();
        assert!(
            band.iter().any(|(text, _)| text.contains(words)),
            "no band saying {words:?}: {band:?}"
        );
        assert!(band.iter().all(|(_, rect)| rect.bottom() <= row.top + 0.5));
    }

    #[test]
    fn a_read_only_document_has_its_row_right_below_the_header() {
        for kind in [Kind::Markdown, Kind::Html] {
            for width in [900.0, 340.0] {
                let (_temp, mut harness) = open_with(kind, width, 700.0, true);
                for source in [false, true] {
                    set_mode(&mut harness, kind, source);
                    let row = read_row(&mut harness);
                    check(
                        &row,
                        width,
                        &format!("{kind:?} read-only {width} source={source}"),
                    );
                    let text = output_text(&harness.render_loaded());
                    assert!(text.contains("read-only"), "{text}");
                }
            }
        }
    }

    // ── The segmented control ───────────────────────────────────────────────

    /// Every shape with the clip rectangle it is painted under.
    fn flat(output: &egui::FullOutput) -> Vec<(Rect, egui::Shape)> {
        fn visit(clip: Rect, shape: &egui::Shape, into: &mut Vec<(Rect, egui::Shape)>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| visit(clip, s, into)),
                other => into.push((clip, other.clone())),
            }
        }
        let mut found = Vec::new();
        for clipped in &output.shapes {
            visit(clipped.clip_rect, &clipped.shape, &mut found);
        }
        found
    }

    struct Segmented {
        outline: Rect,
        dividers: Vec<f32>,
        fills: Vec<(Rect, egui::Color32)>,
        labels: Vec<(String, Rect, egui::Color32, f32)>,
    }

    fn read_segmented(harness: &mut PaneHarness) -> Segmented {
        let output = harness.render_toggle();
        segmented_from(&output, harness.layout.card_header_height)
    }

    fn segmented_from(output: &egui::FullOutput, top: f32) -> Segmented {
        let shapes = flat(output);
        let in_row = |rect: Rect| rect.top() >= top && rect.bottom() <= top + THIN;
        let outlines: Vec<Rect> = shapes
            .iter()
            .filter_map(|(_, shape)| match shape {
                egui::Shape::Rect(rect)
                    if rect.stroke.color == made_app::theme::BORDER_CONTROL
                        && rect.fill == egui::Color32::TRANSPARENT
                        && in_row(rect.rect) =>
                {
                    Some(rect.rect)
                }
                _ => None,
            })
            .collect();
        assert_eq!(outlines.len(), 1, "one outline, got {outlines:?}");
        let dividers = shapes
            .iter()
            .filter_map(|(_, shape)| match shape {
                egui::Shape::LineSegment { points, stroke }
                    if stroke.color == made_app::theme::BORDER_CONTROL
                        && points[0].x == points[1].x
                        && in_row(Rect::from_two_pos(points[0], points[1])) =>
                {
                    Some(points[0].x)
                }
                _ => None,
            })
            .collect();
        let fills = shapes
            .iter()
            .filter_map(|(clip, shape)| match shape {
                egui::Shape::Rect(rect)
                    if rect.fill != egui::Color32::TRANSPARENT
                        && rect.stroke.width == 0.0
                        && in_row(rect.rect) =>
                {
                    Some((*clip, rect.fill))
                }
                _ => None,
            })
            .collect();
        let labels = shapes
            .iter()
            .filter_map(|(_, shape)| match shape {
                egui::Shape::Text(text)
                    if (text.galley.job.text == "Rendered" || text.galley.job.text == "Source")
                        && text.galley.rect.translate(text.pos.to_vec2()).center().y > top =>
                {
                    let format = &text.galley.job.sections[0].format;
                    Some((
                        text.galley.job.text.clone(),
                        text.galley.rect.translate(text.pos.to_vec2()),
                        format.color,
                        format.font_id.size,
                    ))
                }
                _ => None,
            })
            .collect();
        Segmented {
            outline: outlines[0],
            dividers,
            fills,
            labels,
        }
    }

    fn luminance(color: egui::Color32) -> f32 {
        let channel = |value: u8| {
            let value = f32::from(value) / 255.0;
            if value <= 0.03928 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
    }

    fn contrast(a: egui::Color32, b: egui::Color32) -> f32 {
        let (high, low) = (
            luminance(a).max(luminance(b)),
            luminance(a).min(luminance(b)),
        );
        (high + 0.05) / (low + 0.05)
    }

    #[test]
    fn the_toggle_is_one_outlined_box_with_one_divider_and_no_gap() {
        use made_app::theme;
        for kind in Kind::ALL {
            for source_shown in [false, true] {
                let (_temp, mut harness) = open(kind, 900.0, 700.0);
                set_mode(&mut harness, kind, source_shown);
                let toggle = read_segmented(&mut harness);
                let what = format!("{kind:?} source={source_shown}");
                let find = |name: &str| toggle.labels.iter().find(|label| label.0 == name).unwrap();
                let (rendered, source) = (find("Rendered"), find("Source"));
                // One outline, low and discreet, around both labels.
                assert!(
                    (toggle.outline.height() - theme::SEGMENT_BOX_HEIGHT).abs() < 0.1
                        && theme::SEGMENT_BOX_HEIGHT <= 16.0,
                    "{what}: {:?}",
                    toggle.outline
                );
                assert!(
                    toggle.outline.contains_rect(rendered.1.shrink(0.5)),
                    "{what}"
                );
                assert!(toggle.outline.contains_rect(source.1.shrink(0.5)), "{what}");
                // One divider, at the boundary of the two segments, no gap.
                assert_eq!(toggle.dividers.len(), 1, "{what}: {:?}", toggle.dividers);
                let divider = toggle.dividers[0];
                assert!(
                    rendered.1.right() < divider && divider < source.1.left(),
                    "{what}"
                );
                assert!(
                    ((divider - rendered.1.right()) - (source.1.left() - divider)).abs() <= 0.5,
                    "{what}: the labels are not centered in their segments"
                );
                assert!(
                    (rendered.1.center().x - (toggle.outline.left() + divider) / 2.0).abs() <= 0.5
                        && (source.1.center().x - (divider + toggle.outline.right()) / 2.0).abs()
                            <= 0.5,
                    "{what}: a label is off the center of its segment"
                );
                // The segments fill the box: no padding strip beyond the labels.
                assert!(
                    ((rendered.1.left() - toggle.outline.left())
                        - (toggle.outline.right() - source.1.right()))
                    .abs()
                        <= 0.5,
                    "{what}"
                );
                // Sizes: the project's smallest text, one center for everything.
                assert!(
                    rendered.3 == theme::SEGMENT_FONT && theme::SEGMENT_FONT >= 10.0,
                    "{what}: {}",
                    rendered.3
                );
                let center = toggle.outline.center().y;
                assert!(
                    (rendered.1.center().y - center).abs() <= 0.5
                        && (source.1.center().y - center).abs() <= 0.5,
                    "{what}"
                );
                // The selected segment: a brighter label and a soft fill that is
                // clipped to its side of the box, and only that one.
                let (selected, other) = if source_shown {
                    (source, rendered)
                } else {
                    (rendered, source)
                };
                assert_eq!(selected.2, theme::TEXT_PRIMARY, "{what}");
                assert_eq!(other.2, theme::TEXT_TERTIARY, "{what}");
                assert_eq!(toggle.fills.len(), 1, "{what}: {:?}", toggle.fills);
                let (clip, fill) = toggle.fills[0];
                assert_eq!(fill, theme::BG_SELECTED, "{what}: a very soft fill");
                if source_shown {
                    assert!((clip.left() - divider).abs() <= 0.5, "{what}: {clip:?}");
                    assert!(clip.right() >= toggle.outline.right() - 0.5, "{what}");
                } else {
                    assert!((clip.right() - divider).abs() <= 0.5, "{what}: {clip:?}");
                    assert!(clip.left() <= toggle.outline.left() + 0.5, "{what}");
                }
            }
        }
    }

    #[test]
    fn the_muted_labels_keep_a_4_5_to_1_contrast() {
        use made_app::theme;
        let soft = theme::BG_SELECTED;
        assert!(contrast(theme::TEXT_TERTIARY, theme::BG_CARD) >= 4.5);
        assert!(contrast(theme::TEXT_TERTIARY, soft) >= 4.5);
        assert!(contrast(theme::TEXT_SECONDARY, soft) >= 4.5);
        assert!(contrast(theme::TEXT_PRIMARY, soft) >= 4.5);
        assert!(
            contrast(theme::TEXT_PRIMARY, soft) > contrast(theme::TEXT_TERTIARY, soft),
            "the selected label is brighter"
        );
    }

    #[test]
    fn every_segment_is_a_24px_target_and_the_focus_ring_stays_inside_the_outline() {
        let (_temp, mut harness) = open(Kind::Markdown, 900.0, 700.0);
        let before = read_segmented(&mut harness);
        for label in ["Rendered", "Source"] {
            let at = before
                .labels
                .iter()
                .find(|l| l.0 == label)
                .unwrap()
                .1
                .center();
            let mut reached = None;
            for _ in 0..16 {
                harness.key(Key::Tab, Modifiers::NONE);
                let focused = harness.ctx.memory(|memory| memory.focused());
                if let Some(response) = focused.and_then(|id| harness.ctx.read_response(id)) {
                    if response.rect.contains(at) {
                        reached = Some(response.rect);
                        break;
                    }
                }
            }
            let target = reached.unwrap_or_else(|| panic!("Tab never reached {label}"));
            assert!(
                target.height() >= 24.0 && target.width() >= 24.0,
                "{label}: {target:?}"
            );
            let output = harness.render_loaded();
            let ring: Vec<Rect> = flat(&output)
                .into_iter()
                .filter_map(|(_, shape)| match shape {
                    egui::Shape::Rect(rect) if rect.stroke.color == made_app::theme::FOCUS => {
                        Some(rect.rect)
                    }
                    _ => None,
                })
                .filter(|rect| rect.center().y > harness.layout.card_header_height)
                .collect();
            assert!(
                ring.iter().any(|rect| before.outline.contains_rect(*rect)),
                "{label}: no focus ring inside the outline {:?}: {ring:?}",
                before.outline
            );
        }
    }

    #[test]
    fn the_outline_is_pinned_to_the_right_end_in_both_modes() {
        for width in [900.0, 340.0] {
            let (_temp, mut harness) = open(Kind::Markdown, width, 700.0);
            let rendered = read_segmented(&mut harness).outline;
            set_mode(&mut harness, Kind::Markdown, true);
            let source = read_segmented(&mut harness).outline;
            assert_eq!(rendered, source, "{width}");
            let pad = harness.layout.header_padding_x;
            assert!(
                (rendered.right() - (width - pad)).abs() <= 0.5,
                "{width}: {rendered:?}"
            );
        }
    }

    #[test]
    fn a_file_with_only_one_mode_shows_no_divider_and_no_dead_segment() {
        made_app::isolated_render::set_program(env!("CARGO_BIN_EXE_made-app").into());
        let temp = tempfile::tempdir().unwrap();
        let mut source = String::from(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\"><rect width=\"8\" height=\"8\"/><!--",
        );
        source.push_str(&"x".repeat(3 * 1024 * 1024));
        source.push_str("--></svg>");
        let root = workspace(temp.path(), "root", &[("big.svg", source.as_bytes())]);
        let mut harness = PaneHarness::new(&root, 900.0, 700.0);
        harness.pane.open_preview(root.join("big.svg"));
        harness.pump_until(|harness| {
            harness.pane.media().is_some_and(|media| {
                !media.is_loading() && media.info_line().is_some_and(|l| l.contains('\u{d7}'))
            }) && !harness.pane.preview_loading()
        });
        harness.settle();
        harness.quiet();
        let toggle = read_segmented(&mut harness);
        assert!(toggle.dividers.is_empty(), "{:?}", toggle.dividers);
        assert_eq!(toggle.labels.len(), 1, "{:?}", toggle.labels);
        assert_eq!(toggle.fills.len(), 1);
        let label = &toggle.labels[0];
        assert!(
            toggle.outline.contains_rect(label.1)
                && toggle.outline.width() < label.1.width() + 24.0,
            "{:?} around {:?}",
            toggle.outline,
            label.1
        );
    }

    // ── Long info, accessibility, content top, hover, drawing order ──────────

    #[test]
    fn a_long_info_text_is_elided_and_never_under_the_toggle() {
        let temp = tempfile::tempdir().unwrap();
        // About 400 KB of short lines: "405.0 KB · Markdown · 135001 lines".
        let big = "ab\n".repeat(135_000);
        let root = workspace(temp.path(), "root", &[("big.md", big.as_bytes())]);
        for width in [300.0, 240.0, 200.0] {
            let mut harness = PaneHarness::new(&root, width, 700.0);
            harness.pane.open_preview(root.join("big.md"));
            harness.pump_until(|harness| {
                harness.pane.preview_document().is_some() && !harness.pane.preview_loading()
            });
            harness.pane.set_doc_mode(DocMode::Source);
            harness.settle();
            harness.quiet();
            let row = read_row(&mut harness);
            check(&row, width, &format!("400 KB at {width}"));
            let output = harness.render_loaded();
            let elided = flat(&output).into_iter().any(|(_, shape)| match shape {
                egui::Shape::Text(text) => {
                    text.galley.job.text.contains(" lines")
                        && text.galley.rows[0]
                            .glyphs
                            .last()
                            .is_some_and(|g| g.chr == '\u{2026}')
                }
                _ => false,
            });
            let info = text_shapes(&output)
                .into_iter()
                .find(|(text, _)| text.contains(" lines"));
            // At 300 the compact text still fits; below that it must be cut.
            assert_eq!(elided, width < 300.0, "elision at {width}: {info:?}");
        }
    }

    #[test]
    fn the_segments_are_radio_buttons_with_a_label_and_a_selected_state() {
        use egui::accesskit::{Role, Toggled};
        let (_temp, mut harness) = open(Kind::Markdown, 900.0, 700.0);
        harness.ctx.enable_accesskit();
        let mut state = std::collections::BTreeMap::new();
        for source in [false, true] {
            set_mode(&mut harness, Kind::Markdown, source);
            for _ in 0..2 {
                let output = harness.render_loaded();
                let Some(update) = output.platform_output.accesskit_update else {
                    continue;
                };
                for (_, node) in update.nodes {
                    if let Some(label) = node.label() {
                        if label == "Rendered" || label == "Source" {
                            state.insert(label.to_owned(), (node.role(), node.toggled()));
                        }
                    }
                }
            }
            let expect = |name: &str, on: bool| {
                let (role, toggled) = state[name];
                assert_eq!(role, Role::RadioButton, "{name}");
                assert_eq!(
                    toggled,
                    Some(if on { Toggled::True } else { Toggled::False }),
                    "{name} with source={source}"
                );
            };
            expect("Rendered", !source);
            expect("Source", source);
        }
    }

    /// The smallest top of any clip rectangle that starts below the header: the
    /// top of what the card shows as its content.
    fn content_top(harness: &mut PaneHarness) -> f32 {
        let output = harness.render_loaded();
        let header = harness.layout.card_header_height;
        flat(&output)
            .into_iter()
            .map(|(clip, _)| clip)
            .filter(|clip| clip.top() > header + 1.0 && clip.height() > 50.0)
            .map(|clip| clip.top())
            .fold(f32::MAX, f32::min)
    }

    #[test]
    fn the_content_starts_exactly_below_the_row_and_other_files_are_unchanged() {
        for kind in Kind::ALL {
            for height in [700.0, 480.0] {
                let (_temp, mut harness) = open(kind, 900.0, height);
                let header = harness.layout.card_header_height;
                set_mode(&mut harness, kind, true);
                assert_eq!(
                    content_top(&mut harness),
                    header + made_app::explorer_view::FILE_INFO_ROW_HEIGHT,
                    "{kind:?} source at {height}"
                );
            }
        }
        // A text file: the 18px meta row and 6px inset, none of it at 480 high.
        let temp = tempfile::tempdir().unwrap();
        let root = workspace(temp.path(), "root", &[("a.txt", b"hello\nworld\n")]);
        for (height, below) in [(700.0, 18.0 + 6.0), (480.0, 6.0)] {
            let mut harness = PaneHarness::new(&root, 900.0, height);
            harness.open(&root.join("a.txt"));
            harness.quiet();
            let header = harness.layout.card_header_height;
            assert_eq!(
                content_top(&mut harness),
                header + below,
                "text at {height}"
            );
        }
    }

    #[test]
    fn hover_softens_the_other_segment_and_shows_the_pointer() {
        use made_app::theme;
        let (_temp, mut harness) = open(Kind::Markdown, 900.0, 700.0);
        let at = read_segmented(&mut harness)
            .labels
            .iter()
            .find(|label| label.0 == "Source")
            .unwrap()
            .1
            .center();
        harness.frame_loaded(&|| vec![egui::Event::PointerMoved(at)]);
        let output = harness.frame_loaded(&|| vec![egui::Event::PointerMoved(at)]);
        assert_eq!(
            output.platform_output.cursor_icon,
            egui::CursorIcon::PointingHand
        );
        let toggle = read_segmented_of(&harness_output(&mut harness, at), &harness);
        assert_eq!(toggle.fills.len(), 2, "{:?}", toggle.fills);
        let colors: Vec<_> = toggle.fills.iter().map(|(_, color)| *color).collect();
        assert!(colors.contains(&theme::BG_SELECTED), "{colors:?}");
        assert!(
            colors.contains(&theme::BG_SELECTED.gamma_multiply(0.5)),
            "hover is half of the selected fill: {colors:?}"
        );
        let source = toggle
            .labels
            .iter()
            .find(|label| label.0 == "Source")
            .unwrap();
        assert_eq!(
            source.2,
            theme::TEXT_SECONDARY,
            "the hovered label brightens"
        );
    }

    /// One frame with the pointer at `at`.
    fn harness_output(harness: &mut PaneHarness, at: egui::Pos2) -> egui::FullOutput {
        harness.frame_loaded(&|| vec![egui::Event::PointerMoved(at)])
    }

    fn read_segmented_of(output: &egui::FullOutput, harness: &PaneHarness) -> Segmented {
        segmented_from(output, harness.layout.card_header_height)
    }

    /// In every painted frame, the size of the SVG is in the info text exactly
    /// when its picture is shown; while the drawing is pending a frame is
    /// asked for in time to renew it, and at rest none is. The card takes the drawing once per
    /// frame, before it builds the info text, so this holds whenever the drawing
    /// lands. Without that first take the frame that takes the drawing in
    /// `MediaView::ui` has no size in its info text yet.
    #[test]
    fn in_every_frame_the_size_is_in_the_info_exactly_when_the_picture_is_shown() {
        made_app::isolated_render::set_program(env!("CARGO_BIN_EXE_made-app").into());
        let temp = tempfile::tempdir().unwrap();
        let (name, bytes) = Kind::Svg.file();
        let root = workspace(temp.path(), "root", &[(name, bytes)]);
        let mut harness = PaneHarness::new(&root, 900.0, 700.0);
        harness.pane.open_preview(root.join(name));
        let started = std::time::Instant::now();
        let mut frames_with_the_toggle = 0;
        loop {
            let output = harness.render_loaded();
            let texts = text_shapes(&output);
            let says = |needle: &str| texts.iter().any(|(text, _)| text.contains(needle));
            let delay = output
                .viewport_output
                .values()
                .map(|viewport| viewport.repaint_delay)
                .min()
                .unwrap();
            if says("Rendered") {
                frames_with_the_toggle += 1;
                let pending = says("Rendering");
                assert_eq!(
                    says("\u{d7}"),
                    !pending,
                    "a frame showed the picture without its size or the size without the picture"
                );
                if pending {
                    // A drawing lapses unless a frame renews it within 500 ms,
                    // so a pending one asks for a frame in half that; the
                    // finished drawing wakes the window itself.
                    assert!(
                        delay <= Duration::from_millis(250),
                        "no renewal asked while pending: {delay:?}"
                    );
                } else {
                    break;
                }
            }
            assert!(started.elapsed() < Duration::from_secs(20), "never drawn");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(frames_with_the_toggle >= 1);
        // At rest nothing asks for another frame: fades and the like end, and
        // nothing keeps repainting once the drawing is taken.
        let mut delay = Duration::ZERO;
        for _ in 0..400 {
            delay = harness
                .render()
                .viewport_output
                .values()
                .map(|viewport| viewport.repaint_delay)
                .min()
                .unwrap();
            if delay > Duration::from_secs(3600) {
                break;
            }
            // Timers of the pane (such as its refresh poll) run on real time.
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            delay > Duration::from_secs(3600),
            "repaints at rest: {delay:?}"
        );
    }
}

/// Clipboard keys reach the window as plain keys, for the terminal. Every
/// other surface with the keyboard still copies and pastes with them.
#[test]
fn copy_works_in_the_rename_field_and_the_rendered_view_of_the_app() {
    if isolated("copy_works_in_the_rename_field_and_the_rendered_view_of_the_app") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "ws", &[("notes.md", b"copy these words\n")]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(&root);
    app.wait_ready(id);
    let copied = |app: &mut AppHarness| {
        let output = app.render_events(vec![egui::Event::Key {
            key: Key::C,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: COMMAND,
        }]);
        output
            .platform_output
            .commands
            .iter()
            .find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            })
    };

    let tree = app.explorer(id).tree_focus_id();
    app.focus(tree);
    app.key(Key::Home, Modifiers::NONE);
    app.key(Key::F2, Modifiers::NONE);
    app.settle();
    assert!(app.explorer(id).file_ops().inline().is_some());
    assert_eq!(copied(&mut app).as_deref(), Some("notes"));
    app.key(Key::Escape, Modifiers::NONE);
    app.settle();

    app.open_row(id, 0);
    app.pump_until(|app| {
        app.render()
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains("copy these words")))
    });
    let output = app.render();
    let line = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text().contains("copy these words") => {
                Some(text.visual_bounding_rect())
            }
            _ => None,
        })
        .unwrap();
    let (from, to) = (
        line.left_center() - egui::vec2(2.0, 0.0),
        line.right_center() + egui::vec2(2.0, 0.0),
    );
    app.render_events(vec![egui::Event::PointerMoved(from)]);
    app.render_events(vec![pointer_button(from, true)]);
    app.render_events(vec![egui::Event::PointerMoved(line.center())]);
    app.render_events(vec![egui::Event::PointerMoved(to)]);
    app.render_events(vec![pointer_button(to, false)]);
    assert_eq!(copied(&mut app).as_deref(), Some("copy these words"));
}
