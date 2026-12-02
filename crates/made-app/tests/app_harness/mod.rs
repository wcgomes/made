//! The whole app in a headless egui context: workspace tabs, a real shell,
//! the explorer and the file view.
//!
//! Shared by every test binary that drives the app. It holds only what each of
//! them uses; a binary adds the rest as its own `impl AppHarness`.

#[path = "../bounded_child/mod.rs"]
mod bounded_child;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use bounded_child::BoundedOutput;
use eframe::egui;
use made_app::app::{AppModel, AppOptions, WorkspaceId};
use made_app::explorer_view::ExplorerPane;
use made_app::theme;
use made_app::workspace::{LaunchPlan, WorkspaceLaunch, WorkspaceSource};
use made_app::Workbench;

pub fn pointer_button(position: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos: position,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

/// The whole app (workspace tabs, a real shell, the explorer and the file
/// view) in a headless egui context.
pub struct AppHarness {
    pub ctx: egui::Context,
    pub model: AppModel,
    pub width: f32,
    pub height: f32,
    pub time: f64,
    pub commands: Vec<egui::ViewportCommand>,
    /// OS focus reported for the window; `None` reports nothing.
    pub window_focused: Option<bool>,
}

impl AppHarness {
    pub fn new(model: AppModel, width: f32, height: f32) -> Self {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        Self {
            ctx,
            model,
            width,
            height,
            time: 0.0,
            commands: Vec::new(),
            window_focused: None,
        }
    }

    /// An app with no workspace yet.
    pub fn empty(width: f32, height: f32) -> Self {
        Self::new(
            AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new()),
            width,
            height,
        )
    }

    /// Open `path` as a new workspace tab and return its id.
    pub fn open_workspace(&mut self, path: &Path) -> WorkspaceId {
        self.model
            .open_plan(LaunchPlan::open(path, WorkspaceSource::Picker).unwrap());
        self.model.ensure_workbench();
        self.model.active_workspace_id().expect("active workspace")
    }

    pub fn render_events(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.model.logic(&self.ctx);
        self.time += 1.0 / 60.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(self.width, self.height),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        if let Some(focused) = self.window_focused {
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .focused = Some(focused);
        }
        let mut output = self.ctx.run_ui(raw, |ui| self.model.ui(ui));
        output.textures_delta.clear();
        self.commands.extend(viewport_commands(&output));
        output
    }

    pub fn render(&mut self) -> egui::FullOutput {
        self.render_events(Vec::new())
    }

    pub fn settle(&mut self) -> egui::FullOutput {
        for _ in 0..3 {
            self.render();
        }
        self.render()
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

    pub fn workbench(&self, id: WorkspaceId) -> &Workbench {
        self.model.workspace(id).expect("workspace")
    }

    pub fn explorer(&self, id: WorkspaceId) -> &ExplorerPane {
        self.workbench(id).explorer().expect("explorer")
    }

    pub fn response(&self, id: egui::Id) -> egui::Response {
        self.ctx
            .read_response(id)
            .unwrap_or_else(|| panic!("widget {id:?} was not rendered"))
    }

    /// Click `id` after it has been seen for longer than any confirming action
    /// waits before it acts.
    pub fn click(&mut self, id: egui::Id) {
        self.settle();
        for _ in 0..6 {
            self.time += 0.1;
            self.render();
        }
        let position = self.response(id).rect.center();
        self.render_events(vec![egui::Event::PointerMoved(position)]);
        self.render_events(vec![pointer_button(position, true)]);
        self.render_events(vec![pointer_button(position, false)]);
    }

    /// Wait until the workspace's explorer listed its root and the shell runs.
    pub fn wait_ready(&mut self, id: WorkspaceId) {
        self.pump_until(|harness| {
            harness
                .model
                .workspace(id)
                .and_then(Workbench::explorer)
                .is_some_and(ExplorerPane::is_root_ready)
        });
        self.pump_until(|harness| {
            harness
                .model
                .workspace(id)
                .and_then(Workbench::terminal)
                .is_some_and(made_app::TerminalPane::is_running)
        });
    }
}

impl Drop for AppHarness {
    fn drop(&mut self) {
        self.model.shutdown();
    }
}

/// Run the calling test in a child process with an isolated HOME, runtime and
/// app-data tree, so an app-level test never touches the developer's real
/// state. Returns `true` in the parent (the child already ran the test).
pub fn isolated(name: &str) -> bool {
    if std::env::var_os("MADE_UI_MODEL_CHILD").is_some() {
        crate::private_home::require();
        return false;
    }
    let home = tempfile::tempdir().unwrap();
    let tmp = home.path().join("tmp");
    let runtime = home.path().join("runtime");
    let roaming = home.path().join("AppData").join("Roaming");
    let local = home.path().join("AppData").join("Local");
    for directory in [&tmp, &runtime, &roaming, &local] {
        fs::create_dir_all(directory).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    crate::private_home::mark(&mut command, home.path());
    command
        .args(["--exact", name, "--nocapture"])
        .env("MADE_UI_MODEL_CHILD", "1")
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .env("TMPDIR", &tmp)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("APPDATA", &roaming)
        .env("LOCALAPPDATA", &local);
    command.env_remove(made_bridge::config::CONFIG_CONTENT_ENV);
    command.env_remove(made_platform::SHELL_ENV);
    if Path::new("/bin/bash").exists() {
        command.env("SHELL", "/bin/bash");
    }
    let plugins = crate::support::StagedPlugins::stage("file-view");
    crate::support::stage_shipped_claude_plugin();
    command.env(
        made_platform::PLUGIN_DIR_ENV,
        plugins.package("opencode-made"),
    );
    let output = command.bounded_output(None);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

/// Whether `output` asked the window to cancel a close, or to close.
pub fn viewport_commands(output: &egui::FullOutput) -> Vec<egui::ViewportCommand> {
    output
        .viewport_output
        .values()
        .flat_map(|viewport| viewport.commands.clone())
        .collect()
}
