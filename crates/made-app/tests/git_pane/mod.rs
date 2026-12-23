//! A pane laid out like the app, with real git behind its git view, its diff
//! and its branch list.
//!
//! Shared by `diff_view.rs` and `branch_switcher.rs`, which also declare
//! `app_harness` and `painted`. The reads and writes run through the same
//! `GitDiffReads` and `BranchOps` the workbench uses, and the pump here does
//! what `Workbench::pump_git_diff` and `pump_branches` do. What only one of
//! the two uses is an `impl GitPane` in that binary.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;
use made_app::branch_switcher::BranchRequest;
use made_app::explorer_view::{ExplorerGitChrome, ExplorerPane, GitHeader};
use made_app::theme;
use made_app::wake::AppWake;
use made_app::worktree::{
    BranchOps, BranchWrite, GitDiffReads, GitGate, GitHistoryReads, GitRunner, GitStatusRead,
    HistoryQuery,
};
use made_app::DiagnosticLog;
use made_explorer::root_switch::RootGeneration;

use crate::app_harness::pointer_button;
use crate::painted::output_text;

/// Every painted text with its position.
pub fn positions(output: &egui::FullOutput) -> Vec<(String, egui::Pos2)> {
    fn visit(shape: &egui::Shape, found: &mut Vec<(String, egui::Pos2)>) {
        match shape {
            egui::Shape::Text(text) => {
                found.push((text.galley.job.text.clone(), text.pos));
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut found);
    }
    found
}

/// How long a wait for a worker, the watcher or a repaint may take. Generous:
/// the suites run in parallel on a loaded machine, and a wait that is over
/// early costs nothing because every wait ends the moment its condition holds.
/// `MADE_TEST_PATIENCE_SECS` raises it further.
pub fn patience() -> Duration {
    let secs = std::env::var("MADE_TEST_PATIENCE_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(120);
    Duration::from_secs(secs)
}

/// The egui context and the pane that is painted in it.
pub struct View {
    pub ctx: egui::Context,
    pub pane: ExplorerPane,
    pub log: DiagnosticLog,
    pub width: f32,
    pub height: f32,
    pub layout: theme::Layout,
}

impl View {
    /// The response a widget painted last frame.
    pub fn response(&self, id: egui::Id) -> egui::Response {
        self.ctx
            .read_response(id)
            .unwrap_or_else(|| panic!("widget {id:?} was not rendered"))
    }
}

/// One pane laid out like the app (left surface and explorer card), whose
/// git status, diff and branch reads and writes are made by real git the way
/// the workbench makes them.
pub struct GitPane {
    pub h: View,
    pub reads: GitDiffReads,
    /// How many diff reads were asked for.
    #[allow(dead_code)] // shared by several test binaries; each uses a part
    pub diff_asked: usize,
    pub history: GitHistoryReads,
    /// Every history read the commit list asked for, in order.
    #[allow(dead_code)] // shared by several test binaries; each uses a part
    pub history_asked: Vec<HistoryQuery>,
    pub ops: BranchOps,
    pub runner: GitRunner,
    pub root: PathBuf,
    time: f64,
    serial: u64,
    /// A branch write was running at the last frame.
    writing: bool,
    /// Every write the branch list asked for, in order.
    pub writes: Vec<BranchWrite>,
}

impl GitPane {
    pub fn new(root: &Path) -> Self {
        Self::build(
            root,
            GitDiffReads::new(GitRunner::with_program("git")),
            BranchOps::new(GitRunner::with_program("git")),
            1280.0,
            800.0,
        )
    }

    pub fn build(
        root: &Path,
        reads: GitDiffReads,
        ops: BranchOps,
        width: f32,
        height: f32,
    ) -> Self {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        // Tooltips show at once in these tests.
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0;
        });
        let mut pane = ExplorerPane::new(root, RootGeneration::INITIAL);
        let mut log = DiagnosticLog::new();
        let deadline = Instant::now() + patience();
        while !(pane.is_root_ready() && (pane.has_watcher() || !pane.watcher_loading())) {
            pane.tick(&mut log);
            assert!(
                Instant::now() < deadline,
                "the root did not load; error={:?} watcher_loading={} watcher_error={:?}",
                pane.root_error(),
                pane.watcher_loading(),
                pane.watcher_error()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            pane.watcher_error().is_none(),
            "the watcher failed to install: {:?}",
            pane.watcher_error()
        );
        let root = pane.root().expect("root").to_path_buf();
        // The explorer root is the top level of these repositories: the
        // discard actions are offered once the git view lists rows.
        pane.set_discard_root(Some((&root, PathBuf::new())));
        let mut pane = Self {
            h: View {
                ctx,
                pane,
                log,
                width,
                height,
                layout: theme::Layout::for_window(width, height),
            },
            reads,
            diff_asked: 0,
            history: GitHistoryReads::with_wake(GitRunner::with_program("git"), AppWake::new()),
            history_asked: Vec::new(),
            ops,
            runner: GitRunner::with_program("git"),
            root,
            serial: 0,
            time: 100.0,
            writing: false,
            writes: Vec::new(),
        };
        pane.sync_status();
        pane.settle();
        pane.show_git_view();
        pane
    }

    pub fn gate(&self) -> GitGate {
        GitGate {
            generation: self.h.pane.generation(),
            epoch: 0,
        }
    }

    /// Read the head and the status with git and hand them to the pane as the
    /// workbench does.
    pub fn sync_status(&mut self) {
        let metadata = self.runner.read_metadata(&self.root);
        let read = self.runner.read_status(&self.root, Some(&self.root));
        let GitStatusRead::Ready(snapshot) = read else {
            panic!("the status read failed: {read:?}");
        };
        self.serial += 1;
        self.h.pane.apply_git_chrome(ExplorerGitChrome {
            header: GitHeader {
                show_icon: true,
                branch: metadata.branch.clone(),
                detached: metadata.detached,
                commit_abbrev: metadata.commit_abbrev.clone(),
                commit_subject: metadata.commit_subject.clone(),
                ..GitHeader::default()
            },
            status: Some(snapshot),
            serial: self.serial,
            ..ExplorerGitChrome::default()
        });
    }

    pub fn pump_diff(&mut self) {
        if let Some(request) = self.h.pane.take_diff_request() {
            let gate = self.gate();
            self.diff_asked += 1;
            self.reads.request(gate, self.root.clone(), request);
        }
        let gate = self.gate();
        for reply in self.reads.poll(gate) {
            self.h.pane.apply_diff_reply_fingerprinted(
                &reply.request,
                reply.read,
                reply.fingerprint,
            );
        }
    }

    fn pump_history(&mut self) {
        let gate = self.gate();
        let now = Instant::now();
        for (query, answer) in self.history.poll(gate) {
            self.h.pane.history_mut().apply(&query, answer, now);
        }
        if let Some(query) = self.h.pane.history_mut().take_request(now) {
            self.history_asked.push(query);
            self.history.request(gate, self.root.clone(), query);
        }
    }

    fn pump_branches(&mut self) {
        let gate = self.gate();
        while let Some(request) = self.h.pane.take_branch_request() {
            match request {
                BranchRequest::List => self.ops.request_list(gate, self.root.clone()),
                BranchRequest::Write(write) => {
                    self.writes.push(write.clone());
                    if self.ops.write(gate, self.root.clone(), write).is_err() {
                        self.h.pane.branch_write_busy();
                    }
                }
            }
        }
        for reply in self.ops.poll(gate) {
            self.h.pane.apply_branch_reply(reply);
        }
        let writing = self.ops.is_writing();
        if self.writing && !writing {
            self.sync_status();
        }
        self.writing = writing;
    }

    /// One frame with the left surface on the left and the explorer card on
    /// the right, both of the pane, like the whole app lays them out.
    pub fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.pump_diff();
        self.pump_history();
        self.pump_branches();
        let h = &mut self.h;
        h.pane.tick(&mut h.log);
        self.time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(h.width, h.height),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let split = (h.width * 0.6).floor();
        let left = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(split, h.height));
        let right = egui::Rect::from_min_size(
            egui::pos2(split, 0.0),
            egui::vec2(h.width - split, h.height),
        );
        let mut output = h.ctx.run_ui(raw, |ui| {
            ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
                let _ = h.pane.preview_ui(ui, &mut h.log, &h.layout);
            });
            ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| {
                h.pane.tree_ui(ui, &mut h.log, &h.layout);
            });
            // The Undo all dialog covers the whole pane, as the workspace
            // hosts it.
            let whole = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(h.width, h.height));
            h.pane.discard_dialog_ui(ui, whole, &h.layout);
        });
        output.textures_delta.clear();
        output
    }

    pub fn settle(&mut self) -> egui::FullOutput {
        self.frame(Vec::new());
        self.frame(Vec::new())
    }

    #[track_caller]
    pub fn pump_until(&mut self, mut done: impl FnMut(&mut Self) -> bool) -> egui::FullOutput {
        let deadline = Instant::now() + patience();
        loop {
            let output = self.frame(Vec::new());
            if done(self) {
                return output;
            }
            assert!(Instant::now() < deadline, "pump_until timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Click the widget `id`, which must have been painted, after it has been
    /// seen for longer than any confirming action waits before it acts.
    pub fn click(&mut self, id: egui::Id) {
        self.settle();
        for _ in 0..6 {
            self.time += 0.1;
            self.settle();
        }
        let position = self.h.response(id).rect.center();
        self.frame(vec![egui::Event::PointerMoved(position)]);
        self.frame(vec![pointer_button(position, true)]);
        self.frame(vec![pointer_button(position, false)]);
    }

    pub fn show_git_view(&mut self) {
        let id = self.h.pane.ui_scope().with("source-control");
        self.click(id);
        self.settle();
        assert!(self.h.pane.source_control_open());
    }

    pub fn key(&mut self, key: egui::Key, modifiers: egui::Modifiers) -> egui::FullOutput {
        let mut output = None;
        for pressed in [true, false] {
            let frame = self.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            }]);
            output.get_or_insert(frame);
        }
        output.expect("a frame")
    }

    pub fn type_text(&mut self, text: &str) {
        self.frame(vec![egui::Event::Text(text.to_owned())]);
    }

    pub fn text(&mut self) -> String {
        output_text(&self.settle())
    }
}
