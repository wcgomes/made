//! Headless harnesses for the editable file view.
//!
//! `PaneHarness` drives one `ExplorerPane` and its file view card in a bare egui
//! context: real layout, real text editing, real background workers, no window,
//! GPU or terminal. `output_text` and `section_color` read what a frame painted.
//!
//! Shared by `file_view_editing.rs` and `unsaved_edits.rs`; each binary uses a
//! different subset, so unused helpers are expected.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;
use made_app::explorer_view::{ExplorerPane, PreviewAction, PreviewUiAction};
use made_app::theme;
use made_app::DiagnosticLog;
use made_explorer::root_switch::RootGeneration;

pub const COMMAND: egui::Modifiers = egui::Modifiers::COMMAND;

pub struct PaneHarness {
    pub ctx: egui::Context,
    pub pane: ExplorerPane,
    pub log: DiagnosticLog,
    pub width: f32,
    pub height: f32,
    pub layout: theme::Layout,
    time: f64,
    /// The action the file view asked for in the latest frame.
    pub last_action: PreviewUiAction,
    /// How many frames asked to close the file view.
    pub closes: usize,
    copied: Option<String>,
}

impl PaneHarness {
    pub fn new(root: &Path, width: f32, height: f32) -> Self {
        Self::with_generation(root, RootGeneration::INITIAL, width, height)
    }

    pub fn with_generation(
        root: &Path,
        generation: RootGeneration,
        width: f32,
        height: f32,
    ) -> Self {
        let mut harness = Self::around(ExplorerPane::new(root, generation), width, height);
        harness.pump_until(|harness| harness.pane.is_root_ready());
        harness
    }

    /// Hand a pane built elsewhere (for example one that adopted a retained
    /// file view) to a fresh egui context.
    pub fn around(pane: ExplorerPane, width: f32, height: f32) -> Self {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        Self {
            ctx,
            pane,
            log: DiagnosticLog::new(),
            width,
            height,
            layout: theme::Layout::for_window(width, height),
            time: 0.0,
            last_action: PreviewUiAction::None,
            closes: 0,
            copied: None,
        }
    }

    fn raw(&mut self, events: Vec<egui::Event>) -> egui::RawInput {
        self.time += 1.0 / 60.0;
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(self.width, self.height),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        }
    }

    /// Run one frame with `events`, ticking the pane first like the workbench.
    pub fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.pane.tick(&mut self.log);
        let raw = self.raw(events);
        let mut action = PreviewUiAction::None;
        let mut output = self.ctx.run_ui(raw, |ui| {
            // The app decides this at the start of every frame.
            made_app::theme::track_focus_visible(ui.ctx());
            action = self.pane.preview_ui(ui, &mut self.log, &self.layout);
        });
        self.last_action = action;
        if action == PreviewUiAction::Close {
            self.closes += 1;
        }
        output.textures_delta.clear();
        for command in &output.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.copied = Some(text.clone());
            }
        }
        output
    }

    /// The text of the latest copy to the clipboard, if any.
    pub fn copied_text(&self) -> Option<String> {
        self.copied.clone()
    }

    pub fn render(&mut self) -> egui::FullOutput {
        self.frame(Vec::new())
    }

    /// Two idle frames: what the header shows lags the editor by one frame,
    /// and widget responses are read one frame behind.
    pub fn settle(&mut self) -> egui::FullOutput {
        self.render();
        self.render()
    }

    /// Jump the egui clock forward, as if the user paused.
    pub fn advance(&mut self, seconds: f64) {
        self.time += seconds;
        self.render();
    }

    #[track_caller]
    pub fn pump_until(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.render();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "pump_until timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Open `path` in the file view and wait until it is loaded.
    pub fn open(&mut self, path: &Path) {
        self.pane.open_preview(path.to_path_buf());
        self.pump_until(|harness| {
            harness.pane.preview_document().is_some() && !harness.pane.preview_loading()
        });
        self.render();
        self.render();
    }

    /// Give the text editor keyboard focus the way a click would.
    pub fn focus_editor(&mut self) {
        let id = self.pane.editor_id();
        self.ctx.memory_mut(|memory| memory.request_focus(id));
        self.render();
        self.render();
    }

    pub fn type_text(&mut self, text: &str) -> egui::FullOutput {
        self.frame(vec![egui::Event::Text(text.to_owned())])
    }

    /// Press and release `key`. Returns the output of the frame that saw the
    /// press, where clipboard and other commands show.
    pub fn key(&mut self, key: egui::Key, modifiers: egui::Modifiers) -> egui::FullOutput {
        let pressed = self.frame(vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]);
        self.frame(vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers,
        }]);
        pressed
    }

    pub fn save_shortcut(&mut self) {
        self.key(egui::Key::S, COMMAND);
    }

    pub fn response(&self, id: egui::Id) -> egui::Response {
        self.ctx
            .read_response(id)
            .unwrap_or_else(|| panic!("widget {id:?} was not rendered"))
    }

    pub fn click(&mut self, id: egui::Id) {
        self.render();
        self.render();
        let position = self.response(id).rect.center();
        self.frame(vec![egui::Event::PointerMoved(position)]);
        self.frame(vec![pointer_button(position, true)]);
        self.frame(vec![pointer_button(position, false)]);
    }

    pub fn action_id(&self, action: PreviewAction) -> egui::Id {
        self.pane.preview_action_id(action)
    }

    pub fn click_action(&mut self, action: PreviewAction) {
        let id = self.action_id(action);
        self.click(id);
    }

    /// Wait for a save started by the shortcut or the control to finish.
    pub fn wait_saved(&mut self) {
        self.pump_until(|harness| !harness.pane.save_in_flight());
    }
}

/// A workspace root holding `files` (name, content), canonicalized.
pub fn workspace(temp: &Path, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
    let root = temp.join(name);
    fs::create_dir_all(&root).unwrap();
    for (file, content) in files {
        let path = root.join(file);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }
    root.canonicalize().unwrap()
}

#[path = "../painted/mod.rs"]
mod painted;
pub use painted::output_text;

// ── Whole-app harness ───────────────────────────────────────────────────────

#[path = "../app_harness/mod.rs"]
mod app_core;
pub use app_core::*;
use made_app::app::WorkspaceId;
use made_app::Workbench;

impl AppHarness {
    pub fn workbench_mut(&mut self, id: WorkspaceId) -> &mut Workbench {
        self.model.workspace_mut(id).expect("workspace")
    }

    pub fn key(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
        for pressed in [true, false] {
            self.render_events(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            }]);
        }
    }

    pub fn type_text(&mut self, text: &str) {
        self.render_events(vec![egui::Event::Text(text.to_owned())]);
    }

    /// Type a command into the workspace's shell.
    pub fn shell(&mut self, id: WorkspaceId, command: &str) {
        let mut log = DiagnosticLog::new();
        let terminal = self.workbench_mut(id).terminal_mut().unwrap();
        for ch in command.chars() {
            terminal.send_key(
                made_terminal::Key::Char(ch),
                made_terminal::Modifiers::default(),
                &mut log,
            );
        }
        terminal.send_key(
            made_terminal::Key::Enter,
            made_terminal::Modifiers::default(),
            &mut log,
        );
    }

    /// Open the file at `index` of the tree (a flat root) in the file view.
    pub fn open_row(&mut self, id: WorkspaceId, index: usize) {
        let row = self.explorer(id).row_widget_id(index);
        self.click(row);
    }

    pub fn focus(&mut self, id: egui::Id) {
        // As if Tab moved it there, so focus rings show.
        made_app::theme::note_keyboard_focus(&self.ctx);
        self.ctx.memory_mut(|memory| memory.request_focus(id));
        self.settle();
    }
}

// ── A fake integration client and file system snapshots ─────────────────────

use std::collections::BTreeMap;

/// Every file under `dir` with its bytes and modification time: any write,
/// create, rename or delete changes the snapshot.
pub fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, Option<std::time::SystemTime>)> {
    fn walk(dir: &Path, found: &mut BTreeMap<PathBuf, (Vec<u8>, Option<std::time::SystemTime>)>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.insert(path.clone(), (Vec::new(), None));
                walk(&path, found);
            } else {
                let modified = fs::metadata(&path).and_then(|meta| meta.modified()).ok();
                found.insert(
                    path.clone(),
                    (fs::read(&path).unwrap_or_default(), modified),
                );
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(dir, &mut found);
    found
}
