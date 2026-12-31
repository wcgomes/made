//! Headless egui UI-model test: picker -> selected folder -> workspace
//! surfaces, without a display, GPU, window, PTY, or bridge.

mod bounded_child;
mod private_home;
mod support;

use std::fs;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui;
use made_app::app::{AppModel, AppOptions, WorkspaceId};
use made_app::cli::LaunchArgs;
use made_app::explorer_icons;
use made_app::explorer_view::{ExplorerPane, PreviewAction};
use made_app::integrations::claude_code;
use made_app::integrations::grok::{self, GrokDiagnosticsHold, GrokRunningHold};
use made_app::integrations::{IntegrationRef, CLAUDE_CODE, CODEX, GROK, OPENCODE};
use made_app::tab_strip::{Slot, TabMember};
use made_app::ui::{
    about_diagnostics_toggle_id, diagnostics_copy_id, diagnostics_previous_log_copy_id,
    diagnostics_previous_log_path_id, explorer_splitter_id, picker_control_id,
    picker_current_target, picker_list_id, picker_path_id, ssh_field_id, top_action_id,
    top_workspace_action_id, workspace_tab_close_id, workspace_tab_id,
};
use made_app::ui::{
    group_member_icon_id, tab_file_member_icon_id, tab_member_icon_id, tab_menu_launch_id,
    tab_menu_remove_id, tab_menu_ungroup_id, tab_slot_close_id, tab_slot_id,
};
use made_app::workbench::LeftSurface;
use made_app::workspace::{
    LaunchPlan, Surfaces, WorkspaceLaunch, WorkspaceSelection, WorkspaceSource,
};
use made_app::workspace_picker::WorkspacePicker;
use made_app::{TerminalTarget, Workbench};
use made_platform::native_backdrop::{NativeBackdropKind, NativeBackdropStatus};
use serde_json::{json, Value};
use tungstenite::{Message, WebSocket};

/// The Open workspace launch button for `terminal` or a catalog TUI's menu
/// item id.
fn launch_item(key: &str) -> egui::Id {
    use made_app::open_workspace::LaunchKind;
    let kind = if key == "terminal" {
        LaunchKind::Terminal
    } else {
        LaunchKind::Tui(
            *made_app::integrations::PRODUCT
                .iter()
                .find(|tui| tui.descriptor().menu_item_id == key)
                .expect("catalog entry"),
        )
    };
    made_app::ui::launch_button_id(kind)
}

fn raw_input() -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 620.0),
        )),
        ..Default::default()
    }
}

#[test]
fn egui_win_does_not_swallow_terminal_clipboard_keys() {
    assert!(
        !made_app::native_options().clipboard_shortcuts,
        "egui-winit must not consume Ctrl/Cmd+C/X/V before the terminal encoder"
    );
}

#[test]
fn native_window_carries_the_embedded_app_icon() {
    let icon = made_app::app::app_icon();
    assert!(
        icon.width > 0 && icon.height > 0,
        "embedded icon must decode"
    );
    assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
    assert!(
        made_app::native_options().viewport.icon.is_some(),
        "the viewport must set Made's icon instead of eframe's default"
    );
}

#[test]
fn app_model_without_a_workspace_opens_the_default_home_not_the_picker() {
    if isolated("app_model_without_a_workspace_opens_the_default_home_not_the_picker") {
        return;
    }
    let mut model = AppModel::new(
        LaunchArgs {
            workspace: WorkspaceSelection::None,
            smoke_test: None,
        },
        AppOptions::new(),
    );
    assert!(!model.is_picker());
    assert_eq!(model.launch().source(), WorkspaceSource::DefaultHome);
    model.shutdown();
}

#[test]
fn app_model_smoke_without_a_workspace_stays_on_the_picker() {
    if isolated("app_model_smoke_without_a_workspace_stays_on_the_picker") {
        return;
    }
    let mut model = AppModel::new(
        LaunchArgs {
            workspace: WorkspaceSelection::None,
            smoke_test: Some(Duration::from_millis(50)),
        },
        AppOptions::new(),
    );
    assert!(model.is_picker());
    assert_eq!(model.launch().source(), WorkspaceSource::Picker);
    assert!(!model.start_pending());
    model.shutdown();
}

#[test]
fn app_model_smoke_with_an_explicit_workspace_opens_it() {
    if isolated("app_model_smoke_with_an_explicit_workspace_opens_it") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::new(
        LaunchArgs {
            workspace: WorkspaceSelection::Explicit(temp.path().to_path_buf()),
            smoke_test: Some(Duration::from_millis(50)),
        },
        AppOptions::new(),
    );
    assert!(!model.is_picker());
    assert_eq!(model.launch().source(), WorkspaceSource::LaunchArgument);
    model.shutdown();
}

#[test]
fn headless_ui_installs_the_calm_theme_and_transparency_request() {
    if isolated("headless_ui_installs_the_calm_theme_and_transparency_request") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let picker = WorkspacePicker::new(temp.path()).unwrap();
    let launch = WorkspaceLaunch::Picker {
        picker,
        error: None,
    };
    let mut model = AppModel::from_launch(launch, AppOptions::new());
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(raw_input(), |ui| model.ui(ui));
    output.textures_delta.clear();

    let style = ctx.style_of(egui::Theme::Dark);
    assert_eq!(style.text_styles[&egui::TextStyle::Small].size, 10.0);
    assert_eq!(style.text_styles[&egui::TextStyle::Body].size, 12.5);
    assert_eq!(style.text_styles[&egui::TextStyle::Monospace].size, 13.0);
    assert_eq!(style.visuals.window_fill, made_app::theme::BG_CARD);
    assert!(style.visuals.weak_text_color.is_some());
    assert_eq!(
        made_app::native_options().viewport.transparent,
        Some(made_app::theme::TRANSLUCENT_WINDOW)
    );
    model.shutdown();
}

#[test]
fn picker_selection_transitions_to_workspace_surfaces_without_a_display() {
    if isolated("picker_selection_transitions_to_workspace_surfaces_without_a_display") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join("alpha")).unwrap();
    fs::create_dir(temp.path().join("beta")).unwrap();
    fs::write(temp.path().join("README.md"), "fixture").unwrap();

    let picker = WorkspacePicker::new(temp.path()).unwrap();
    let launch = WorkspaceLaunch::Picker {
        picker,
        error: None,
    };
    let mut model = AppModel::from_launch(launch, AppOptions::new());

    assert!(model.is_picker());
    assert_eq!(model.surfaces(), Surfaces::Picker);
    assert!(model.workbench().is_none());

    // Render the picker headlessly. This exercises real egui layout and text
    // without creating a window or a graphics context.
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(raw_input(), |ui| model.ui(ui));
    assert!(
        !output.shapes.is_empty(),
        "the picker rendered no egui shapes"
    );
    // Headless test: discard the texture upload the real renderer would apply.
    output.textures_delta.clear();

    // Select the first child folder and confirm it as the workspace. The plan
    // is validated by the same model the real picker uses.
    model.picker_select(0).unwrap();
    let selected_name = model
        .launch()
        .picker()
        .unwrap()
        .selected_row()
        .unwrap()
        .name()
        .to_owned();
    assert_eq!(selected_name, "alpha");
    let plan = model.launch().picker().unwrap().confirm_row(0).unwrap();
    let expected_root = plan.explorer_root.clone();
    model.open_plan(plan);

    assert!(!model.is_picker());
    assert_eq!(model.surfaces(), Surfaces::full());
    assert!(model.surfaces().has_terminal());
    assert!(model.surfaces().has_explorer());
    assert!(model.start_pending());
    assert!(
        model.workbench().is_none(),
        "headless test must not spawn runtime"
    );
    assert_eq!(model.launch().terminal_cwd(), Some(expected_root.as_path()));
    assert_eq!(
        model.launch().explorer_root(),
        Some(expected_root.as_path())
    );

    // The next UI pass shows the pre-runtime starting surface, still without a
    // display or child process.
    let mut output = ctx.run_ui(raw_input(), |ui| model.ui(ui));
    assert!(!output.shapes.is_empty());
    output.textures_delta.clear();
    assert!(model.workbench().is_none());

    model.shutdown();
}

#[test]
fn launching_a_terminal_in_the_picker_folder_selects_both_surfaces() {
    if isolated("launching_a_terminal_in_the_picker_folder_selects_both_surfaces") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let picker = WorkspacePicker::new(temp.path()).unwrap();
    let launch = WorkspaceLaunch::Picker {
        picker,
        error: None,
    };
    let mut model = AppModel::from_launch(launch, AppOptions::new());

    model
        .begin_terminal_workspace_in(temp.path())
        .expect("terminal in the current folder");
    assert_eq!(model.surfaces(), Surfaces::full());
    assert!(model.start_pending());
    let expected = fs::canonicalize(temp.path()).unwrap();
    assert_eq!(model.launch().terminal_cwd(), Some(expected.as_path()));
    assert_eq!(model.launch().explorer_root(), Some(expected.as_path()));
    model.shutdown();
}

#[test]
fn an_invalid_workspace_keeps_the_terminal_surface_and_reports_the_error() {
    if isolated("an_invalid_workspace_keeps_the_terminal_surface_and_reports_the_error") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("does-not-exist");
    let launch = WorkspaceLaunch::from_arg(Some(missing.as_os_str()));
    let model = AppModel::from_launch(launch, AppOptions::new());

    assert_eq!(model.surfaces(), Surfaces::terminal_only());
    assert!(model.surfaces().has_terminal());
    assert!(!model.surfaces().has_explorer());
    assert!(model.launch().error().is_some());
    assert!(model.launch().terminal_cwd().is_some());
}

// ── Headless GUI-model harness for the quiet workspace contract ────────────

struct Headless {
    ctx: egui::Context,
    model: AppModel,
    width: f32,
    height: f32,
    started: Instant,
    frame: u64,
    last_time: f64,
    /// Window state fed to every frame, as the real viewport reports it.
    maximized: bool,
    fullscreen: bool,
    /// Whether the window has the keyboard focus.
    window_focused: bool,
    /// Viewport commands the frames sent since the last `take_commands`.
    commands: Vec<egui::ViewportCommand>,
}

/// The screen no longer waits for the name of this computer, which is read once
/// in a process.
static HOST_NAMED: AtomicBool = AtomicBool::new(false);

impl Headless {
    fn new(model: AppModel, width: f32, height: f32) -> Self {
        let ctx = egui::Context::default();
        made_app::theme::install(&ctx);
        Self {
            ctx,
            model,
            width,
            height,
            started: Instant::now(),
            frame: 0,
            last_time: 0.0,
            maximized: false,
            fullscreen: false,
            window_focused: true,
            commands: Vec::new(),
        }
    }

    /// The viewport commands sent since the last call.
    fn take_commands(&mut self) -> Vec<egui::ViewportCommand> {
        std::mem::take(&mut self.commands)
    }

    fn collect_commands(&mut self, output: &egui::FullOutput) {
        if let Some(root) = output.viewport_output.get(&egui::ViewportId::ROOT) {
            self.commands.extend(root.commands.iter().cloned());
        }
    }

    fn raw(&mut self, events: Vec<egui::Event>) -> egui::RawInput {
        self.frame = self.frame.saturating_add(1);
        let wall = self.started.elapsed().as_secs_f64();
        let time = wall.max(self.last_time);
        self.last_time = time;
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(self.width, self.height),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        let viewport = raw.viewports.entry(egui::ViewportId::ROOT).or_default();
        viewport.maximized = Some(self.maximized);
        viewport.fullscreen = Some(self.fullscreen);
        viewport.focused = Some(self.window_focused);
        raw
    }

    fn render(&mut self) -> egui::FullOutput {
        let mut output = self.render_once();
        if HOST_NAMED.load(Ordering::Relaxed) || self.model.open_workspace().is_none() {
            return output;
        }
        // The name of this computer comes from a thread and makes its button
        // wider, which moves those beside it. That must not happen between
        // finding a button and pressing it.
        let started = Instant::now();
        while output_text(&output).contains("This computer")
            && started.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_millis(2));
            output = self.render_once();
        }
        HOST_NAMED.store(true, Ordering::Relaxed);
        output
    }

    fn render_once(&mut self) -> egui::FullOutput {
        self.model.logic(&self.ctx);
        let raw = self.raw(Vec::new());
        let mut output = self.ctx.run_ui(raw, |ui| self.model.ui(ui));
        output.textures_delta.clear();
        self.collect_commands(&output);
        output
    }

    fn render_events(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.model.logic(&self.ctx);
        let raw = self.raw(events);
        let mut output = self.ctx.run_ui(raw, |ui| self.model.ui(ui));
        output.textures_delta.clear();
        self.collect_commands(&output);
        output
    }

    fn render_events_at(&mut self, events: Vec<egui::Event>, time: f64) -> egui::FullOutput {
        self.model.logic(&self.ctx);
        let min_time = self.last_time + 1.0 / 60.0;
        let mut raw = self.raw(events);
        let time = time.max(min_time);
        self.last_time = time;
        raw.time = Some(time);
        let mut output = self.ctx.run_ui(raw, |ui| self.model.ui(ui));
        output.textures_delta.clear();
        self.collect_commands(&output);
        output
    }

    /// Render the app UI without running model logic, keeping startup pending.
    fn render_ui_only(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        let raw = self.raw(events);
        let mut output = self.ctx.run_ui(raw, |ui| self.model.ui(ui));
        output.textures_delta.clear();
        self.collect_commands(&output);
        output
    }

    fn response(&self, id: egui::Id) -> egui::Response {
        self.ctx
            .read_response(id)
            .unwrap_or_else(|| panic!("widget {id:?} was not rendered"))
    }

    fn click(&mut self, id: egui::Id) -> egui::FullOutput {
        // Two passes settle panel sizes after a tab changes, then the pointer
        // sequence hits the freshly registered widget.
        self.render();
        self.render();
        let position = self.response(id).rect.center();
        self.render_events(vec![egui::Event::PointerMoved(position)]);
        self.render_events(vec![pointer_button(position, true)]);
        self.render_events(vec![pointer_button(position, false)])
    }

    fn drag(&mut self, id: egui::Id, delta: egui::Vec2) {
        self.render();
        self.render();
        let start = self.response(id).rect.center();
        let end = start + delta;
        self.render_events(vec![egui::Event::PointerMoved(start)]);
        self.render_events(vec![pointer_button(start, true)]);
        self.render_events(vec![egui::Event::PointerMoved(end)]);
        self.render_events(vec![pointer_button(end, false)]);
    }

    /// Move the pointer to `position` and press the primary button there.
    fn press_at(&mut self, position: egui::Pos2) -> egui::FullOutput {
        self.render();
        self.render();
        self.render_events(vec![egui::Event::PointerMoved(position)]);
        self.render_events(vec![pointer_button(position, true)])
    }

    /// Move the held pointer from `from` to `to` in small steps, then settle
    /// one frame there. Returns that last frame. Each frame is 1/60s after the
    /// last on the harness clock, never the wall clock, so what a drag starts
    /// (the ghost's lift, the group preview's fade) is sampled at the same
    /// ages on a slow runner as on a fast one.
    fn pointer_to(&mut self, from: egui::Pos2, to: egui::Pos2) -> egui::FullOutput {
        let steps = ((to - from).length() / 5.0).ceil().max(1.0) as usize;
        for step in 1..=steps {
            let position = from + (to - from) * (step as f32 / steps as f32);
            self.frame_after(1.0 / 60.0, vec![egui::Event::PointerMoved(position)]);
        }
        self.frame_after(1.0 / 60.0, vec![egui::Event::PointerMoved(to)])
    }

    fn release_at(&mut self, position: egui::Pos2) -> egui::FullOutput {
        self.render_events(vec![pointer_button(position, false)])
    }

    /// Press on the center of `id`, move to `to` in steps and release there.
    fn drag_to(&mut self, id: egui::Id, to: egui::Pos2) {
        self.render();
        self.render();
        let from = self.response(id).rect.center();
        self.press_at(from);
        self.pointer_to(from, to);
        self.release_at(to);
        self.render();
    }

    /// Press Escape for one frame (the key stays down until released).
    fn escape_down(&mut self) -> egui::FullOutput {
        self.render_events(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }])
    }

    fn focus(&mut self, id: egui::Id) {
        // As if Tab moved it there, so focus rings show.
        made_app::theme::note_keyboard_focus(&self.ctx);
        self.ctx.memory_mut(|memory| memory.request_focus(id));
        // One pass registers focus; a second lets the widget install its
        // arrow-key focus-lock filter before any test key is injected.
        self.render();
        self.render();
    }

    fn hover(&mut self, id: egui::Id) -> egui::FullOutput {
        self.render();
        self.render();
        // Leave the previous icon first. Moving directly between adjacent
        // icons can keep the old tooltip's Area alive for one pass, which
        // hides the new tooltip in that frame.
        self.render_events(vec![egui::Event::PointerMoved(egui::pos2(
            4.0,
            self.height - 4.0,
        ))]);
        self.render();
        let position = self.response(id).rect.center();
        self.render_events(vec![egui::Event::PointerMoved(position)]);
        self.render_events(vec![egui::Event::PointerMoved(position)]);
        // Tooltip Areas are created on the pass after hover begins.
        self.render()
    }

    /// Hover until `ready` accepts the rendered text. The assertions remain
    /// exact; this only tolerates tooltip-Area creation lag under a loaded
    /// runner.
    fn hover_until(
        &mut self,
        id: egui::Id,
        mut ready: impl FnMut(&str) -> bool,
    ) -> egui::FullOutput {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let output = self.hover(id);
            if ready(&output_text(&output)) || Instant::now() >= deadline {
                return output;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Hover until the tooltip text appears. The assertion remains exact; this
    /// only tolerates tooltip-Area creation lag under a loaded runner.
    fn hover_until_text(&mut self, id: egui::Id, needle: &str) -> egui::FullOutput {
        self.hover_until(id, |text| text.contains(needle))
    }

    fn press_hold(&mut self, id: egui::Id) -> egui::FullOutput {
        self.render();
        self.render();
        let position = self.response(id).rect.center();
        self.render_events(vec![egui::Event::PointerMoved(position)]);
        self.render_events(vec![pointer_button(position, true)])
    }

    fn release(&mut self, id: egui::Id) {
        let position = self.response(id).rect.center();
        self.render_events(vec![pointer_button(position, false)]);
    }

    fn press_key(&mut self, key: egui::Key) {
        self.press_key_with_modifiers(key, egui::Modifiers::NONE);
    }

    fn press_key_with_modifiers(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
        self.render_events(vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]);
        self.render_events(vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers,
        }]);
    }

    fn settle_animation(&mut self) {
        for _ in 0..12 {
            self.render();
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    /// Advance realtime-driven egui animations by rendering fixed 1/60s frames.
    /// `stable_dt` clamps a single large jump, so fade tests need several frames.
    fn advance(&mut self, seconds: f64) {
        let base = self.last_time;
        let frames = ((seconds / (1.0 / 60.0)).ceil() as usize).max(1);
        for frame in 1..=frames {
            self.render_events_at(Vec::new(), base + frame as f64 / 60.0);
        }
    }

    fn pump_until(&mut self, mut predicate: impl FnMut(&AppModel) -> bool) {
        // Hosted CI runners, especially macOS arm64, can take longer than the
        // local machine to spawn the fixture PTY. The predicate still has to
        // become true; only the observation window grows.
        let deadline = Instant::now() + Duration::from_secs(20);
        while !predicate(&self.model) && Instant::now() < deadline {
            self.model.logic(&self.ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            predicate(&self.model),
            "runtime did not reach expected state"
        );
    }

    fn pump_until_rows(&mut self, id: WorkspaceId, rows: usize) {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            self.render();
            let visible = self
                .model
                .workspace_mut(id)
                .and_then(Workbench::explorer_mut)
                .map(ExplorerPane::visible_row_count)
                .unwrap_or(0);
            if visible >= rows {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "explorer did not reach {rows} rows"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Headless {
    fn drop(&mut self) {
        self.model.shutdown();
    }
}

fn picker_headless(start: &Path, width: f32, height: f32) -> Headless {
    let picker = WorkspacePicker::new(start).unwrap();
    let launch = WorkspaceLaunch::Picker {
        picker,
        error: None,
    };
    Headless::new(
        AppModel::from_launch(launch, AppOptions::new()),
        width,
        height,
    )
}

fn pointer_button(position: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos: position,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn typed_events(text: &str) -> Vec<egui::Event> {
    let mut events = Vec::new();
    for character in text.trim_end_matches('\n').chars() {
        events.push(egui::Event::Text(character.to_string()));
    }
    events.push(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    events
}

fn type_terminal_command(workbench: &mut Workbench, command: &str) {
    let mut log = made_app::DiagnosticLog::new();
    let terminal = workbench.terminal_mut().unwrap();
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

fn headless_set_width(model: &mut AppModel, id: WorkspaceId, width: f32) {
    model
        .workspace_mut(id)
        .expect("live workspace")
        .set_explorer_width(width);
}

fn bridge_options(workbench: &Workbench) -> Option<Value> {
    let content = workbench
        .terminal()?
        .options()
        .env
        .iter()
        .find(|(key, _)| key == made_bridge::config::CONFIG_CONTENT_ENV)?
        .1
        .to_str()?;
    let config: Value = serde_json::from_str(content).ok()?;
    config["plugins"]
        .as_array()?
        .iter()
        .find_map(|entry| entry.get("options")?.get("made").cloned())
}

fn bridge_token(workbench: &Workbench) -> Option<String> {
    bridge_options(workbench)?
        .get("token")?
        .as_str()
        .map(str::to_owned)
}

fn send(socket: &mut WebSocket<TcpStream>, value: Value) {
    socket
        .send(Message::Text(value.to_string().into()))
        .unwrap();
}

fn read(socket: &mut WebSocket<TcpStream>) -> Value {
    for _ in 0..16 {
        if let Message::Text(text) = socket.read().unwrap() {
            let value: Value = serde_json::from_str(&text).unwrap();
            if value["type"] == "ping" {
                send(socket, json!({"type":"pong", "nonce":value["nonce"]}));
            } else {
                return value;
            }
        }
    }
    panic!("too many control frames");
}

fn connect(options: &Value) -> WebSocket<TcpStream> {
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
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let (mut socket, _) = tungstenite::client(url, stream).unwrap();
    send(
        &mut socket,
        json!({"type":"hello", "protocolVersion":1, "token":options["token"], "paneId":options["paneId"], "pluginVersion":"test", "opencodeVersion":"2.1.4", "pid":123, "cwd":"/"}),
    );
    assert_eq!(read(&mut socket)["type"], "welcome");
    socket
}

fn send_state(socket: &mut WebSocket<TcpStream>, revision: u64, directory: &Path) {
    send(
        socket,
        json!({"type":"state", "revision":revision, "activeSessionID":"ui-session", "tabsEnabled":true,
        "sessions":[{"sessionID":"ui-session", "title":"Owned session", "active":true, "busy":false, "attention":false, "unread":false,
        "promptPulse":0, "renaming":false, "directory":directory, "subpath":null, "projectID":null}]}),
    );
}

/// Keep the fake plugin's bridge connection alive on a worker.
///
/// The bridge server drops a client that misses three heartbeat pings, so a
/// test that stops reading its socket after `send_state` must keep answering
/// the protocol's JSON pings while it pumps the model; under load a slow run
/// otherwise loses the session state the assertions render.
fn service_bridge_heartbeat(socket: WebSocket<TcpStream>) {
    std::thread::spawn(move || {
        let mut socket = socket;
        let _ = socket
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(250)));
        loop {
            match socket.read() {
                Ok(Message::Text(text)) => {
                    let Ok(value) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if value["type"] == "ping" {
                        let reply = Message::Text(
                            json!({"type":"pong", "nonce":value["nonce"]})
                                .to_string()
                                .into(),
                        );
                        if socket.send(reply).is_err() {
                            return;
                        }
                    }
                }
                Ok(_) => continue,
                Err(tungstenite::Error::Io(error)) => match error.kind() {
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => continue,
                    _ => return,
                },
                Err(_) => return,
            }
        }
    });
}

/// Send a session snapshot with explicit `(id, busy, attention)` rows.
fn send_sessions_state(
    socket: &mut WebSocket<TcpStream>,
    revision: u64,
    directory: &Path,
    sessions: &[(&str, bool, bool)],
) {
    let active_session_id = sessions.first().map(|(id, _, _)| *id);
    let sessions: Vec<Value> = sessions
        .iter()
        .enumerate()
        .map(|(index, (id, busy, attention))| {
            json!({
                "sessionID": id,
                "title": format!("Session {index}"),
                "active": index == 0,
                "busy": busy,
                "attention": attention,
                "unread": false,
                "promptPulse": 0,
                "renaming": false,
                "directory": directory,
                "subpath": null,
                "projectID": null
            })
        })
        .collect();
    send(
        socket,
        json!({
            "type": "state",
            "revision": revision,
            "activeSessionID": active_session_id,
            "tabsEnabled": true,
            "sessions": sessions
        }),
    );
}

fn assert_text_clipped_inside(output: &egui::FullOutput, screen: egui::Rect) {
    fn visit(shape: &egui::Shape, clip: egui::Rect, screen: egui::Rect) {
        match shape {
            egui::Shape::Text(_) => {
                assert!(
                    screen.contains_rect(clip),
                    "text clip outside screen: {clip:?}"
                );
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, clip, screen);
                }
            }
            _ => {}
        }
    }
    for clipped in &output.shapes {
        visit(&clipped.shape, clipped.clip_rect, screen);
    }
}

fn output_text(output: &egui::FullOutput) -> String {
    fn visit(shape: &egui::Shape, text: &mut String) {
        match shape {
            egui::Shape::Text(text_shape) => {
                text.push_str(&text_shape.galley.job.text);
                text.push('\n');
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, text);
                }
            }
            _ => {}
        }
    }
    let mut text = String::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut text);
    }
    text
}

fn text_shape_count(output: &egui::FullOutput) -> usize {
    fn visit(shape: &egui::Shape, count: &mut usize) {
        match shape {
            egui::Shape::Text(_) => *count += 1,
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, count);
                }
            }
            _ => {}
        }
    }
    let mut count = 0;
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut count);
    }
    count
}

fn has_stroke_color(output: &egui::FullOutput, color: egui::Color32) -> bool {
    fn visit(shape: &egui::Shape, color: egui::Color32) -> bool {
        match shape {
            egui::Shape::Rect(rect) => rect.stroke.color == color,
            egui::Shape::LineSegment { stroke, .. } => stroke.color == color,
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| visit(shape, color)),
            _ => false,
        }
    }
    output
        .shapes
        .iter()
        .any(|clipped| visit(&clipped.shape, color))
}

/// The Linux window outline: a transparent 1px `BORDER` stroke around the
/// whole window, drawn from the window's origin (no card or band border is).
fn is_window_outline(shape: &egui::epaint::RectShape) -> bool {
    shape.rect.min == egui::Pos2::ZERO
        && shape.fill == egui::Color32::TRANSPARENT
        && shape.stroke.width == 1.0
        && shape.stroke.color == made_app::theme::BORDER
}

fn shape_hits_point(output: &egui::FullOutput, point: egui::Pos2) -> bool {
    fn visit(shape: &egui::Shape, point: egui::Pos2) -> bool {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| visit(shape, point)),
            egui::Shape::Noop | egui::Shape::Callback(_) => false,
            // The window outline bounds the whole window but paints only its
            // edge.
            egui::Shape::Rect(rect) if is_window_outline(rect) => false,
            _ => shape.visual_bounding_rect().contains(point),
        }
    }
    output
        .shapes
        .iter()
        .any(|clipped| visit(&clipped.shape, point))
}

fn largest_rect(output: &egui::FullOutput, fill: egui::Color32) -> Option<egui::Rect> {
    fn visit(shape: &egui::Shape, fill: egui::Color32, best: &mut Option<egui::Rect>) {
        match shape {
            egui::Shape::Rect(rect_shape) if rect_shape.fill == fill => {
                let area = rect_shape.rect.width() * rect_shape.rect.height();
                if best.is_none_or(|current| area > current.width() * current.height()) {
                    *best = Some(rect_shape.rect);
                }
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, fill, best);
                }
            }
            _ => {}
        }
    }
    let mut best = None;
    for clipped in &output.shapes {
        visit(&clipped.shape, fill, &mut best);
    }
    best
}

fn rects_with_fill(output: &egui::FullOutput, fill: egui::Color32) -> Vec<egui::Rect> {
    fn visit(shape: &egui::Shape, fill: egui::Color32, rects: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(rect) if rect.fill == fill => rects.push(rect.rect),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, fill, rects);
                }
            }
            _ => {}
        }
    }
    let mut rects = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, fill, &mut rects);
    }
    rects
}

fn rect_shapes(output: &egui::FullOutput) -> Vec<egui::epaint::RectShape> {
    fn visit(shape: &egui::Shape, rects: &mut Vec<egui::epaint::RectShape>) {
        match shape {
            egui::Shape::Rect(rect) => rects.push(rect.clone()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, rects);
                }
            }
            _ => {}
        }
    }
    let mut rects = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut rects);
    }
    rects
}

fn path_shapes(output: &egui::FullOutput) -> Vec<egui::epaint::PathShape> {
    fn visit(shape: &egui::Shape, paths: &mut Vec<egui::epaint::PathShape>) {
        match shape {
            egui::Shape::Path(path) => paths.push(path.clone()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, paths);
                }
            }
            _ => {}
        }
    }
    let mut paths = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut paths);
    }
    paths
}

fn circle_shapes(output: &egui::FullOutput) -> Vec<egui::epaint::CircleShape> {
    fn visit(shape: &egui::Shape, circles: &mut Vec<egui::epaint::CircleShape>) {
        match shape {
            egui::Shape::Circle(circle) => circles.push(*circle),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, circles);
                }
            }
            _ => {}
        }
    }
    let mut circles = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut circles);
    }
    circles
}

/// Center of the last (rightmost) session status dot.
fn status_corner_center(tab: egui::Rect) -> egui::Pos2 {
    egui::pos2(tab.right() - 10.0, tab.center().y)
}

/// Status dots painted at the tab's right end; a tab may have only one.
fn tab_session_dots(output: &egui::FullOutput, tab: egui::Rect) -> Vec<egui::epaint::CircleShape> {
    circle_shapes(output)
        .into_iter()
        .filter(|circle| {
            (circle.radius - 2.0).abs() < 0.1
                && (circle.center.y - tab.center().y).abs() < 0.75
                && circle.center.x <= tab.right()
                && circle.center.x >= tab.right() - 60.0
        })
        .collect()
}

/// The tab's one status dot, in its place and in `tone`.
fn assert_status_dot(
    output: &egui::FullOutput,
    tab: egui::Rect,
    tone: egui::Color32,
    label: &str,
) -> egui::epaint::CircleShape {
    let dots = tab_session_dots(output, tab);
    assert_eq!(dots.len(), 1, "{label}: a tab paints exactly one dot");
    assert!(
        (dots[0].center - status_corner_center(tab)).length() < 0.75,
        "{label}: the dot sits at the right end: {:?}",
        dots[0]
    );
    assert_session_dot_color(&dots[0], tone, label);
    dots[0]
}

fn session_dot_rgb(dot: &egui::epaint::CircleShape) -> (u8, u8, u8) {
    let [r, g, b, _] = dot.fill.to_srgba_unmultiplied();
    (r, g, b)
}

fn session_dot_alpha(dot: &egui::epaint::CircleShape) -> u8 {
    dot.fill.to_srgba_unmultiplied()[3]
}

fn assert_session_dot_color(dot: &egui::epaint::CircleShape, tone: egui::Color32, label: &str) {
    let (r, g, b) = session_dot_rgb(dot);
    let [expected_r, expected_g, expected_b, _] = tone.to_srgba_unmultiplied();
    assert!(
        (r as i32 - expected_r as i32).abs() <= 1
            && (g as i32 - expected_g as i32).abs() <= 1
            && (b as i32 - expected_b as i32).abs() <= 1,
        "{label} must use its documented tone: ({r},{g},{b}) vs ({expected_r},{expected_g},{expected_b})"
    );
}

fn path_center(path: &egui::epaint::PathShape) -> egui::Pos2 {
    egui::Rect::from_points(&path.points).center()
}

/// The 16px icon slot of a 24px explorer row: the 8px slot start plus 14px
/// per depth, centered vertically on the row.
fn icon_slot(row: egui::Rect, depth: usize) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(row.left() + 8.0 + 14.0 * depth as f32, row.center().y - 8.0),
        egui::vec2(16.0, 16.0),
    )
}

/// A texture drawn by `egui::Image`, with the geometry and paint it carries.
#[derive(Debug, Clone, Copy)]
struct PaintedImage {
    rect: egui::Rect,
    texture: egui::TextureId,
    tint: egui::Color32,
    stroke: egui::Stroke,
    corner_radius: egui::CornerRadius,
}

fn painted_images(output: &egui::FullOutput) -> Vec<PaintedImage> {
    fn visit(shape: &egui::Shape, images: &mut Vec<PaintedImage>) {
        match shape {
            egui::Shape::Rect(rect) if rect.fill_texture_id() != egui::TextureId::default() => {
                images.push(PaintedImage {
                    rect: rect.rect,
                    texture: rect.fill_texture_id(),
                    tint: rect.fill,
                    stroke: rect.stroke,
                    corner_radius: rect.corner_radius,
                });
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, images);
                }
            }
            _ => {}
        }
    }
    let mut images = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut images);
    }
    images
}

/// The painted 16px icon whose slot is centered in `row` at `depth`.
fn icon_in_slot(output: &egui::FullOutput, row: egui::Rect, depth: usize) -> Option<PaintedImage> {
    let slot = icon_slot(row, depth);
    painted_images(output).into_iter().find(|image| {
        (image.rect.center() - slot.center()).length() < 0.75
            && (image.rect.width() - 16.0).abs() < 0.75
            && (image.rect.height() - 16.0).abs() < 0.75
    })
}

/// The texture egui uses for one icon at explorer size. It loads through the
/// same URI, texture options, and size hint that `egui::Image` paints with.
fn icon_texture(ctx: &egui::Context, icon: explorer_icons::IconId) -> egui::TextureId {
    icon_texture_px(ctx, icon, 16, 16)
}

/// Same as [`icon_texture`] at an explicit pixel size. `Image::paint_at` asks
/// for `pixels_per_point * rect`, so a 16px icon is not always a 16px texture.
fn icon_texture_px(
    ctx: &egui::Context,
    icon: explorer_icons::IconId,
    width: u32,
    height: u32,
) -> egui::TextureId {
    ctx.include_bytes(icon.uri(), icon.bytes());
    let hint = egui::load::SizeHint::Size {
        width,
        height,
        maintain_aspect_ratio: false,
    };
    match ctx.try_load_texture(icon.uri(), egui::TextureOptions::default(), hint) {
        Ok(egui::load::TexturePoll::Ready { texture }) => texture.id,
        Ok(egui::load::TexturePoll::Pending { .. }) => {
            panic!("{} is still loading", icon.name())
        }
        Err(error) => panic!("{} failed to load: {error:?}", icon.name()),
    }
}

/// Texture for an SVG embedded outside the Material inventory. `uri` is the
/// same `bytes://` key `Image::paint_at` uses, at the pixel size it requests.
fn embedded_svg_texture(
    ctx: &egui::Context,
    uri: &'static str,
    bytes: &'static [u8],
    width: u32,
    height: u32,
) -> egui::TextureId {
    ctx.include_bytes(uri, bytes);
    let hint = egui::load::SizeHint::Size {
        width,
        height,
        maintain_aspect_ratio: false,
    };
    match ctx.try_load_texture(uri, egui::TextureOptions::default(), hint) {
        Ok(egui::load::TexturePoll::Ready { texture }) => texture.id,
        Ok(egui::load::TexturePoll::Pending { .. }) => panic!("{uri} is still loading"),
        Err(error) => panic!("{uri} failed to load: {error:?}"),
    }
}

/// The vendored icon whose SVG file is `name`. Expectations name the file the
/// theme maps, so they do not simply echo whatever the resolver returns.
fn icon_named(name: &str) -> explorer_icons::IconId {
    explorer_icons::icon_ids()
        .find(|id| id.name() == name)
        .unwrap_or_else(|| panic!("{name} is not a vendored icon"))
}

/// Single-glyph text marks: the glyph's rect and its resolved color.
fn glyph_marks(output: &egui::FullOutput, glyph: &str) -> Vec<(egui::Rect, egui::Color32)> {
    fn visit(shape: &egui::Shape, glyph: &str, marks: &mut Vec<(egui::Rect, egui::Color32)>) {
        match shape {
            egui::Shape::Text(text) if text.galley.job.text == glyph => {
                let color =
                    text.galley
                        .job
                        .sections
                        .first()
                        .map_or(text.fallback_color, |section| {
                            if section.format.color == egui::Color32::PLACEHOLDER {
                                text.fallback_color
                            } else {
                                section.format.color
                            }
                        });
                marks.push((
                    egui::Rect::from_min_size(text.pos, text.galley.size()),
                    color,
                ));
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, glyph, marks);
                }
            }
            _ => {}
        }
    }
    let mut marks = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, glyph, &mut marks);
    }
    marks
}

/// Stable widget id of the tree row at `index`.
fn explorer_row_id(headless: &Headless, id: WorkspaceId, index: usize) -> egui::Id {
    headless
        .model
        .workspace(id)
        .and_then(Workbench::explorer)
        .expect("explorer")
        .row_widget_id(index)
}

/// Rect of the tree row at `index`, as laid out in the last frame.
fn explorer_row_rect(headless: &Headless, id: WorkspaceId, index: usize) -> egui::Rect {
    headless.response(explorer_row_id(headless, id, index)).rect
}

/// Restores a directory's mode when dropped so the temporary tree can be removed.
#[cfg(unix)]
struct RestoreMode(PathBuf);

#[cfg(unix)]
impl Drop for RestoreMode {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

fn focus_ring_rects(output: &egui::FullOutput, bounds: egui::Rect) -> Vec<egui::Rect> {
    rect_shapes(output)
        .into_iter()
        .filter(|shape| {
            shape.stroke.color == made_app::theme::FOCUS && shape.rect.intersects(bounds)
        })
        .map(|shape| shape.rect)
        .collect()
}

fn text_colors(output: &egui::FullOutput, needle: &str, max_y: f32) -> Vec<egui::Color32> {
    fn visit(shape: &egui::Shape, needle: &str, max_y: f32, colors: &mut Vec<egui::Color32>) {
        match shape {
            egui::Shape::Text(text)
                if text.pos.y <= max_y && text.galley.job.text.contains(needle) =>
            {
                for section in &text.galley.job.sections {
                    let color = if section.format.color == egui::Color32::PLACEHOLDER {
                        text.fallback_color
                    } else {
                        section.format.color
                    };
                    colors.push(color);
                }
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, needle, max_y, colors);
                }
            }
            _ => {}
        }
    }
    let mut colors = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, needle, max_y, &mut colors);
    }
    colors
}

fn text_font_sizes(output: &egui::FullOutput, needle: &str, max_y: f32) -> Vec<f32> {
    fn visit(shape: &egui::Shape, needle: &str, max_y: f32, sizes: &mut Vec<f32>) {
        match shape {
            egui::Shape::Text(text)
                if text.pos.y <= max_y && text.galley.job.text.contains(needle) =>
            {
                for section in &text.galley.job.sections {
                    sizes.push(section.format.font_id.size);
                }
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, needle, max_y, sizes);
                }
            }
            _ => {}
        }
    }
    let mut sizes = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, needle, max_y, &mut sizes);
    }
    sizes
}

fn text_rects(output: &egui::FullOutput, needle: &str, max_y: f32) -> Vec<egui::Rect> {
    fn visit(shape: &egui::Shape, needle: &str, max_y: f32, rects: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Text(text)
                if text.pos.y <= max_y && text.galley.job.text.contains(needle) =>
            {
                rects.push(egui::Rect::from_min_size(text.pos, text.galley.size()));
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, needle, max_y, rects);
                }
            }
            _ => {}
        }
    }
    let mut rects = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, needle, max_y, &mut rects);
    }
    rects
}

/// One painted menu label: the galley line box, the shared baseline, and the
/// tight ink. The ink bottom includes descenders; the letterform body does not.
struct PaintedMenuLabel {
    line: egui::Rect,
    baseline_y: f32,
    ink: egui::Rect,
}

fn painted_menu_label(
    output: &egui::FullOutput,
    needle: &str,
    row: egui::Rect,
) -> PaintedMenuLabel {
    fn find(shape: &egui::Shape, needle: &str, row: egui::Rect) -> Option<PaintedMenuLabel> {
        match shape {
            egui::Shape::Text(text) => {
                let line = egui::Rect::from_min_size(text.pos, text.galley.size());
                if !text.galley.job.text.contains(needle) || !row.intersects(line) {
                    return None;
                }
                let placed = text
                    .galley
                    .rows
                    .first()
                    .unwrap_or_else(|| panic!("{needle} label has no text row"));
                let glyph = placed
                    .glyphs
                    .first()
                    .unwrap_or_else(|| panic!("{needle} label has no glyphs"));
                Some(PaintedMenuLabel {
                    line,
                    baseline_y: text.pos.y + placed.pos.y + glyph.pos.y,
                    ink: text.galley.mesh_bounds.translate(text.pos.to_vec2()),
                })
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, needle, row)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|clipped| find(&clipped.shape, needle, row))
        .unwrap_or_else(|| panic!("{needle} label was not painted in {row:?}"))
}

/// Midpoint of the ink top and the baseline. Ignores descenders below the baseline.
fn letterform_center_y(label: &PaintedMenuLabel) -> f32 {
    (label.ink.top() + label.baseline_y) * 0.5
}

/// Set by the isolated-child helper so fixture helpers that persist app data
/// can prove they resolve their app-data directory under the test temp root.
const ISOLATED_TEST_HOME_ENV: &str = "MADE_UI_MODEL_TEST_HOME";

fn isolated(name: &str) -> bool {
    use bounded_child::BoundedOutput as _;

    if std::env::var_os("MADE_UI_MODEL_CHILD").is_some() {
        private_home::require();
        return false;
    }
    let home = tempfile::tempdir().unwrap();
    let tmp = home.path().join("tmp");
    let runtime = home.path().join("runtime");
    let roaming = home.path().join("AppData").join("Roaming");
    let local = home.path().join("AppData").join("Local");
    #[cfg(unix)]
    let bin = home.path().join("bin");
    for directory in [&tmp, &runtime, &roaming, &local] {
        std::fs::create_dir_all(directory).unwrap();
    }
    #[cfg(unix)]
    std::fs::create_dir(&bin).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    private_home::mark(&mut command, home.path());
    command
        .args(["--exact", name, "--nocapture"])
        .env("MADE_UI_MODEL_CHILD", "1")
        .env(ISOLATED_TEST_HOME_ENV, home.path())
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let executable = bin.join("opencode");
        std::fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        // A host `claude` must not leak into detection: drop host PATH entries
        // that hold one. Tests that need claude put a fake in the isolated bin.
        let host = std::env::split_paths(&path).filter(|dir| !dir.join("claude").exists());
        let paths = std::iter::once(bin).chain(host);
        command.env("PATH", std::env::join_paths(paths).unwrap());
    }
    if std::path::Path::new("/bin/bash").exists() {
        command.env("SHELL", "/bin/bash");
    }
    // Hand the child an explicit fixture plugin package staged inside the
    // install root, which release builds require the plugin override to
    // canonicalize into; cargo never packages a plugin beside the test
    // binary.
    let plugins = support::StagedPlugins::stage("ui-model");
    // The shipped claude-code-made hook is the staged copy beside the install root.
    support::stage_shipped_claude_plugin();
    command.env(
        made_platform::PLUGIN_DIR_ENV,
        plugins.package("opencode-made"),
    );
    let output = command.bounded_output(None);
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

/// Refuse to touch the SSH registry unless app-data resolves under the temp
/// root handed to an isolated-child run. `add_ssh_metadata` persists
/// immediately, so a direct, unisolated caller would otherwise write the
/// developer's real registry.
fn assert_ssh_fixture_is_isolated(context: &str) {
    use made_platform::Platform;
    let test_root = std::env::var_os(ISOLATED_TEST_HOME_ENV).unwrap_or_else(|| {
        panic!("{context} requires an isolated temporary HOME (run through isolated())")
    });
    let app_data = made_platform::host_platform()
        .app_paths()
        .expect("test app paths")
        .data_dir;
    assert!(
        app_data.starts_with(&test_root),
        "{context} would write the host app-data registry at {}",
        app_data.display()
    );
}

fn registry_file_exists(root: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.file_name() == Some(std::ffi::OsStr::new(made_app::ssh_servers::REGISTRY_FILE)) {
            return true;
        }
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) && registry_file_exists(&path) {
            return true;
        }
    }
    false
}

fn canary_environment(home: &Path) -> std::process::Command {
    let tmp = home.join("tmp");
    let runtime = home.join("runtime");
    let roaming = home.join("AppData").join("Roaming");
    let local = home.join("AppData").join("Local");
    for directory in [&tmp, &runtime, &roaming, &local] {
        std::fs::create_dir_all(directory).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("TMPDIR", &tmp)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("APPDATA", &roaming)
        .env("LOCALAPPDATA", &local);
    private_home::mark(&mut command, home);
    command.env_remove(ISOLATED_TEST_HOME_ENV);
    command.env_remove("MADE_UI_MODEL_CHILD");
    command.env_remove(made_bridge::config::CONFIG_CONTENT_ENV);
    command.env_remove(made_platform::SHELL_ENV);
    command
}

/// The guard must reject an unisolated caller before it builds an AppModel or
/// persists the private SSH registry.
#[test]
fn unisolated_ui_model_helper_guard_child() {
    if std::env::var_os("MADE_UI_MODEL_CANARY_CHILD").is_none() {
        return;
    }
    private_home::require();
    let workspace = tempfile::tempdir().unwrap();
    let remote = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = local_and_remote_headless(workspace.path(), "unisolated-helper");
    }));
    assert!(
        remote.is_err(),
        "local_and_remote_headless must reject an unisolated app-data root"
    );

    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let inventory = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = add_ssh_inventory(&mut model, 1);
    }));
    assert!(
        inventory.is_err(),
        "add_ssh_inventory must reject an unisolated app-data root"
    );
    model.shutdown();

    let home = std::env::var_os("HOME").expect("canary HOME");
    assert!(
        !registry_file_exists(Path::new(&home)),
        "an unisolated caller wrote the private SSH registry"
    );
}

/// Non-destructive canary: run one helper in a child HOME with no isolation
/// marker. The helper must panic before writing anything, leaving the canary
/// registry absent.
#[test]
fn unisolated_ui_model_helpers_fail_before_writing_the_registry() {
    use bounded_child::BoundedOutput as _;

    if std::env::var_os("MADE_UI_MODEL_CHILD").is_some()
        || std::env::var_os("MADE_UI_MODEL_CANARY_CHILD").is_some()
    {
        return;
    }
    let canary = tempfile::tempdir().unwrap();
    let output = canary_environment(canary.path())
        .args([
            "--exact",
            "unisolated_ui_model_helper_guard_child",
            "--nocapture",
        ])
        .env("MADE_UI_MODEL_CANARY_CHILD", "1")
        .bounded_output(None);
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !registry_file_exists(canary.path()),
        "the unisolated helper wrote {} under the canary root",
        made_app::ssh_servers::REGISTRY_FILE
    );
}

fn open_workspace(model: &mut AppModel, path: &Path) -> WorkspaceId {
    model.open_plan(LaunchPlan::open(path, WorkspaceSource::Picker).unwrap());
    model.ensure_workbench();
    model.active_workspace_id().expect("active workspace")
}

fn isolated_log_path() -> PathBuf {
    use made_platform::Platform;
    made_platform::host_platform()
        .app_paths()
        .expect("isolated app paths")
        .log_dir
        .join("integration.log")
}

fn wait_explorer_ready(headless: &mut Headless, id: WorkspaceId) {
    headless.pump_until(|model| {
        model
            .workspace(id)
            .and_then(Workbench::explorer)
            .is_some_and(made_app::ExplorerPane::is_root_ready)
    });
}

/// Open About from the header wordmark and reveal its diagnostics detail.
fn open_about_diagnostics(headless: &mut Headless, id: WorkspaceId) {
    headless.click(made_app::theme::wordmark_id());
    let pane_id = headless.model.workspace(id).unwrap().pane_id().to_owned();
    headless.click(about_diagnostics_toggle_id(&pane_id));
    settle_about_animation(headless);
}

/// Advance the About reveal animation to its target.
fn settle_about_animation(headless: &mut Headless) {
    let mut time = headless.last_time;
    for _ in 0..24 {
        time += 1.0 / 60.0;
        headless.render_events_at(Vec::new(), time);
    }
}

fn fixture_workspace(temp: &Path, name: &str, file: &str) -> PathBuf {
    let path = temp.join(name);
    fs::create_dir(&path).unwrap();
    fs::write(path.join(file), "fixture contents\n").unwrap();
    path.canonicalize().unwrap()
}

fn text_in_rect(output: &egui::FullOutput, rect: egui::Rect) -> String {
    fn visit(shape: &egui::Shape, rect: egui::Rect, text: &mut String) {
        match shape {
            egui::Shape::Text(run) => {
                let line = egui::Rect::from_min_size(run.pos, run.galley.size());
                if rect.intersects(line) {
                    text.push_str(&run.galley.job.text);
                    text.push('\n');
                }
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, rect, text);
                }
            }
            _ => {}
        }
    }
    let mut text = String::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, rect, &mut text);
    }
    text
}

fn accesskit_row_state(
    output: &egui::FullOutput,
    id: egui::Id,
) -> (egui::Role, Option<String>, Option<egui::accesskit::Toggled>) {
    let update = output
        .platform_output
        .accesskit_update
        .as_ref()
        .expect("accesskit update was not produced");
    let (_, node) = update
        .nodes
        .iter()
        .find(|(node_id, _)| *node_id == id.accesskit_id())
        .unwrap_or_else(|| panic!("no accessible node for {id:?}"));
    (node.role(), node.label().map(str::to_owned), node.toggled())
}

fn add_ssh_inventory(
    model: &mut AppModel,
    count: usize,
) -> Vec<made_remote::protocol::AuthorityId> {
    use made_app::ssh_servers::ServerMetadata;
    assert_ssh_fixture_is_isolated("add_ssh_inventory");
    (0..count)
        .map(|index| {
            model
                .add_ssh_metadata(ServerMetadata {
                    display_name: format!("Plant {index:03}"),
                    host: format!("plant-{index:03}.example"),
                    user: None,
                    port: None,
                    key_file: None,
                    initial_directory: None,
                })
                .expect("server metadata saves")
        })
        .collect()
}

#[test]
fn quiet_workspace_chrome_has_no_default_technical_status() {
    if isolated("quiet_workspace_chrome_has_no_default_technical_status") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "alpha", "notes.txt");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    let output = headless.render();
    let text = output_text(&output);
    for expected in ["MADE", "EXPLORER", "notes.txt"] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }
    for forbidden in [
        "No active session",
        "No OpenCode sessions",
        "waiting",
        "degraded",
        "running",
        "Integration",
        "Sessions",
        "PREVIEW",
        "Select a file",
        "TERMINAL",
        "Open folder",
        "Open workspace",
        "Servidores SSH",
        "Explorer",
        "Diagnostics",
        "Wider",
        "Narrower",
        "Reload",
        "Hide",
        "Explorer actions",
    ] {
        assert!(
            !text.contains(forbidden),
            "routine chrome leaked {forbidden:?} in {text}"
        );
    }
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
    for icon in [
        top_action_id("open-folder"),
        top_workspace_action_id(id, "explorer"),
        made_app::theme::wordmark_id(),
    ] {
        let response = headless.response(icon);
        assert!(
            screen.contains_rect(response.rect),
            "header icon clipped: {icon:?} {:?}",
            response.rect
        );
        assert!(
            response.rect.width() >= 24.0 && response.rect.height() >= 24.0,
            "header icon target below 24px: {icon:?} {:?}",
            response.rect
        );
    }
    assert!(
        headless
            .ctx
            .read_response(top_workspace_action_id(id, "sessions"))
            .is_none(),
        "optional Sessions icon must stay absent without session data"
    );
    assert!(
        headless
            .ctx
            .read_response(top_action_id("diagnostics"))
            .is_none(),
        "the header must not render a Diagnostics icon"
    );
    let workbench = headless.model.workbench().unwrap();
    assert_eq!(workbench.left_surface(), LeftSurface::Terminal);
    assert!(workbench.explorer_visible());
    assert!(workbench.explorer().unwrap().preview_path().is_none());
    assert_eq!(workbench.explorer().unwrap().root(), Some(root.as_path()));

    let active_tab = headless.response(workspace_tab_id(id)).rect;
    assert!(
        rect_shapes(&output)
            .iter()
            .any(|shape| shape.rect == active_tab
                && shape.fill == made_app::theme::BG_TAB_SELECTED
                && shape.stroke == made_app::theme::workspace_tab_stroke()),
        "active workspace tab must use the opaque selected fill and the shared inside stroke"
    );
    assert!(active_tab.width() > 40.0);
    assert!(
        text_colors(&output, "alpha", 55.0).contains(&made_app::theme::TEXT_PRIMARY),
        "selected workspace tab label must use TEXT_PRIMARY"
    );
    assert!(
        !output.shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Circle(circle) => {
                circle.center.y < 70.0
                    && (circle.fill == made_app::theme::ACCENT
                        || circle.fill == made_app::theme::TEXT_TERTIARY)
                    && circle.radius <= 4.0
            }
            _ => false,
        }),
        "workspace tabs must not paint dot markers"
    );
    assert!(
        !rects_with_fill(&output, made_app::theme::ACCENT)
            .iter()
            .any(|rect| rect.top() < 70.0 && rect.height() <= 3.0 && rect.width() > 20.0),
        "workspace tabs must not paint an accent underline"
    );
    let header_bottom = made_app::theme::Layout::for_window(1280.0, 800.0).gutter
        + made_app::theme::Layout::for_window(1280.0, 800.0).top_height;
    assert!(
        !rect_shapes(&output).iter().any(|rect| {
            rect.rect.top() < header_bottom
                && rect.fill != egui::Color32::TRANSPARENT
                && rect.rect.width() > 500.0
        }),
        "floating header must not paint a persistent band fill"
    );
    assert!(
        !rect_shapes(&output).iter().any(|rect| {
            rect.rect.top() < header_bottom
                && (rect.fill == made_app::theme::GLASS_HIGHLIGHT
                    || rect.fill == made_app::theme::GLASS_SHADOW)
        }),
        "floating header must not paint glass highlight or shadow"
    );
    assert!(
        !rect_shapes(&output).iter().any(|rect| {
            rect.rect.top() < header_bottom
                && rect.fill == made_app::theme::BORDER
                && rect.rect.width() <= 1.5
                && rect.rect.height() >= 12.0
        }),
        "wordmark must not paint a divider in the header"
    );
    assert!(
        !rect_shapes(&output).iter().any(|rect| {
            rect.rect.top() < header_bottom
                && rect.stroke.color == made_app::theme::BORDER
                && rect.rect.width() > 500.0
                && !is_window_outline(rect)
        }),
        "floating header must not paint a band border"
    );

    let explorer_action = headless
        .response(top_workspace_action_id(id, "explorer"))
        .rect;
    assert!(
        rects_with_fill(&output, made_app::theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.contains_rect(explorer_action)),
        "selected Explorer toggle must use the selected background"
    );
    assert!(
        !rect_shapes(&output).iter().any(|rect| {
            rect.rect.expand(1.0).contains_rect(explorer_action)
                && rect.stroke.color == made_app::theme::BORDER_CONTROL
        }),
        "selected Explorer toggle must not paint a border"
    );
    assert!(
        !rects_with_fill(&output, made_app::theme::BG_HEADER_GLASS).is_empty(),
        "explorer header must use the glass header tone"
    );
    let explorer_card =
        largest_rect(&output, made_app::theme::BG_CARD_GLASS).expect("explorer card must paint");
    assert!(
        (explorer_card.height() - 758.0).abs() < 2.0,
        "explorer must fill the main content height: {explorer_card:?}"
    );

    let wordmark = output_text(&headless.hover_until_text(made_app::theme::wordmark_id(), "About"));
    assert!(
        wordmark.contains("About"),
        "wordmark About tooltip missing: {wordmark}"
    );
}

#[test]
fn workspace_tabs_use_non_color_selection_and_reduced_inactive_opacity() {
    if isolated("workspace_tabs_use_non_color_selection_and_reduced_inactive_opacity") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let alpha = fixture_workspace(temp.path(), "alpha", "a.txt");
    let beta = fixture_workspace(temp.path(), "beta", "b.txt");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let alpha_id = open_workspace(&mut model, &alpha);
    let beta_id = open_workspace(&mut model, &beta);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, alpha_id);
    wait_explorer_ready(&mut headless, beta_id);
    let output = headless.render();

    let active_tab = headless.response(workspace_tab_id(beta_id)).rect;
    let selected_shape = rect_shapes(&output)
        .into_iter()
        .find(|shape| shape.rect == active_tab && shape.fill == made_app::theme::BG_TAB_SELECTED)
        .expect("selected workspace tab must use the opaque selected fill");
    assert_eq!(
        selected_shape.stroke,
        made_app::theme::workspace_tab_stroke(),
        "selected workspace tab must paint the shared discreet inside stroke"
    );
    assert_ne!(selected_shape.stroke.color, made_app::theme::ACCENT);
    assert_ne!(selected_shape.stroke.color, made_app::theme::FOCUS);
    assert!(
        !rects_with_fill(&output, made_app::theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.contains_rect(active_tab)),
        "selected workspace tab must not use the row BG_SELECTED fill"
    );
    assert!(
        !rects_with_fill(&output, made_app::theme::BG_CARD_GLASS)
            .iter()
            .any(|rect| rect.intersects(active_tab)),
        "selected workspace tab must not use the Explorer glass fill"
    );
    assert!(
        rect_shapes(&output).iter().any(|shape| {
            shape.rect == active_tab && shape.stroke == made_app::theme::workspace_tab_stroke()
        }),
        "selected workspace tab must paint the shared inside stroke"
    );
    assert!(
        text_colors(&output, "beta", 55.0).contains(&made_app::theme::TEXT_PRIMARY),
        "selected workspace tab label must be primary"
    );
    assert!(
        text_font_sizes(&output, "beta", 55.0).contains(&made_app::theme::TAB_SELECTED_FONT_SIZE),
        "selected workspace tab must use the 13px non-color cue"
    );

    let inactive_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    let idle_shape = rect_shapes(&output)
        .into_iter()
        .find(|shape| shape.rect == inactive_tab && shape.fill == made_app::theme::BG_TAB_IDLE)
        .expect("inactive workspace tab must use the translucent black idle fill");
    assert_eq!(
        idle_shape.stroke,
        egui::Stroke::NONE,
        "inactive workspace tab must paint no stroke at rest"
    );
    assert!(
        text_colors(&output, "alpha", 55.0).contains(&made_app::theme::inactive_tab_text()),
        "inactive workspace tab label must use the reduced-opacity token"
    );
    assert!(
        text_font_sizes(&output, "alpha", 55.0).contains(&made_app::theme::TAB_FONT_SIZE),
        "inactive workspace tab must keep the 12.5px label"
    );
    assert!(
        !rects_with_fill(&output, made_app::theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.contains_rect(inactive_tab)),
        "inactive workspace tab must not use the selected fill"
    );

    let hovered = headless.hover(workspace_tab_id(alpha_id));
    assert!(
        !rects_with_fill(&hovered, made_app::theme::BG_HOVER)
            .iter()
            .any(|rect| rect.intersects(inactive_tab)),
        "hovered workspace tab must keep its idle fill instead of BG_HOVER"
    );
    let hover_shape = rect_shapes(&hovered)
        .into_iter()
        .find(|shape| shape.rect == inactive_tab && shape.fill == made_app::theme::BG_TAB_HOVER)
        .expect("hovered workspace tab must use the opaque hover fill");
    assert_eq!(
        hover_shape.stroke,
        egui::Stroke::NONE,
        "hovered inactive workspace tab must paint no stroke"
    );
    let hovered_colors = text_colors(&hovered, "alpha", 55.0);
    assert!(
        hovered_colors.contains(&made_app::theme::TEXT_PRIMARY),
        "hover must restore the workspace-tab label to full opacity"
    );
    assert!(
        !hovered_colors.contains(&made_app::theme::inactive_tab_text()),
        "hover must not keep the reduced-opacity label token"
    );
    assert!(
        !rect_shapes(&hovered).iter().any(|shape| {
            shape.rect == inactive_tab
                && (shape.stroke.color == made_app::theme::ACCENT
                    || shape.stroke.color == made_app::theme::FOCUS)
        }),
        "hovered workspace tab must not paint an accent or focus stroke"
    );

    let selected_hover = headless.hover(workspace_tab_id(beta_id));
    let selected_hover_shape = rect_shapes(&selected_hover)
        .into_iter()
        .find(|shape| shape.rect == active_tab && shape.fill == made_app::theme::BG_TAB_SELECTED)
        .expect("hovered selected workspace tab must keep the selected fill");
    assert_eq!(
        selected_hover_shape.stroke,
        made_app::theme::workspace_tab_stroke(),
        "hovered selected workspace tab must keep the faint inside stroke"
    );
}

#[test]
fn workspace_tab_close_hover_lights_parent_and_reddens_icon() {
    if isolated("workspace_tab_close_hover_lights_parent_and_reddens_icon") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let alpha = fixture_workspace(temp.path(), "alpha", "a.txt");
    let beta = fixture_workspace(temp.path(), "beta", "b.txt");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let alpha_id = open_workspace(&mut model, &alpha);
    let beta_id = open_workspace(&mut model, &beta);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, alpha_id);
    wait_explorer_ready(&mut headless, beta_id);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    headless.render();

    let inactive_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    let full_path = fs::canonicalize(&alpha).unwrap().display().to_string();
    headless.hover_until_text(workspace_tab_close_id(alpha_id), "Close workspace");
    headless.advance(0.2);
    let output = headless.render();
    assert!(
        output_text(&output).contains("Close workspace"),
        "close affordance must keep its tooltip"
    );
    assert!(
        !output_text(&output).contains(&full_path),
        "close hover must suppress the parent full-path tooltip"
    );
    assert!(
        text_colors(&output, "×", 55.0).contains(&made_app::theme::ERROR),
        "close icon hover must use the soft ERROR color"
    );
    assert!(
        !rects_with_fill(&output, made_app::theme::BG_HOVER)
            .iter()
            .any(|rect| rect.intersects(inactive_tab)),
        "close-icon hover must not paint a hover fill"
    );
    let parent = rect_shapes(&output)
        .into_iter()
        .find(|shape| shape.rect == inactive_tab && shape.fill == made_app::theme::BG_TAB_HOVER)
        .expect("close hover must apply the parent tab hover fill");
    assert_eq!(
        parent.stroke,
        egui::Stroke::NONE,
        "close hover on an inactive tab must not paint a stroke"
    );
    assert!(
        text_colors(&output, "alpha", 55.0).contains(&made_app::theme::TEXT_PRIMARY),
        "close-icon hover must also light the parent tab label"
    );

    // Hovering the close X on the already-selected tab must keep the selected
    // fill, not switch to the hover fill or paint any border/X background.
    let active_tab = headless.response(workspace_tab_id(beta_id)).rect;
    let active_path = fs::canonicalize(&beta).unwrap().display().to_string();
    let active_close = headless.response(workspace_tab_close_id(beta_id)).rect;
    headless.hover_until_text(workspace_tab_close_id(beta_id), "Close workspace");
    headless.advance(0.2);
    let active_output = headless.render();
    let active_text = output_text(&active_output);
    assert!(
        active_text.contains("Close workspace"),
        "selected-tab close hover must keep the close tooltip"
    );
    assert!(
        !active_text.lines().any(|line| line.trim() == active_path),
        "selected-tab close hover must suppress the parent path tooltip"
    );
    assert!(
        text_colors(&active_output, "×", 55.0).contains(&made_app::theme::ERROR),
        "selected-tab close hover must use the red ERROR glyph"
    );
    assert!(
        !rects_with_fill(&active_output, made_app::theme::BG_HOVER)
            .iter()
            .any(|rect| rect.intersects(active_tab) || rect.intersects(active_close)),
        "selected-tab close hover must not paint an X background"
    );
    let active_parent = rect_shapes(&active_output)
        .into_iter()
        .find(|shape| shape.rect == active_tab && shape.fill == made_app::theme::BG_TAB_SELECTED)
        .expect("selected-tab close hover must keep BG_TAB_SELECTED");
    assert_eq!(
        active_parent.stroke,
        made_app::theme::workspace_tab_stroke(),
        "selected-tab close hover must keep the faint inside stroke"
    );
    assert!(
        !rect_shapes(&active_output).iter().any(|shape| {
            shape.rect == active_tab && shape.fill == made_app::theme::BG_TAB_HOVER
        }),
        "selected-tab close hover must not switch to BG_TAB_HOVER"
    );

    assert_eq!(
        text_rects(&active_output, "×", 55.0).len(),
        1,
        "selected-tab close hover must show one close glyph"
    );
    assert!(
        text_font_sizes(&active_output, "×", 55.0)
            .iter()
            .all(|size| (size - made_app::theme::CLOSE_GLYPH_SIZE).abs() < 0.1),
        "selected-tab close hover must keep the fixed close glyph size"
    );
    assert!(
        text_colors(&active_output, "×", 55.0).contains(&made_app::theme::ERROR),
        "selected-tab close hover must keep the red glyph"
    );
}

#[test]
fn workspace_tab_opencode_activity_updates_live_for_background_workspaces() {
    if isolated("workspace_tab_opencode_activity_updates_live_for_background_workspaces") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let alpha = fixture_workspace(
        temp.path(),
        "opencode-activity-alpha-with-a-long-name",
        "a.txt",
    );
    let beta = fixture_workspace(temp.path(), "activity-beta", "b.txt");
    let alpha_path = alpha.display().to_string();
    let beta_path = beta.display().to_string();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let alpha_id = open_workspace(&mut model, &alpha);
    let beta_id = open_workspace(&mut model, &beta);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, alpha_id);
    wait_explorer_ready(&mut headless, beta_id);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    assert_eq!(
        headless.model.active_workspace_id(),
        Some(beta_id),
        "the OpenCode workspace must stay in the background"
    );
    let initial_output = headless.render();
    let initial_alpha_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    let initial_beta_tab = headless.response(workspace_tab_id(beta_id)).rect;
    for tab in [initial_alpha_tab, initial_beta_tab] {
        assert!(
            tab_session_dots(&initial_output, tab).is_empty(),
            "an idle session map must paint no status dot: {tab:?}"
        );
    }
    assert!(
        text_rects(
            &initial_output,
            "opencode-activity-alpha-with-a-long-name",
            55.0,
        )
        .iter()
        .any(|rect| initial_alpha_tab.contains_rect(*rect)),
        "a closed OpenCode tab must keep its folder label"
    );

    let options =
        bridge_options(headless.model.workspace(alpha_id).unwrap()).expect("bridge options");
    let mut socket = connect(&options);
    headless.pump_until(|model| model.workspace(alpha_id).unwrap().is_connected());
    headless.render();
    let connected_idle_output = headless.render();
    let alpha_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    assert!(
        tab_session_dots(&connected_idle_output, alpha_tab).is_empty(),
        "a connected OpenCode tab with no sessions must paint no status dot"
    );
    assert!(
        text_rects(&connected_idle_output, "OpenCode", 55.0)
            .iter()
            .any(|rect| alpha_tab.contains_rect(*rect)),
        "a connected OpenCode tab must be labeled OpenCode"
    );
    headless.hover(workspace_tab_id(alpha_id));
    headless.advance(0.2);
    let no_session_hover = headless.render();
    let no_session_text = output_text(&no_session_hover);
    assert!(
        no_session_text.contains(&alpha_path) && !no_session_text.contains("Sessions:"),
        "an OpenCode tab with no sessions shows its folder: {no_session_text}"
    );
    headless.render_events(vec![egui::Event::PointerMoved(egui::pos2(
        4.0,
        headless.height - 4.0,
    ))]);
    headless.advance(0.2);

    send_sessions_state(
        &mut socket,
        1,
        &alpha,
        &[
            ("busy-session", true, false),
            ("idle-session", false, false),
        ],
    );
    headless.pump_until(|model| {
        model
            .workspace(alpha_id)
            .unwrap()
            .session_map()
            .rows()
            .len()
            == 2
    });

    // The extra pass also lets the lazily loaded SVG reach the texture cache.
    headless.render();
    let busy_output = headless.render_events_at(Vec::new(), headless.last_time + 0.5);
    let alpha_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    let beta_tab = headless.response(workspace_tab_id(beta_id)).rect;
    // One session runs and one is idle.
    let busy_dot = assert_status_dot(
        &busy_output,
        alpha_tab,
        made_app::theme::ACCENT,
        "the busy dot",
    );
    assert!(
        tab_session_dots(&busy_output, beta_tab).is_empty(),
        "a plain shell workspace must stay free of OpenCode session dots"
    );
    // The label, tooltip and accessible name carry the active session title.
    let summary = made_app::ui::workspace_tab_summaries(&headless.model)
        .into_iter()
        .find(|tab| tab.id == alpha_id)
        .unwrap();
    assert_eq!(summary.label, "Session 0");
    assert!(
        summary
            .tooltip
            .starts_with(&format!("Session 0\nRunning · OpenCode\n{alpha_path}")),
        "{}",
        summary.tooltip
    );
    assert_eq!(summary.accessible_name, "OpenCode — Session 0 — Running");

    let opencode_icon = icon_named("opencode.svg");
    let icon_image = painted_images(&busy_output)
        .into_iter()
        .find(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && alpha_tab.contains_rect(image.rect)
        })
        .expect("a connected workspace must paint opencode.svg in its tab");
    assert_eq!(
        icon_image.texture,
        icon_texture(&headless.ctx, opencode_icon),
        "the tab must reuse the vendored opencode.svg bytes"
    );
    assert_eq!(
        icon_image.tint,
        egui::Color32::WHITE,
        "the tab icon keeps the shipped SVG colors"
    );
    let alpha_label = text_rects(&busy_output, "Session 0", 55.0)
        .into_iter()
        .find(|rect| alpha_tab.contains_rect(*rect))
        .expect("the active OpenCode session title must be the label");
    assert!(
        icon_image.rect.right() < alpha_label.left(),
        "the OpenCode icon must precede the label: {:?} vs {:?}",
        icon_image.rect,
        alpha_label
    );
    assert!(
        (alpha_label.left() - (alpha_tab.left() + 10.0 + 22.0)).abs() < 1.0,
        "the label follows the 16px icon and its 6px gap: {:?} in {alpha_tab:?}",
        alpha_label
    );
    let busy_opacity = session_dot_alpha(&busy_dot) as f32 / 255.0;
    assert!(
        (0.34..=1.0).contains(&busy_opacity),
        "the busy dot opacity must stay between the pulse bounds: {busy_opacity}"
    );
    assert!(
        busy_dot.center.x - busy_dot.radius >= alpha_label.right() - 0.75,
        "the dot must not overlap the label: dot {:?}, label {alpha_label:?}",
        busy_dot.center
    );
    assert!(
        !text_rects(&busy_output, "×", 55.0)
            .iter()
            .any(|rect| alpha_tab.contains_rect(*rect)),
        "the close glyph must stay hidden at rest while session dots are visible"
    );

    let period = 1.8_f64;
    let next_period = ((headless.last_time / period).floor() + 1.0) * period;
    let bright_output = headless.render_events_at(Vec::new(), next_period + period * 0.25);
    let bright_alpha = session_dot_alpha(&tab_session_dots(&bright_output, alpha_tab)[0]);
    let dim_output = headless.render_events_at(Vec::new(), next_period + period * 0.75);
    let dim_alpha = session_dot_alpha(&tab_session_dots(&dim_output, alpha_tab)[0]);
    assert!(
        bright_alpha > dim_alpha,
        "the busy session dot must pulse in opacity: bright {bright_alpha}, dim {dim_alpha}"
    );
    assert!(
        (bright_alpha as i32 - 255).abs() <= 1,
        "the busy dot must reach full opacity: {bright_alpha}"
    );
    let dim_opacity = dim_alpha as f32 / 255.0;
    assert!(
        (dim_opacity - 0.35).abs() < 0.02,
        "the busy dot must dim to about 0.35 opacity: {dim_opacity}"
    );
    let close_target = headless.response(workspace_tab_close_id(alpha_id)).rect;
    assert!(
        close_target.width() >= 24.0 && close_target.height() >= 24.0,
        "the close target must stay at least 24x24: {close_target:?}"
    );
    assert!(
        (close_target.center().x - (alpha_tab.right() - 13.0)).abs() < 0.75
            && (close_target.center().y - alpha_tab.center().y).abs() < 0.75,
        "the close target must stay centered at right - 13: target {close_target:?}, tab {alpha_tab:?}"
    );
    assert!(
        (alpha_tab.width() - 141.8).abs() < 0.75,
        "the dot must keep the base width: {alpha_tab:?}"
    );
    assert!(
        (initial_alpha_tab.width() - 280.0).abs() < 0.75,
        "the disconnected folder tab must keep its long-label clamp: {initial_alpha_tab:?}"
    );
    // Usable label area ends 26px (close slot) + 14px (right-edge allowance) from the right.
    let label_area = alpha_tab.right() - 40.0 - alpha_label.left();
    assert!(
        (label_area - 69.8).abs() < 0.75,
        "the OpenCode label must keep its base text area: {label_area} (tab {alpha_tab:?}, label {alpha_label:?})"
    );
    assert!(
        !painted_images(&busy_output).into_iter().any(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && beta_tab.contains_rect(image.rect)
        }),
        "a plain shell workspace must not paint the OpenCode icon"
    );
    let beta_label = text_rects(&busy_output, "activity-beta", 55.0)
        .into_iter()
        .find(|rect| beta_tab.contains_rect(*rect))
        .expect("the shell tab label");
    assert!(
        (beta_label.left() - (beta_tab.left() + 10.0 + 22.0)).abs() < 1.0,
        "the shell label must start after the leading icon slot: {beta_label:?} in {beta_tab:?}"
    );
    let beta_expected_width = "activity-beta".chars().count() as f32 * 6.2 + 86.0;
    assert!(
        (beta_tab.width() - beta_expected_width).abs() < 0.75,
        "the shell tab width must not change for its icon: {beta_tab:?}"
    );
    let terminal_window = rect_shapes(&busy_output)
        .into_iter()
        .find(|shape| {
            (shape.rect.width() - 14.0).abs() < 0.75
                && (shape.rect.height() - 11.0).abs() < 0.75
                && (shape.stroke.width - 1.5).abs() < 0.05
                && shape.stroke.color == made_app::theme::TEXT_PRIMARY
                && beta_tab.contains_rect(shape.rect)
                && shape.rect.right() <= beta_label.left() - 2.0
        })
        .map(|shape| shape.rect)
        .expect("shell tab terminal window glyph");
    assert!(
        (terminal_window.center().x - (beta_tab.left() + 10.0 + 8.0)).abs() < 1.0
            && (terminal_window.center().y - beta_tab.center().y).abs() < 1.0,
        "the terminal glyph must be centered in the 16px slot: {terminal_window:?} in {beta_tab:?}"
    );
    let terminal_paths: Vec<_> = path_shapes(&busy_output)
        .into_iter()
        .filter(|path| {
            let bounds = egui::Rect::from_points(&path.points);
            beta_tab.contains_rect(bounds)
                && bounds.right() <= beta_label.left() - 1.0
                && matches!(
                    path.stroke.color,
                    egui::epaint::ColorMode::Solid(color)
                        if color == made_app::theme::TEXT_PRIMARY
                )
        })
        .collect();
    assert_eq!(
        terminal_paths.len(),
        2,
        "the shell tab terminal glyph must keep its chevron and cursor: {terminal_paths:?}"
    );
    assert!(
        terminal_window.contains_rect(egui::Rect::from_points(&terminal_paths[0].points))
            && terminal_window.contains_rect(egui::Rect::from_points(&terminal_paths[1].points)),
        "the shell tab prompt strokes must sit inside its terminal window"
    );

    headless.hover_until_text(workspace_tab_id(alpha_id), "Running");
    headless.advance(0.2);
    let busy_hover = headless.render();
    let busy_text = output_text(&busy_hover);
    assert!(
        busy_text.contains("Running") && !busy_text.contains("Sessions:"),
        "the busy tab tooltip must say the status: {busy_text}"
    );
    assert!(
        busy_text.contains(&alpha_path),
        "the OpenCode tab tooltip names the folder: {busy_text}"
    );
    let alpha_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    assert!(
        tab_session_dots(&busy_hover, alpha_tab).is_empty(),
        "hover must hide all session dots"
    );
    assert!(
        text_rects(&busy_hover, "×", 55.0)
            .iter()
            .any(|rect| alpha_tab.contains_rect(*rect)),
        "hover must show only the close glyph in place of the dots"
    );

    let beta_hover = headless.hover_until_text(workspace_tab_id(beta_id), &beta_path);
    assert!(
        output_text(&beta_hover).contains(&beta_path),
        "a plain shell tab must keep its full-path tooltip"
    );

    send_sessions_state(
        &mut socket,
        2,
        &alpha,
        &[
            ("attention-session", false, true),
            ("idle-session", false, false),
            ("busy-session", true, false),
        ],
    );
    headless.pump_until(|model| {
        model
            .workspace(alpha_id)
            .unwrap()
            .session_map()
            .rows()
            .len()
            == 3
    });
    headless.render_events(vec![egui::Event::PointerMoved(egui::pos2(
        4.0,
        headless.height - 4.0,
    ))]);
    headless.advance(0.2);
    let attention_output = headless.render_events_at(Vec::new(), headless.last_time + 0.25);
    let alpha_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    let attention_dot = assert_status_dot(
        &attention_output,
        alpha_tab,
        made_app::theme::WARNING,
        "attention outranks running and idle",
    );
    assert_eq!(session_dot_alpha(&attention_dot), 255, "it stands still");
    assert!(
        !text_rects(&attention_output, "×", 55.0)
            .iter()
            .any(|rect| alpha_tab.contains_rect(*rect)),
        "the close glyph must stay hidden at rest while session dots are visible"
    );

    // Crossfade mid-frame: both the dots and the X are partially painted.
    headless.render_events_at(
        vec![egui::Event::PointerMoved(alpha_tab.center())],
        headless.last_time + 1.0 / 60.0,
    );
    let mid_transition = headless.render_events_at(Vec::new(), headless.last_time + 0.05);
    let mid_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    let mid_dots = tab_session_dots(&mid_transition, mid_tab);
    assert_eq!(
        mid_dots.len(),
        1,
        "mid-transition must keep the dot painted"
    );
    assert!(
        mid_dots.iter().all(|dot| {
            let alpha = session_dot_alpha(dot);
            alpha > 0 && alpha < 255
        }),
        "mid-transition dots must be partially faded: {mid_dots:?}"
    );
    let mid_close_alpha = text_colors(&mid_transition, "×", 55.0)
        .into_iter()
        .find(|color| color.a() > 0)
        .expect("mid-transition close glyph");
    let full_close_alpha = made_app::theme::inactive_icon_color().a();
    assert!(
        mid_close_alpha.a() < full_close_alpha,
        "mid-transition X must be partially faded: {} vs {full_close_alpha}",
        mid_close_alpha.a()
    );

    headless.advance(0.2);
    let settled = headless.render();
    let settled_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    assert!(
        tab_session_dots(&settled, settled_tab).is_empty(),
        "after the transition only the close glyph may remain"
    );
    assert!(
        text_colors(&settled, "×", 55.0).contains(&made_app::theme::inactive_icon_color()),
        "the settled close glyph must paint at full opacity"
    );

    headless.render_events_at(
        vec![egui::Event::PointerMoved(egui::pos2(
            4.0,
            headless.height - 4.0,
        ))],
        headless.last_time + 1.0 / 60.0,
    );
    headless.advance(0.2);
    let returned = headless.render();
    let returned_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    let returned_dot = assert_status_dot(
        &returned,
        returned_tab,
        made_app::theme::WARNING,
        "the returned dot",
    );
    assert_eq!(session_dot_alpha(&returned_dot), 255);
    assert!(
        !text_rects(&returned, "×", 55.0)
            .iter()
            .any(|rect| returned_tab.contains_rect(*rect)),
        "the close glyph must fade out after leaving the tab"
    );

    headless.hover_until_text(workspace_tab_id(alpha_id), "Needs attention");
    headless.advance(0.2);
    let attention_hover = headless.render();
    let attention_text = output_text(&attention_hover);
    assert!(
        attention_text.contains("Needs attention") && !attention_text.contains("Sessions:"),
        "the tooltip must say the most urgent status: {attention_text}"
    );
    assert!(
        attention_text.contains(&alpha_path),
        "the OpenCode attention tooltip names the folder: {attention_text}"
    );
    let alpha_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    assert!(
        tab_session_dots(&attention_hover, alpha_tab).is_empty(),
        "hover must hide all session dots for mixed activity"
    );
    assert!(
        text_rects(&attention_hover, "×", 55.0)
            .iter()
            .any(|rect| alpha_tab.contains_rect(*rect)),
        "hover must show only the close glyph for mixed activity"
    );

    let many_sessions = [
        ("many-busy-0", true, false),
        ("many-busy-1", true, false),
        ("many-busy-2", true, false),
        ("many-busy-3", true, false),
        ("many-busy-4", true, false),
        ("many-busy-5", true, false),
        ("many-busy-6", true, false),
        ("many-busy-7", true, false),
        ("many-busy-8", true, false),
    ];
    send_sessions_state(&mut socket, 3, &alpha, &many_sessions);
    headless.pump_until(|model| {
        model
            .workspace(alpha_id)
            .unwrap()
            .session_map()
            .rows()
            .len()
            == 9
    });
    headless.render_events(vec![egui::Event::PointerMoved(egui::pos2(
        4.0,
        headless.height - 4.0,
    ))]);
    headless.advance(0.2);
    let many_output = headless.render_events_at(Vec::new(), headless.last_time + 0.25);
    let alpha_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    assert_status_dot(
        &many_output,
        alpha_tab,
        made_app::theme::ACCENT,
        "nine running sessions",
    );
    assert!(
        (alpha_tab.width() - 141.8).abs() < 0.75,
        "sessions must not change the tab's width: {alpha_tab:?}"
    );
    let many_hover = {
        headless.hover_until_text(workspace_tab_id(alpha_id), "Running");
        headless.advance(0.2);
        headless.render()
    };
    let many_text = output_text(&many_hover);
    assert!(
        many_text.contains("\nRunning · OpenCode\n"),
        "the status without a count: {many_text}"
    );
    assert!(
        many_text.contains(&alpha_path),
        "the OpenCode tooltip names the folder: {many_text}"
    );
    let alpha_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    assert!(
        tab_session_dots(&many_hover, alpha_tab).is_empty(),
        "hover must hide the dot"
    );
    assert!(
        text_rects(&many_hover, "×", 55.0)
            .iter()
            .any(|rect| alpha_tab.contains_rect(*rect)),
        "hover must show only the close glyph"
    );

    headless.render_events(vec![egui::Event::PointerMoved(egui::pos2(
        4.0,
        headless.height - 4.0,
    ))]);
    headless.focus(workspace_tab_id(alpha_id));
    headless.advance(0.2);
    let focused = headless.render();
    let alpha_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    assert!(
        tab_session_dots(&focused, alpha_tab).is_empty(),
        "keyboard focus must hide all session dots"
    );
    assert!(
        text_rects(&focused, "×", 55.0)
            .iter()
            .any(|rect| alpha_tab.contains_rect(*rect)),
        "keyboard focus must show only the close glyph in place of the dots"
    );

    send(
        &mut socket,
        json!({"type":"goodbye", "reason":"normal exit"}),
    );
    headless.pump_until(|model| !model.workspace(alpha_id).unwrap().is_connected());
    headless.render();
    let disconnected = headless.render();
    let alpha_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    assert!(
        tab_session_dots(&disconnected, alpha_tab).is_empty(),
        "a disconnected OpenCode tab must paint no session dots"
    );
    assert!(
        !painted_images(&disconnected).into_iter().any(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && alpha_tab.contains_rect(image.rect)
        }),
        "the icon must disappear when the integration disconnects"
    );
    assert!(
        text_rects(
            &disconnected,
            "opencode-activity-alpha-with-a-long-name",
            55.0,
        )
        .iter()
        .any(|rect| alpha_tab.contains_rect(*rect)),
        "the disconnected tab must revert to its folder label"
    );
    assert!(
        (alpha_tab.width() - 280.0).abs() < 0.75,
        "the reverted folder label must restore the long-label width: {alpha_tab:?}"
    );
    headless.hover_until_text(workspace_tab_id(alpha_id), &alpha_path);
    headless.advance(0.2);
    let idle_hover = headless.render();
    let alpha_tab = headless.response(workspace_tab_id(alpha_id)).rect;
    assert!(
        text_rects(&idle_hover, "×", 55.0)
            .iter()
            .any(|rect| alpha_tab.contains_rect(*rect)),
        "the idle close glyph must become visible on hover"
    );
    assert!(
        tab_session_dots(&idle_hover, alpha_tab).is_empty(),
        "an idle tab must keep the no-status close behavior"
    );
    assert!(
        output_text(&idle_hover).contains(&alpha_path),
        "the reverted folder tab must show its full-path tooltip"
    );
}

#[test]
fn explorer_rows_use_unified_metrics_and_open_folder_treatment() {
    if isolated("explorer_rows_use_unified_metrics_and_open_folder_treatment") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("rows");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.render();
    headless.click(
        headless
            .model
            .workspace(id)
            .unwrap()
            .explorer()
            .unwrap()
            .row_widget_id(0),
    );
    headless.pump_until_rows(id, 2);
    headless.render();
    headless.click(
        headless
            .model
            .workspace(id)
            .unwrap()
            .explorer()
            .unwrap()
            .row_widget_id(1),
    );
    let output = headless.render();
    let layout = made_app::theme::Layout::for_window(1280.0, 800.0);
    let explorer_left = 1280.0 - layout.gutter - layout.right_card_width;
    let body_top = layout.content_top() + layout.card_header_height;
    let selected = rects_with_fill(&output, made_app::theme::BG_SELECTED)
        .into_iter()
        .find(|rect| rect.left() > explorer_left && rect.top() > body_top)
        .expect("selected explorer row fill");
    assert!((selected.height() - 24.0).abs() < 0.5);
    let selected_shape = rect_shapes(&output)
        .into_iter()
        .find(|shape| shape.fill == made_app::theme::BG_SELECTED && shape.rect == selected)
        .expect("selected explorer row shape");
    assert_eq!(selected_shape.corner_radius, egui::CornerRadius::same(6));
    assert!(
        (selected.left() - (explorer_left + 12.0)).abs() < 1.0,
        "tree row must inset 4px inside the 8px body padding: {selected:?}"
    );
    assert!(
        !rects_with_fill(&output, made_app::theme::ACCENT)
            .iter()
            .any(|rect| rect.left() > explorer_left
                && rect.top() > body_top
                && rect.width() <= 3.0
                && (20.0..=25.0).contains(&rect.height())),
        "selected explorer row must not paint an accent side bar"
    );
    let expanded_colors = text_colors(&output, "src", body_top + 24.0);
    assert!(
        expanded_colors.contains(&made_app::theme::TEXT_PRIMARY),
        "expanded folder label must be brighter: {expanded_colors:?}"
    );

    let folder_row = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    let file_row = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(1);
    let folder_rect = headless.response(folder_row).rect;
    let file_rect = headless.response(file_row).rect;
    assert!(
        !rect_shapes(&output).iter().any(|shape| {
            (shape.fill == made_app::theme::BG_SELECTED || shape.fill == made_app::theme::BG_HOVER)
                && shape.rect.intersect(folder_rect).height() > 0.5
        }),
        "an expanded but unselected folder must paint no row fill"
    );

    let folder_text = text_rects(&output, "src", body_top + 24.0)
        .into_iter()
        .find(|rect| rect.top() > body_top)
        .expect("expanded folder label");
    assert!(
        (folder_text.left() - (explorer_left + 36.0)).abs() < 1.0,
        "depth-0 text must start 28px from the row edge: {folder_text:?}"
    );
    assert!(
        (folder_text.center().y - folder_rect.center().y).abs() < 0.75,
        "folder label must be vertically centered in the row: {folder_text:?} vs {folder_rect:?}"
    );
    let file_text = text_rects(&output, "main.rs", body_top + 48.0)
        .into_iter()
        .find(|rect| rect.top() > body_top)
        .expect("child file label");
    assert!(
        (file_text.left() - (folder_text.left() + 14.0)).abs() < 1.0,
        "depth must add exactly 14px: {file_text:?} vs {folder_text:?}"
    );
    assert!(
        (file_text.center().y - file_rect.center().y).abs() < 0.75,
        "file label must be vertically centered in the row: {file_text:?} vs {file_rect:?}"
    );
    assert!(
        !output_text(&output).contains('▾') && !output_text(&output).contains('▸'),
        "the folder disclosure triangle must not paint as a font glyph"
    );
    assert!(
        !output_text(&output).contains('·'),
        "the file bullet must not paint as a font glyph"
    );
    let folder_icon =
        icon_in_slot(&output, folder_rect, 0).expect("expanded folder Material icon in its slot");
    assert_eq!(
        folder_icon.texture,
        icon_texture(&headless.ctx, icon_named("folder-src-open.svg"),),
        "an expanded folder must show its open icon"
    );
    assert!(
        (folder_icon.rect.center().y - folder_text.center().y).abs() < 0.75,
        "folder icon must share the label's optical center: {folder_icon:?} vs {folder_text:?}"
    );
    let file_icon =
        icon_in_slot(&output, file_rect, 1).expect("file Material icon in its depth-1 slot");
    assert_eq!(
        file_icon.texture,
        icon_texture(&headless.ctx, icon_named("rust.svg"),),
        "main.rs must show its Rust icon"
    );
    assert!(
        (file_icon.rect.center().y - file_text.center().y).abs() < 0.75,
        "file icon must share the label's optical center: {file_icon:?} vs {file_text:?}"
    );
    assert!(
        (file_icon.rect.center().x - (folder_icon.rect.center().x + 14.0)).abs() < 1.5,
        "depth must shift the icon slot by 14px: {file_icon:?} vs {folder_icon:?}"
    );

    let hovered = headless.hover(folder_row);
    let hover_fill = rects_with_fill(&hovered, made_app::theme::BG_HOVER)
        .into_iter()
        .find(|rect| rect.left() > explorer_left && rect.top() > body_top)
        .expect("hovered explorer row fill");
    assert!((hover_fill.height() - 24.0).abs() < 0.5);
    assert_eq!(
        rect_shapes(&hovered)
            .into_iter()
            .find(|shape| shape.fill == made_app::theme::BG_HOVER && shape.rect == hover_fill)
            .expect("hovered explorer row shape")
            .corner_radius,
        egui::CornerRadius::same(6)
    );
}

#[test]
fn explorer_rows_render_material_icons_in_the_icon_slot() {
    if isolated("explorer_rows_render_material_icons_in_the_icon_slot") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("icons");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.pump_until_rows(id, 2);
    let output = headless.render();

    // Directories sort first: the collapsed `src` folder, then `main.rs`.
    let folder = icon_in_slot(&output, explorer_row_rect(&headless, id, 0), 0)
        .expect("folder icon in its 16px slot");
    let file = icon_in_slot(&output, explorer_row_rect(&headless, id, 1), 0)
        .expect("file icon in its 16px slot");
    assert_eq!(
        folder.texture,
        icon_texture(&headless.ctx, icon_named("folder-src.svg"),),
        "a collapsed src folder must show its closed icon"
    );
    assert_eq!(
        file.texture,
        icon_texture(&headless.ctx, icon_named("rust.svg"),),
        "main.rs must show its Rust icon"
    );
    assert_ne!(folder.texture, file.texture, "folder and file icons differ");
    for image in [folder, file] {
        assert_eq!(
            image.tint,
            egui::Color32::WHITE,
            "icons keep the neutral tint"
        );
        assert_eq!(image.stroke, egui::Stroke::NONE, "icons paint no border");
        assert_eq!(
            image.corner_radius,
            egui::CornerRadius::ZERO,
            "icons paint no rounding"
        );
    }
}

#[test]
fn explorer_folder_icon_changes_between_closed_and_open() {
    if isolated("explorer_folder_icon_changes_between_closed_and_open") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("named-folder");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    let output = headless.render();
    let closed = icon_in_slot(&output, explorer_row_rect(&headless, id, 0), 0)
        .expect("collapsed folder icon");
    assert_eq!(
        closed.texture,
        icon_texture(&headless.ctx, icon_named("folder-src.svg"),),
        "a collapsed folder must show its closed icon"
    );

    headless.click(explorer_row_id(&headless, id, 0));
    headless.pump_until_rows(id, 2);
    let output = headless.render();
    let open = icon_in_slot(&output, explorer_row_rect(&headless, id, 0), 0)
        .expect("expanded folder icon");
    assert_eq!(
        open.texture,
        icon_texture(&headless.ctx, icon_named("folder-src-open.svg"),),
        "an expanded folder must show its open icon"
    );
    assert_ne!(
        closed.texture, open.texture,
        "closed and open folder icons must differ"
    );
}

#[test]
fn explorer_default_folder_icon_changes_between_closed_and_open() {
    if isolated("explorer_default_folder_icon_changes_between_closed_and_open") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("default-folder");
    fs::create_dir_all(root.join("zz-plain")).unwrap();
    fs::write(root.join("zz-plain/inner.txt"), "inner\n").unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    let output = headless.render();
    let closed = icon_in_slot(&output, explorer_row_rect(&headless, id, 0), 0)
        .expect("collapsed default folder icon");
    assert_eq!(
        closed.texture,
        icon_texture(&headless.ctx, icon_named("folder.svg"),),
        "an unmapped collapsed folder must show the theme's default closed icon"
    );

    headless.click(explorer_row_id(&headless, id, 0));
    headless.pump_until_rows(id, 2);
    let output = headless.render();
    let open = icon_in_slot(&output, explorer_row_rect(&headless, id, 0), 0)
        .expect("expanded default folder icon");
    assert_eq!(
        open.texture,
        icon_texture(&headless.ctx, icon_named("folder-open.svg"),),
        "an unmapped expanded folder must show the theme's default open icon"
    );
    assert_ne!(
        closed.texture, open.texture,
        "default closed and open folder icons must differ"
    );
}

#[test]
fn explorer_unknown_file_uses_default_icon() {
    if isolated("explorer_unknown_file_uses_default_icon") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("unknown-file");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("notes.zzunknown"), "notes\n").unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    let output = headless.render();
    let icon = icon_in_slot(&output, explorer_row_rect(&headless, id, 0), 0)
        .expect("unknown file icon in its 16px slot");
    assert_eq!(
        icon.texture,
        icon_texture(&headless.ctx, icon_named("file.svg")),
        "an unmapped file must show the theme's default file icon"
    );
}

#[test]
fn explorer_rows_keep_text_offsets_and_vertical_centering() {
    if isolated("explorer_rows_keep_text_offsets_and_vertical_centering") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("layout");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    for (width, height) in [(1280.0, 800.0), (720.0, 480.0)] {
        let mut model =
            AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
        let id = open_workspace(&mut model, &root);
        let mut headless = Headless::new(model, width, height);
        wait_explorer_ready(&mut headless, id);
        headless.render();
        headless.click(explorer_row_id(&headless, id, 0));
        headless.pump_until_rows(id, 2);
        let output = headless.render();

        let layout = made_app::theme::Layout::for_window(width, height);
        let explorer_left = width - layout.gutter - layout.right_card_width;
        let body_top = layout.content_top() + layout.card_header_height;
        let folder_row = explorer_row_rect(&headless, id, 0);
        let file_row = explorer_row_rect(&headless, id, 1);
        assert!(
            (folder_row.height() - 24.0).abs() < 0.5 && (file_row.height() - 24.0).abs() < 0.5,
            "{width}x{height}: rows keep 24px height: {folder_row:?} {file_row:?}"
        );
        assert!(
            (folder_row.left() - (explorer_left + 8.0)).abs() < 1.0,
            "{width}x{height}: rows keep the 4px inset inside the body padding: {folder_row:?}"
        );

        // Text starts 28px from the row edge at depth 0, plus 14px per depth.
        let folder_text = text_rects(&output, "src", body_top + 24.0)
            .into_iter()
            .find(|rect| rect.top() > body_top)
            .expect("folder label");
        let file_text = text_rects(&output, "main.rs", body_top + 48.0)
            .into_iter()
            .find(|rect| rect.top() > body_top)
            .expect("file label");
        assert!(
            (folder_text.left() - (folder_row.left() + 28.0)).abs() < 1.0,
            "{width}x{height}: depth-0 text must start 28px from the row edge: {folder_text:?}"
        );
        assert!(
            (file_text.left() - (folder_row.left() + 42.0)).abs() < 1.0,
            "{width}x{height}: depth 1 must add exactly 14px: {file_text:?}"
        );

        // Each 16px icon sits in the inset slot, 4px before its label, and
        // shares the label's vertical optical center.
        for (row, depth, text) in [(folder_row, 0, folder_text), (file_row, 1, file_text)] {
            let icon = icon_in_slot(&output, row, depth).expect("icon in its slot");
            assert!(
                (icon.rect.left() - (row.left() + 8.0 + 14.0 * depth as f32)).abs() < 1.0,
                "{width}x{height}: icon must start in the inset slot: {icon:?} vs {row:?}"
            );
            assert!(
                (text.left() - icon.rect.right() - 4.0).abs() < 1.0,
                "{width}x{height}: label keeps its 4px gap after the icon: {icon:?} vs {text:?}"
            );
            assert!(
                (icon.rect.center().y - text.center().y).abs() < 0.75
                    && (icon.rect.center().y - row.center().y).abs() < 0.75,
                "{width}x{height}: icon and label share the row's optical center: {icon:?} vs {text:?}"
            );
        }

        // The former disclosure triangle and bullet are not painted in the tree.
        let tree_body = egui::Rect::from_min_max(
            egui::pos2(explorer_left, body_top),
            egui::pos2(width, height),
        );
        assert!(
            path_shapes(&output)
                .iter()
                .all(|path| !tree_body.contains(path_center(path))),
            "{width}x{height}: the app-drawn disclosure triangle must not paint"
        );
        assert!(
            circle_shapes(&output)
                .iter()
                .all(|circle| !tree_body.contains(circle.center)),
            "{width}x{height}: the app-drawn file bullet must not paint"
        );

        // The unselected file row gains no fill, border, outline, or accent.
        let slot = icon_slot(file_row, 1);
        let extra: Vec<egui::Rect> = rect_shapes(&output)
            .into_iter()
            .filter(|shape| {
                shape.fill_texture_id() == egui::TextureId::default()
                    && shape.rect.height() <= 24.5
                    && shape.rect.intersects(slot)
            })
            .map(|shape| shape.rect)
            .collect();
        assert!(
            extra.is_empty(),
            "{width}x{height}: the icon must not add a fill, border, or accent: {extra:?}"
        );
    }
}

#[test]
fn explorer_selected_row_fill_keeps_icon_inset() {
    if isolated("explorer_selected_row_fill_keeps_icon_inset") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "icon-inset", "entry.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.render();
    let row_id = explorer_row_id(&headless, id, 0);
    headless.click(row_id);
    let output = headless.render();

    let row = headless.response(row_id).rect;
    let fill = rects_with_fill(&output, made_app::theme::BG_SELECTED)
        .into_iter()
        .find(|rect| rect.intersects(row) && (rect.height() - 24.0).abs() < 0.5)
        .expect("selected row fill");
    let icon = icon_in_slot(&output, row, 0).expect("selected row icon");
    assert!(
        (fill.left() - (row.left() + 4.0)).abs() < 0.5,
        "the fill must keep its 4px horizontal inset: {fill:?} vs {row:?}"
    );
    assert!(
        icon.rect.left() >= fill.left() + 3.5,
        "the icon must sit at least 3.5px inside the fill's left edge: {icon:?} vs {fill:?}"
    );
    assert!(
        icon.rect.left() >= fill.left() && icon.rect.right() <= fill.right(),
        "the icon must stay fully inside the fill horizontally: {icon:?} vs {fill:?}"
    );
}

#[test]
fn explorer_icons_keep_full_color_on_hover_and_selection() {
    if isolated("explorer_icons_keep_full_color_on_hover_and_selection") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("states");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.pump_until_rows(id, 2);
    let tree_id = headless
        .model
        .workspace(id)
        .and_then(Workbench::explorer)
        .expect("explorer")
        .tree_focus_id();

    // At rest, the file row has no state fill.
    let output = headless.render();
    let row = explorer_row_rect(&headless, id, 1);
    let rest = icon_in_slot(&output, row, 0).expect("file icon at rest");
    assert_eq!(
        rest.texture,
        icon_texture(&headless.ctx, icon_named("rust.svg"),)
    );
    assert!(
        rects_with_fill(&output, made_app::theme::BG_HOVER)
            .iter()
            .chain(rects_with_fill(&output, made_app::theme::BG_SELECTED).iter())
            .all(|rect| !rect.intersects(row)),
        "the file row must start without a state fill"
    );

    // Hover changes the row fill, never the icon.
    let hovered_output = headless.hover(explorer_row_id(&headless, id, 1));
    let hovered = icon_in_slot(&hovered_output, row, 0).expect("file icon while hovered");
    assert!(
        rects_with_fill(&hovered_output, made_app::theme::BG_HOVER)
            .iter()
            .any(|rect| rect.intersects(row)),
        "hover must keep the row fill"
    );
    assert_eq!(
        (hovered.texture, hovered.tint),
        (rest.texture, rest.tint),
        "hover must not recolor the icon"
    );

    // Keyboard focus selects the file row: the fill changes, the icon does not.
    headless.render_events(vec![egui::Event::PointerMoved(egui::pos2(4.0, 796.0))]);
    headless.focus(tree_id);
    headless.press_key(egui::Key::ArrowDown);
    let selected_output = headless.render();
    assert_eq!(
        headless
            .model
            .workspace(id)
            .and_then(Workbench::explorer)
            .and_then(ExplorerPane::selected_path),
        Some(fs::canonicalize(root.join("main.rs")).unwrap().as_path()),
        "arrow navigation must select the file row"
    );
    let selected = icon_in_slot(&selected_output, row, 0).expect("file icon while selected");
    assert!(
        rects_with_fill(&selected_output, made_app::theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.intersects(row)),
        "selection must keep the row fill"
    );
    for image in [rest, hovered, selected] {
        assert_eq!(
            (image.texture, image.tint),
            (rest.texture, egui::Color32::WHITE),
            "rest, hover, and selection must all render the same full-color icon"
        );
    }
}

#[cfg(unix)]
#[test]
fn explorer_special_rows_keep_explicit_markers() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    if isolated("explorer_special_rows_keep_explicit_markers") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("markers");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("target.txt"), "target\n").unwrap();
    symlink(root.join("target.txt"), root.join("link.txt")).unwrap();
    let mkfifo = std::process::Command::new("mkfifo")
        .arg(root.join("pipe"))
        .status()
        .expect("mkfifo");
    assert!(mkfifo.success(), "mkfifo must create the special entry");
    // An unreadable folder shows an error row once expanded.
    let locked = root.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let _restore = RestoreMode(locked);

    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.render();
    headless.click(explorer_row_id(&headless, id, 0));
    headless.pump_until_rows(id, 5);
    let output = headless.render();

    // Rows: the expanded folder, its error row, then symlink, special, and file.
    let locked_row = explorer_row_rect(&headless, id, 0);
    let error_row = explorer_row_rect(&headless, id, 1);
    let link_row = explorer_row_rect(&headless, id, 2);
    let pipe_row = explorer_row_rect(&headless, id, 3);
    let target_row = explorer_row_rect(&headless, id, 4);
    for (label, row) in [
        ("link.txt", link_row),
        ("pipe", pipe_row),
        ("target.txt", target_row),
    ] {
        assert!(
            text_rects(&output, label, 1000.0)
                .iter()
                .any(|rect| (rect.center().y - row.center().y).abs() < 0.75),
            "{label} must occupy row {row:?}"
        );
    }

    let marker = |glyph: &str, row: egui::Rect, depth: usize| {
        glyph_marks(&output, glyph)
            .into_iter()
            .find(|(rect, _)| {
                (rect.center().y - row.center().y).abs() < 0.75
                    && (rect.center().x - (row.left() + 16.0 + 14.0 * depth as f32)).abs() < 1.5
            })
            .unwrap_or_else(|| panic!("{glyph} marker must sit in its icon slot of {row:?}"))
            .1
    };
    assert_eq!(
        marker("@", link_row, 0),
        made_app::theme::TEXT_TERTIARY,
        "symlink rows keep the @ marker in the tertiary tone"
    );
    assert_eq!(
        marker("?", pipe_row, 0),
        made_app::theme::TEXT_TERTIARY,
        "special rows keep the ? marker in the tertiary tone"
    );
    assert_eq!(
        marker("!", error_row, 1),
        made_app::theme::ERROR,
        "error rows keep the ! marker in the error tone"
    );
    for (row, depth) in [(link_row, 0), (pipe_row, 0), (error_row, 1)] {
        assert!(
            icon_in_slot(&output, row, depth).is_none(),
            "special rows must not show a theme icon: {row:?}"
        );
    }

    // Folders and regular files keep their theme icons.
    assert_eq!(
        icon_in_slot(&output, locked_row, 0)
            .expect("expanded folder icon")
            .texture,
        icon_texture(&headless.ctx, icon_named("folder-open.svg"),)
    );
    assert_eq!(
        icon_in_slot(&output, target_row, 0)
            .expect("file icon")
            .texture,
        icon_texture(&headless.ctx, icon_named("document.svg"),)
    );
}

#[test]
fn explorer_selection_and_tree_focus_paint_no_outline() {
    if isolated("explorer_selection_and_tree_focus_paint_no_outline") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("outline");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.render();
    let folder_row = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    headless.click(folder_row);
    headless.pump_until_rows(id, 2);
    let tree_id = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .tree_focus_id();
    assert!(
        headless.ctx.memory(|memory| memory.has_focus(tree_id)),
        "clicking a tree row must focus the tree container"
    );
    let output = headless.render();

    let layout = made_app::theme::Layout::for_window(1280.0, 800.0);
    let explorer_left = 1280.0 - layout.gutter - layout.right_card_width;
    let explorer = egui::Rect::from_min_max(
        egui::pos2(explorer_left, layout.content_top()),
        egui::pos2(1280.0, 800.0),
    );
    let folder_rect = headless.response(folder_row).rect;
    assert!(
        rects_with_fill(&output, made_app::theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.intersects(folder_rect)),
        "pointer selection must keep the inset BG_SELECTED fill"
    );
    assert!(
        text_colors(&output, "src", 250.0).contains(&made_app::theme::TEXT_PRIMARY),
        "pointer selection must keep the primary label"
    );
    assert!(
        focus_ring_rects(&output, explorer).is_empty(),
        "pointer focus must not paint a row or container outline: {:?}",
        focus_ring_rects(&output, explorer)
    );

    headless.focus(tree_id);
    let focused = headless.render();
    assert!(
        headless.ctx.memory(|memory| memory.has_focus(tree_id)),
        "tree must still own keyboard focus"
    );
    assert!(
        focus_ring_rects(&focused, explorer).is_empty(),
        "keyboard tree focus must not paint a row or container outline: {:?}",
        focus_ring_rects(&focused, explorer)
    );
    assert!(
        rects_with_fill(&focused, made_app::theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.intersects(folder_rect)),
        "keyboard focus must keep the selection fill"
    );
}

#[test]
fn tree_focus_with_no_selection_selects_first_row_without_preview() {
    if isolated("tree_focus_with_no_selection_selects_first_row_without_preview") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("tree-focus");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("alpha.txt"), "a\n").unwrap();
    fs::write(root.join("beta.txt"), "b\n").unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.render();
    assert_eq!(
        headless
            .model
            .workspace(id)
            .unwrap()
            .explorer()
            .unwrap()
            .selected_path(),
        None,
        "the tree must start without a selection"
    );

    let tree_id = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .tree_focus_id();
    let first_row = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    // This is the Tab/programmatic focus path; no pointer click occurs.
    headless.focus(tree_id);
    let output = headless.render();

    let workbench = headless.model.workspace(id).unwrap();
    let explorer = workbench.explorer().unwrap();
    assert_eq!(
        explorer.selected_path(),
        Some(fs::canonicalize(root.join("alpha.txt")).unwrap().as_path()),
        "focusing the tree must select its first visible row"
    );
    assert!(
        explorer.preview_path().is_none(),
        "focus must not auto-open a first-row file"
    );
    let row_rect = headless.response(first_row).rect;
    assert!(
        rects_with_fill(&output, made_app::theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.intersects(row_rect)),
        "first-row focus selection must use the inset BG_SELECTED fill"
    );
    assert!(
        text_colors(&output, "alpha.txt", 250.0).contains(&made_app::theme::TEXT_PRIMARY),
        "first-row focus selection must use primary text"
    );
    let layout = made_app::theme::Layout::for_window(1280.0, 800.0);
    let explorer_rect = egui::Rect::from_min_max(
        egui::pos2(1280.0 - layout.gutter - layout.right_card_width, 0.0),
        egui::pos2(1280.0, 800.0),
    );
    assert!(
        focus_ring_rects(&output, explorer_rect).is_empty(),
        "first-row focus must not paint a container/row outline: {:?}",
        focus_ring_rects(&output, explorer_rect)
    );
}

#[test]
fn icon_only_header_actions_expose_tooltips_and_visible_focus() {
    if isolated("icon_only_header_actions_expose_tooltips_and_visible_focus") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "icons", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    headless.render();
    for action in [
        top_action_id("open-folder"),
        top_workspace_action_id(id, "explorer"),
        made_app::theme::wordmark_id(),
    ] {
        let response = headless.response(action);
        assert!(
            response.rect.width() >= 24.0 && response.rect.height() >= 24.0,
            "header action target below 24px: {action:?} {:?}",
            response.rect
        );
    }
    assert!(
        headless
            .ctx
            .read_response(top_action_id("diagnostics"))
            .is_none(),
        "the header must not render a Diagnostics icon"
    );
    let open_folder_rect = headless.response(top_action_id("open-folder")).rect;
    let hovered_output = headless.hover_until_text(top_action_id("open-folder"), "Open workspace");
    let hovered = output_text(&hovered_output);
    assert!(
        hovered.contains("Open workspace"),
        "Open workspace tooltip missing: {hovered}"
    );
    assert!(
        rects_with_fill(&hovered_output, made_app::theme::BG_HOVER)
            .iter()
            .any(|rect| rect.contains_rect(open_folder_rect)),
        "hovered header icon must use BG_HOVER"
    );
    let hovered = output_text(
        &headless.hover_until_text(top_workspace_action_id(id, "explorer"), "Hide explorer"),
    );
    assert!(
        hovered.contains("Hide explorer"),
        "Explorer tooltip missing: {hovered}"
    );
    let hovered = headless.hover_until_text(made_app::theme::wordmark_id(), "About");
    let hovered_text = output_text(&hovered);
    assert!(
        hovered_text.contains("About"),
        "wordmark About tooltip missing: {hovered_text}"
    );
    let wordmark_rect = headless.response(made_app::theme::wordmark_id()).rect;
    assert!(
        !rects_with_fill(&hovered, made_app::theme::BG_HOVER)
            .iter()
            .any(|rect| rect.intersects(wordmark_rect)),
        "the wordmark trigger must not paint a hover fill"
    );
    headless.focus(top_action_id("open-folder"));
    let focused = headless.render();
    assert!(
        has_stroke_color(&focused, made_app::theme::FOCUS),
        "focused header icon must paint a visible focus ring"
    );
    headless.focus(made_app::theme::wordmark_id());
    let focused = headless.render();
    assert!(
        has_stroke_color(&focused, made_app::theme::FOCUS),
        "focused wordmark trigger must paint a visible focus ring"
    );
}

#[test]
fn wordmark_about_trigger_opens_only_with_an_active_workspace() {
    if isolated("wordmark_about_trigger_opens_only_with_an_active_workspace") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "wordmark-about", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    let closed = output_text(&headless.render());
    assert!(
        !closed.contains("Show diagnostics"),
        "About must start closed: {closed}"
    );

    headless.click(made_app::theme::wordmark_id());
    let opened = output_text(&headless.render());
    assert!(
        opened.contains("Show diagnostics"),
        "pointer activation must open About: {opened}"
    );

    headless.focus(made_app::theme::wordmark_id());
    headless.press_key(egui::Key::Enter);
    let closed = output_text(&headless.render());
    assert!(
        !closed.contains("Show diagnostics"),
        "Enter must close About: {closed}"
    );

    headless.focus(made_app::theme::wordmark_id());
    headless.press_key(egui::Key::Space);
    let opened = output_text(&headless.render());
    assert!(
        opened.contains("Show diagnostics"),
        "Space must open About: {opened}"
    );

    // Pre-start shell: a launch plan exists, but no workspace runtime is active.
    let plan = LaunchPlan::open(&root, WorkspaceSource::Picker).unwrap();
    let model = AppModel::from_launch(WorkspaceLaunch::from_plan(plan), AppOptions::new());
    assert!(model.active_workspace_id().is_none());
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.render_ui_only(Vec::new());
    headless.render_ui_only(Vec::new());
    let position = headless
        .response(made_app::theme::wordmark_id())
        .rect
        .center();
    headless.render_ui_only(vec![egui::Event::PointerMoved(position)]);
    headless.render_ui_only(vec![pointer_button(position, true)]);
    let output = headless.render_ui_only(vec![pointer_button(position, false)]);
    assert!(headless.model.active_workspace_id().is_none());
    assert!(
        !output_text(&output).contains("Show diagnostics"),
        "activation without an active workspace must not open About"
    );
}

#[test]
fn about_reveals_diagnostics_on_demand_and_resets_when_reopened() {
    if isolated("about_reveals_diagnostics_on_demand_and_resets_when_reopened") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "about-screen", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);

    headless.click(made_app::theme::wordmark_id());
    let pane_id = headless.model.workspace(id).unwrap().pane_id().to_owned();
    let toggle_id = about_diagnostics_toggle_id(&pane_id);
    let window_id = egui::Id::unique(("made-about-window", pane_id.as_str()));
    let default_output = headless.render();
    let text = output_text(&default_output);
    for expected in [
        "MADE",
        &format!("{} {}", made_app::APP_NAME, made_app::APP_VERSION),
        "Minimal Agentic Development Environment",
        made_app::APP_DESCRIPTION,
        "Show diagnostics",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }
    assert!(
        rects_with_fill(&default_output, made_app::theme::ACCENT).is_empty(),
        "the hidden diagnostics toggle must not use the active accent fill"
    );
    for hidden in [
        "Copy diagnostics",
        "Previous log",
        "Copy log path",
        "Effective root",
    ] {
        assert!(!text.contains(hidden), "About leaked {hidden:?}: {text}");
    }
    let collapsed_window = headless
        .ctx
        .memory(|memory| memory.area_rect(window_id))
        .expect("About window rect");
    assert!(
        collapsed_window.height() < 300.0,
        "collapsed About must stay compact: {collapsed_window:?}"
    );

    headless.click(toggle_id);
    headless.render_events_at(Vec::new(), headless.last_time + 1.0 / 60.0);
    let mid_window = headless
        .ctx
        .memory(|memory| memory.area_rect(window_id))
        .expect("About window rect");
    assert!(
        mid_window.height() > collapsed_window.height() && mid_window.height() < 700.0,
        "diagnostics reveal must animate through an intermediate height: collapsed {collapsed_window:?}, mid {mid_window:?}"
    );
    settle_about_animation(&mut headless);
    let revealed_output = headless.render();
    let text = output_text(&revealed_output);
    for expected in [
        "Hide diagnostics",
        "Copy diagnostics",
        "Previous log",
        "Effective root",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }
    assert!(!text.contains("Show diagnostics"));
    assert!(
        !rects_with_fill(&revealed_output, made_app::theme::ACCENT).is_empty(),
        "the revealed diagnostics toggle must use the active accent fill"
    );
    let expanded_window = headless
        .ctx
        .memory(|memory| memory.area_rect(window_id))
        .expect("About window rect");
    assert!(
        expanded_window.height() > collapsed_window.height() + 100.0,
        "revealing diagnostics must grow About: collapsed {collapsed_window:?}, expanded {expanded_window:?}"
    );
    assert!(
        expanded_window.height() >= 720.0,
        "revealed About must use the available app height: {expanded_window:?}"
    );

    headless.click(toggle_id);
    settle_about_animation(&mut headless);
    let hidden_output = headless.render();
    let text = output_text(&hidden_output);
    assert!(text.contains("Show diagnostics"));
    assert!(!text.contains("Copy diagnostics"));
    assert!(
        rects_with_fill(&hidden_output, made_app::theme::ACCENT).is_empty(),
        "the closed diagnostics toggle must return to the secondary treatment"
    );
    let collapsed_again = headless
        .ctx
        .memory(|memory| memory.area_rect(window_id))
        .expect("About window rect");
    assert!(
        collapsed_again.height() < 300.0,
        "hiding diagnostics must return About to its compact height: {collapsed_again:?}"
    );

    let about_rect = headless
        .ctx
        .memory(|memory| {
            memory.area_rect(egui::Id::unique(("made-about-window", pane_id.as_str())))
        })
        .expect("About window rect");
    headless.focus(toggle_id);
    let focused = headless.render();
    assert!(
        !focus_ring_rects(&focused, about_rect.expand(4.0)).is_empty(),
        "About diagnostics toggle must paint a visible focus ring"
    );
    headless.focus(toggle_id);
    headless.press_key(egui::Key::Enter);
    assert!(output_text(&headless.render()).contains("Hide diagnostics"));
    headless.focus(toggle_id);
    headless.press_key(egui::Key::Space);
    assert!(output_text(&headless.render()).contains("Show diagnostics"));

    headless.click(made_app::theme::wordmark_id());
    headless.render();
    headless.click(made_app::theme::wordmark_id());
    let text = output_text(&headless.render());
    assert!(text.contains("Show diagnostics"));
    assert!(!text.contains("Copy diagnostics"));
}

#[test]
fn header_places_tabs_left_and_wordmark_before_icons() {
    if isolated("header_places_tabs_left_and_wordmark_before_icons") {
        return;
    }
    for (width, height, gap, top_height, tab_height) in [
        (1280.0, 800.0, 24.0, 26.0, 26.0),
        (720.0, 480.0, 18.0, 24.0, 24.0),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let alpha = fixture_workspace(temp.path(), "alpha", "a.txt");
        let beta = fixture_workspace(temp.path(), "beta", "b.txt");
        let mut model =
            AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
        let alpha_id = open_workspace(&mut model, &alpha);
        let beta_id = open_workspace(&mut model, &beta);
        let mut headless = Headless::new(model, width, height);
        headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0
        });
        wait_explorer_ready(&mut headless, alpha_id);
        wait_explorer_ready(&mut headless, beta_id);
        let output = headless.render();
        let layout = made_app::theme::Layout::for_window(width, height);

        let wordmark = headless.response(made_app::theme::wordmark_id()).rect;
        let first_tab = headless.response(workspace_tab_id(alpha_id)).rect;
        let last_tab = headless.response(workspace_tab_id(beta_id)).rect;
        let plus = headless.response(top_action_id("open-folder")).rect;
        assert!(
            headless
                .ctx
                .read_response(top_action_id("ssh-servers"))
                .is_none(),
            "{width}px: no Servidores SSH header action"
        );
        let explorer = headless
            .response(top_workspace_action_id(beta_id, "explorer"))
            .rect;
        // Tabs start at the gutter, or past the traffic lights on macOS.
        let content_left = headless.model.chrome_layout(&headless.ctx).strip_left();
        let content_right = headless
            .model
            .chrome_layout(&headless.ctx)
            .icon_group_right();

        assert!(
            headless
                .ctx
                .read_response(top_action_id("diagnostics"))
                .is_none(),
            "{width}px: the header must not render a Diagnostics icon"
        );
        assert!(
            wordmark.width() >= 24.0 && wordmark.height() >= 24.0,
            "{width}px: the wordmark trigger target must be at least 24x24: {wordmark:?}"
        );

        assert_eq!(layout.top_height, top_height);
        assert_eq!(layout.tab_height, tab_height);
        assert!(
            (first_tab.left() - content_left).abs() < 0.75,
            "{width}px: the first tab must start at the card left edge: {first_tab:?} vs {content_left}"
        );
        assert!(
            (first_tab.height() - tab_height).abs() < 0.5,
            "{width}px: tab height must be {tab_height}: {first_tab:?}"
        );
        assert!(
            (first_tab.top() - layout.header_top()).abs() < 0.5,
            "{width}px: the strip must be centered in the header band: {first_tab:?}"
        );
        assert!(
            (explorer.right() - content_right).abs() < 0.75,
            "{width}px: the last icon target must end at the card right edge: explorer {explorer:?}, content right {content_right}"
        );
        assert!(
            explorer.right() <= width,
            "{width}px: the last icon target must remain inside the window: {explorer:?}"
        );
        let explorer_glyph = rect_shapes(&output)
            .into_iter()
            .find(|shape| {
                (shape.rect.width() - 14.0).abs() < 1.0
                    && (shape.rect.height() - 11.0).abs() < 1.0
                    && shape.rect.top() < layout.gap + layout.top_height
            })
            .map(|shape| shape.rect)
            .expect("Explorer panel glyph");
        let left_padding = explorer_glyph.left() - explorer.left();
        let right_padding = explorer.right() - explorer_glyph.right();
        // Every header object shares the strip's vertical center, the
        // wordmark by its cap-height ink rather than its galley line box.
        let strip_center = layout.header_top() + layout.top_height / 2.0;
        let wordmark_ink = output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.job.text == made_app::theme::WORDMARK => {
                    Some(
                        made_app::theme::wordmark_ink_rect(&text.galley)
                            .translate(text.pos.to_vec2()),
                    )
                }
                _ => None,
            })
            .expect("wordmark text");
        for (name, rect) in [
            ("first tab", first_tab),
            ("last tab", last_tab),
            ("plus", plus),
            ("wordmark target", wordmark),
            ("wordmark ink", wordmark_ink),
            ("explorer", explorer),
            ("explorer glyph", explorer_glyph),
        ] {
            assert!(
                (rect.center().y - strip_center).abs() <= 0.5,
                "{width}px: {name} {rect:?} must share the strip center {strip_center}"
            );
        }
        assert!(
            (left_padding - right_padding).abs() < 0.75,
            "{width}px: the last glyph must be centered in its target: glyph {explorer_glyph:?}, target {explorer:?}, padding {left_padding}/{right_padding}"
        );
        assert!(
            (explorer_glyph.center().x - explorer.center().x).abs() < 0.75,
            "{width}px: the last glyph center must match the target center: glyph {explorer_glyph:?}, target {explorer:?}"
        );
        assert!(
            explorer_glyph.right() < content_right - 0.5,
            "{width}px: the centered glyph must sit inside the card right edge: {explorer_glyph:?} vs {content_right}"
        );
        assert!(
            explorer.contains_rect(explorer_glyph),
            "{width}px: the glyph must stay inside its hit target: glyph {explorer_glyph:?}, target {explorer:?}"
        );
        let is_explorer_fill = |rect: &egui::Rect| {
            (rect.width() - tab_height).abs() < 0.75
                && (rect.height() - tab_height).abs() < 0.75
                && rect.intersects(explorer)
        };
        let explorer_fill = rects_with_fill(&output, made_app::theme::BG_SELECTED)
            .into_iter()
            .find(is_explorer_fill)
            .expect("selected Explorer fill");
        assert!(
            (explorer_fill.right() - content_right).abs() < 0.75,
            "{width}px: the selected Explorer fill must end at the card right edge: {explorer_fill:?}"
        );
        assert!(
            plus.left() >= last_tab.right() - 0.5 && plus.left() - last_tab.right() <= 8.0,
            "{width}px: Open workspace plus must sit immediately after the last tab: tab {last_tab:?}, plus {plus:?}"
        );
        assert!(
            wordmark.left() - plus.right() >= gap - 0.75,
            "{width}px: tab strip must leave a {gap}px gap before the wordmark: plus {plus:?}, wordmark {wordmark:?}"
        );
        assert!(
            (explorer.left() - wordmark.right() - gap).abs() < 0.75,
            "{width}px: wordmark-to-first-icon gap must be {gap}px: wordmark {wordmark:?}, explorer {explorer:?}"
        );
        assert!(
            explorer.right() > wordmark.right(),
            "{width}px: Explorer toggle must be rightmost: wordmark {wordmark:?}, explorer {explorer:?}"
        );
        assert!(
            plus.width() >= 24.0 && plus.height() >= 24.0,
            "{width}px: Open workspace target below 24px: {plus:?}"
        );
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
        for (name, rect) in [
            ("wordmark", wordmark),
            ("plus", plus),
            ("explorer", explorer),
            (
                "active tab",
                headless.response(workspace_tab_id(beta_id)).rect,
            ),
        ] {
            assert!(
                screen.contains_rect(rect),
                "{width}px: {name} is clipped: {rect:?}"
            );
        }
        assert!(
            !rects_with_fill(&output, made_app::theme::BG_TAB_SELECTED)
                .iter()
                .any(|rect| rect.intersects(wordmark))
                && !rects_with_fill(&output, made_app::theme::BG_TAB_HOVER)
                    .iter()
                    .any(|rect| rect.intersects(wordmark)),
            "{width}px: the wordmark must not paint a tab fill"
        );
        let icon_cluster_left = explorer.left();
        assert!(
            wordmark.right() < icon_cluster_left,
            "{width}px: wordmark must sit before the icon group"
        );
        let card = largest_rect(&output, made_app::theme::BG_CARD_GLASS).expect("explorer card");
        let panel_bottom = layout.content_top();
        assert!(
            (card.top() - panel_bottom).abs() < 1.0,
            "{width}px: compact header must move card top to {panel_bottom}px: {card:?}"
        );
        assert!(
            (card.top() - first_tab.bottom() - layout.header_top()).abs() < 1.0,
            "{width}px: the space below the strip must equal the space above it"
        );

        let wordmark_hover = headless.hover_until_text(made_app::theme::wordmark_id(), "About");
        assert!(
            output_text(&wordmark_hover).contains("About"),
            "{width}px: wordmark About tooltip missing"
        );
        for (name, fill) in [
            ("BG_HOVER", made_app::theme::BG_HOVER),
            ("BG_SELECTED", made_app::theme::BG_SELECTED),
            ("BG_TAB_HOVER", made_app::theme::BG_TAB_HOVER),
            ("BG_TAB_SELECTED", made_app::theme::BG_TAB_SELECTED),
        ] {
            assert!(
                !rects_with_fill(&wordmark_hover, fill)
                    .iter()
                    .any(|rect| rect.intersects(wordmark)),
                "{width}px: hovering the wordmark must not paint a {name} fill"
            );
        }
        headless.focus(made_app::theme::wordmark_id());
        let focused = headless.render();
        assert!(
            has_stroke_color(&focused, made_app::theme::FOCUS),
            "{width}px: focused wordmark trigger must paint a visible focus ring"
        );

        // The selected Explorer keeps BG_SELECTED on hover; hide it to exercise
        // the unselected BG_HOVER fill on the same flush target.
        let explorer_id = top_workspace_action_id(beta_id, "explorer");
        headless.click(explorer_id);
        headless.render();
        let hover_output = headless.hover(explorer_id);
        let hover_fill = rects_with_fill(&hover_output, made_app::theme::BG_HOVER)
            .into_iter()
            .find(is_explorer_fill)
            .expect("hovered Explorer fill");
        assert!(
            (hover_fill.right() - content_right).abs() < 0.75,
            "{width}px: the hovered Explorer fill must end at the card right edge: {hover_fill:?}"
        );

        headless.pump_until(|model| {
            model
                .workspace(beta_id)
                .and_then(Workbench::terminal)
                .is_some_and(made_app::TerminalPane::is_running)
        });
        let terminal_pid = headless
            .model
            .workspace(beta_id)
            .and_then(Workbench::terminal)
            .and_then(made_app::TerminalPane::pid);
        headless.focus(top_action_id("open-folder"));
        headless.press_key(egui::Key::Enter);
        headless.render();
        assert!(
            headless.model.is_picker(),
            "{width}px: + must open the Open workspace screen directly"
        );
        let terminal = headless
            .model
            .workspace(beta_id)
            .and_then(Workbench::terminal);
        assert!(
            terminal.is_some_and(made_app::TerminalPane::is_running),
            "{width}px: opening the picker must leave the local terminal running (pid {terminal_pid:?}, status {})",
            terminal
                .map(made_app::TerminalPane::shell_status_label)
                .unwrap_or_else(|| "absent".to_owned())
        );
    }
}

#[test]
fn header_overflow_precedes_plus_and_both_stay_reachable() {
    if isolated("header_overflow_precedes_plus_and_both_stay_reachable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let mut ids = Vec::new();
    for index in 0..4 {
        let root = fixture_workspace(
            temp.path(),
            &format!("workspace-with-a-long-name-{index}"),
            "main.rs",
        );
        ids.push(open_workspace(&mut model, &root));
    }
    let mut headless = Headless::new(model, 720.0, 480.0);
    for id in &ids {
        wait_explorer_ready(&mut headless, *id);
    }
    headless.render();

    let plus = headless.response(top_action_id("open-folder")).rect;
    let overflow = headless.response(top_action_id("workspace-overflow")).rect;
    let wordmark = headless.response(made_app::theme::wordmark_id()).rect;
    let explorer = headless
        .response(top_workspace_action_id(
            headless.model.active_workspace_id().unwrap(),
            "explorer",
        ))
        .rect;
    let gap = made_app::theme::wordmark_gap(true);
    let active = headless
        .model
        .active_workspace_id()
        .expect("active workspace");
    assert!(
        headless
            .ctx
            .read_response(workspace_tab_id(active))
            .is_some(),
        "the active workspace tab must remain visible under overflow"
    );
    assert!(
        tab_rect(&headless, active).right() <= overflow.left() + 0.5
            && overflow.right() <= plus.left() + 0.5,
        "the overflow trigger sits between the tabs and the plus: plus {plus:?}, overflow {overflow:?}"
    );
    assert!(
        plus.right() <= wordmark.left() - gap + 0.75,
        "the plus must leave the wordmark breathing gap: plus {plus:?}, wordmark {wordmark:?}, gap {gap}"
    );
    let first_visible = ids
        .iter()
        .filter_map(|id| {
            headless
                .ctx
                .read_response(workspace_tab_id(*id))
                .map(|response| response.rect)
        })
        .min_by(|left, right| left.left().total_cmp(&right.left()))
        .expect("visible tab");
    let content_left = headless.model.chrome_layout(&headless.ctx).strip_left();
    assert!(
        (first_visible.left() - content_left).abs() < 0.75,
        "first visible tab must start at the header content left: {first_visible:?}"
    );
    let visible_tabs: Vec<egui::Rect> = ids
        .iter()
        .filter_map(|id| {
            headless
                .ctx
                .read_response(workspace_tab_id(*id))
                .map(|response| response.rect)
        })
        .collect();
    assert!(!visible_tabs.is_empty());
    assert!(
        visible_tabs
            .iter()
            .all(|tab| tab.right() <= plus.left() + 0.5),
        "no visible tab may overlap the plus: tabs {visible_tabs:?}, plus {plus:?}"
    );
    let compact = made_app::theme::Layout::for_window(720.0, 480.0);
    let strip_center = compact.header_top() + compact.top_height / 2.0;
    for (name, rect) in [
        ("plus", plus),
        ("overflow", overflow),
        ("explorer", explorer),
    ] {
        assert!(
            rect.width() >= 24.0 && rect.height() >= 24.0,
            "{name} target below 24px or clipped: {rect:?}"
        );
        assert!(
            (rect.center().y - strip_center).abs() <= 0.5,
            "{name} {rect:?} must share the strip center {strip_center}"
        );
    }
    for (name, rect) in [
        ("plus", plus),
        ("overflow", overflow),
        ("explorer", explorer),
        ("wordmark", wordmark),
    ] {
        assert!(
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 480.0))
                .contains_rect(rect),
            "{name} must remain inside the compact window: {rect:?}"
        );
    }
}

#[test]
fn workspace_tab_close_is_hidden_until_hover_or_focus_without_layout_growth() {
    if isolated("workspace_tab_close_is_hidden_until_hover_or_focus_without_layout_growth") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let alpha = fixture_workspace(temp.path(), "alpha", "a.txt");
    let beta = fixture_workspace(temp.path(), "beta", "b.txt");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let alpha_id = open_workspace(&mut model, &alpha);
    let beta_id = open_workspace(&mut model, &beta);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, alpha_id);
    wait_explorer_ready(&mut headless, beta_id);

    let alpha_tab_id = workspace_tab_id(alpha_id);
    let beta_tab_id = workspace_tab_id(beta_id);
    let alpha_close_id = workspace_tab_close_id(alpha_id);
    let beta_close_id = workspace_tab_close_id(beta_id);
    let rest = headless.render();
    assert!(
        text_rects(&rest, "×", 55.0).is_empty(),
        "the close glyph must be absent at rest for idle and selected tabs"
    );
    let alpha_tab = headless.response(alpha_tab_id).rect;
    let beta_tab = headless.response(beta_tab_id).rect;
    let alpha_close = headless.response(alpha_close_id).rect;
    let beta_close = headless.response(beta_close_id).rect;
    for (name, rect) in [("idle close", alpha_close), ("selected close", beta_close)] {
        assert!(
            rect.width() >= 24.0 && rect.height() >= 24.0,
            "{name} target must remain at least 24×24 while hidden: {rect:?}"
        );
    }
    let alpha_label = text_rects(&rest, "alpha", 55.0)
        .into_iter()
        .find(|rect| alpha_tab.contains_rect(*rect))
        .expect("idle tab label");

    headless.hover(alpha_tab_id);
    headless.advance(0.2);
    let hovered_tab = headless.render();
    let hovered_glyphs = text_rects(&hovered_tab, "×", 55.0);
    assert_eq!(hovered_glyphs.len(), 1, "tab hover must reveal one X");
    assert!(
        alpha_close.contains_rect(hovered_glyphs[0]),
        "the revealed X must stay in the idle tab close target"
    );
    assert!(
        text_font_sizes(&hovered_tab, "×", 55.0)
            .iter()
            .all(|size| (size - made_app::theme::CLOSE_GLYPH_SIZE).abs() < 0.1),
        "the revealed X must use the fixed close glyph size"
    );
    assert!(
        !text_colors(&hovered_tab, "×", 55.0).contains(&made_app::theme::ERROR),
        "tab hover alone must not paint the close glyph red"
    );
    assert_eq!(headless.response(alpha_tab_id).rect, alpha_tab);
    let hovered_label = text_rects(&hovered_tab, "alpha", 55.0)
        .into_iter()
        .find(|rect| alpha_tab.contains_rect(*rect))
        .expect("hovered tab label");
    assert_eq!(
        hovered_label, alpha_label,
        "showing the X must not move or resize the label"
    );

    headless.hover(alpha_close_id);
    headless.advance(0.2);
    let hovered_close = headless.render();
    let close_glyphs = text_rects(&hovered_close, "×", 55.0);
    assert_eq!(close_glyphs.len(), 1, "close hover must keep one X visible");
    assert!(
        alpha_close.contains_rect(close_glyphs[0]),
        "close hover must keep the X in its target"
    );
    assert!(
        text_font_sizes(&hovered_close, "×", 55.0)
            .iter()
            .all(|size| (size - made_app::theme::CLOSE_GLYPH_SIZE).abs() < 0.1),
        "close hover must not scale the glyph"
    );
    assert!(
        text_colors(&hovered_close, "×", 55.0).contains(&made_app::theme::ERROR),
        "direct close hover must paint ERROR"
    );
    assert!(
        !rects_with_fill(&hovered_close, made_app::theme::BG_HOVER)
            .iter()
            .any(|rect| rect.intersects(alpha_close)),
        "direct close hover must not paint an X background"
    );

    headless.render_events(vec![egui::Event::PointerMoved(egui::pos2(
        4.0,
        headless.height - 4.0,
    ))]);
    headless.focus(alpha_tab_id);
    headless.advance(0.2);
    let focused_tab = headless.render();
    assert_eq!(
        text_rects(&focused_tab, "×", 55.0).len(),
        1,
        "tab focus must reveal the X"
    );
    assert!(
        text_font_sizes(&focused_tab, "×", 55.0)
            .iter()
            .all(|size| (size - made_app::theme::CLOSE_GLYPH_SIZE).abs() < 0.1),
        "focused tab X must keep the fixed size"
    );
    assert!(
        !focus_ring_rects(&focused_tab, alpha_tab).is_empty(),
        "focused tab must keep its focus ring"
    );

    headless.focus(alpha_close_id);
    let focused_close = headless.render();
    assert_eq!(
        text_rects(&focused_close, "×", 55.0).len(),
        1,
        "close focus must keep the X visible"
    );
    assert!(
        text_font_sizes(&focused_close, "×", 55.0)
            .iter()
            .all(|size| (size - made_app::theme::CLOSE_GLYPH_SIZE).abs() < 0.1),
        "focused close X must keep the fixed size"
    );
    assert!(
        !focus_ring_rects(&focused_close, alpha_close).is_empty(),
        "focused close must paint its inside focus ring"
    );
    assert_eq!(headless.response(alpha_tab_id).rect, alpha_tab);
    assert_eq!(headless.response(beta_tab_id).rect, beta_tab);

    headless.press_key(egui::Key::Enter);
    headless.render();
    assert!(
        headless.model.workspace(alpha_id).is_none(),
        "Enter on the focused close must close the workspace"
    );
}

#[test]
fn workspace_strip_creates_switches_and_closes_tabs_to_picker() {
    if isolated("workspace_strip_creates_switches_and_closes_tabs_to_picker") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let alpha = fixture_workspace(temp.path(), "alpha", "a.txt");
    let beta = fixture_workspace(temp.path(), "beta", "b.txt");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let alpha_id = open_workspace(&mut model, &alpha);
    let beta_id = open_workspace(&mut model, &beta);
    let mut headless = Headless::new(model, 1100.0, 700.0);
    wait_explorer_ready(&mut headless, alpha_id);
    wait_explorer_ready(&mut headless, beta_id);
    assert_eq!(headless.model.active_workspace_id(), Some(beta_id));

    headless.click(workspace_tab_id(alpha_id));
    assert_eq!(headless.model.active_workspace_id(), Some(alpha_id));

    headless.click(workspace_tab_close_id(beta_id));
    assert!(headless.model.workspace(beta_id).is_none());
    assert_eq!(headless.model.active_workspace_id(), Some(alpha_id));

    headless.click(top_action_id("open-folder"));
    assert!(headless.model.is_picker());
    assert_eq!(headless.model.workspace_count(), 1);
    let picker_text = output_text(&headless.render());
    assert!(picker_text.contains("Open workspace"));

    assert!(headless.model.cancel_picker());
    assert_eq!(headless.model.active_workspace_id(), Some(alpha_id));
    headless.render();
    headless.click(workspace_tab_close_id(alpha_id));
    assert!(headless.model.is_picker());
    assert_eq!(headless.model.workspace_count(), 0);
    assert!(headless.model.workbench().is_none());
    let final_text = output_text(&headless.render());
    assert!(final_text.contains("Open workspace"));
}

#[cfg(unix)]
#[test]
fn background_tui_detection_adopts_the_isolated_opencode() {
    if isolated("background_tui_detection_adopts_the_isolated_opencode") {
        return;
    }
    // The isolated PATH still contains the real grok after the fake bin. A
    // no-op grok there keeps plugin install from running the user's binary.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin = std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
            .next()
            .expect("isolated bin");
        let codex = bin.join("codex");
        std::fs::write(&codex, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        let grok = bin.join("grok");
        std::fs::write(&grok, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&grok, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tui_detection(),
    );
    assert!(
        model.compatible_tuis().is_empty(),
        "detection must not block construction"
    );
    let mut headless = Headless::new(model, 1100.0, 700.0);
    headless.pump_until(|model| model.compatible_tuis().contains(&OPENCODE));
    let detected = headless.model.compatible_tuis();
    assert!(
        detected == [OPENCODE] || detected == [CODEX, GROK, OPENCODE],
        "the background worker must adopt catalog order from the isolated PATH: {detected:?}"
    );
}

#[test]
fn ssh_header_registration_and_remote_tab_keep_local_work() {
    if isolated("ssh_header_registration_and_remote_tab_keep_local_work") {
        return;
    }
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{
        DirectoryEntry, EntryKind, Identity, Operation, RemotePath, TabCapability, WireEnvelope,
    };

    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "local-stays", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let local_id = open_workspace(&mut model, &root);
    let id = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "Development".into(),
            host: "server-a".into(),
            user: None,
            port: Some(22),
            key_file: Some("/keys/reference-only".into()),
            initial_directory: None,
        })
        .expect("server metadata saves without credentials");
    let registry_path = {
        use made_platform::Platform;
        made_platform::host_platform()
            .app_paths()
            .expect("isolated app paths")
            .data_dir
            .join("ssh-servers.json")
    };
    let encoded = std::fs::read_to_string(&registry_path).expect("registry file");
    for forbidden in ["password", "token", "private_key", "prompt"] {
        assert!(!encoded.contains(forbidden), "{encoded}");
    }
    assert!(encoded.contains("server-a"));

    let mut workspace = RemoteWorkspace::new(
        Identity {
            authority: id,
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        },
        RemotePath::new(b"/project".to_vec()).unwrap(),
    )
    .unwrap();
    let list_path = RemotePath::new(b"/project".to_vec()).unwrap();
    let request = workspace
        .request(
            Operation::List {
                path: list_path.clone(),
            },
            None,
        )
        .unwrap();
    workspace
        .accept(WireEnvelope::new(
            request.identity.clone(),
            request.request_id,
            Operation::Listed {
                path: list_path,
                entries: vec![DirectoryEntry {
                    path: RemotePath::new(b"/project/readme.txt".to_vec()).unwrap(),
                    kind: EntryKind::File,
                }],
                truncated: false,
                done: true,
            },
        ))
        .unwrap();
    model
        .attach_remote_model(id, workspace, false)
        .expect("remote model attaches without a host shell");
    let remote_id = model.active_workspace_id().unwrap();
    assert_ne!(remote_id, local_id);
    assert!(model.workspace(local_id).is_some());
    assert!(model.workspace(remote_id).unwrap().is_remote());
    assert!(model
        .workspace(remote_id)
        .unwrap()
        .terminal_target()
        .is_remote());

    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    headless.advance(0.3);
    let output = headless.render();
    let text = output_text(&output);
    assert!(text.contains("EXPLORER"), "{text}");
    assert!(!text.contains("SSH connected"), "{text}");
    assert!(!text.contains("integration unknown"), "{text}");
    assert!(text.contains("readme.txt"), "{text}");
    assert!(
        headless
            .ctx
            .read_response(top_action_id("ssh-servers"))
            .is_none(),
        "no Servidores SSH header action"
    );
    headless.click(top_action_id("open-folder"));
    assert!(
        headless.model.is_picker(),
        "+ opens the Open workspace screen"
    );
    let screen = output_text(&headless.render());
    assert!(screen.contains("Development"), "{screen}");
    assert!(screen.contains("server-a:22"), "{screen}");
    assert_eq!(
        headless.model.open_workspace().unwrap().selected_host(),
        made_app::open_workspace::HostId::Ssh(id),
        "the screen opens on the active tab's host"
    );
    let buttons = headless.model.open_workspace().unwrap().launch_buttons();
    assert_eq!(
        buttons
            .iter()
            .map(|button| button.kind.label())
            .collect::<Vec<_>>(),
        vec!["Terminal"],
        "OpenCode SSH must wait for this server's detection"
    );
    assert!(buttons.iter().all(|button| !button.enabled));
    assert!(headless.model.workspace(local_id).is_some());
    assert!(headless.model.workspace(remote_id).is_some());
}

#[test]
fn remote_opencode_tab_shows_local_label_icon_and_session_dots() {
    if isolated("remote_opencode_tab_shows_local_label_icon_and_session_dots") {
        return;
    }
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::ServerMetadata;
    use made_bridge::state::SessionSnapshot;
    use made_remote::protocol::{Identity, Operation, RemotePath, TabCapability, WireEnvelope};

    let name = "remote-opencode-parity";
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let authority = model
        .add_ssh_metadata(ServerMetadata {
            display_name: name.into(),
            host: name.into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("server metadata saves");
    model
        .attach_remote_model(
            authority,
            RemoteWorkspace::new(
                Identity {
                    authority,
                    tab: TabCapability::random().unwrap(),
                    epoch: 1,
                    generation: 1,
                },
                RemotePath::new(b"/project".to_vec()).unwrap(),
            )
            .unwrap(),
            false,
        )
        .expect("remote model attaches");
    let remote_id = model.active_workspace_id().unwrap();
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    headless.render();
    let initial_output = headless.render();
    let initial_tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&initial_output, "project", 55.0)
            .iter()
            .any(|rect| initial_tab.contains_rect(*rect)),
        "a remote shell tab without OpenCode is named after its remote cwd"
    );
    let summary = made_app::ui::workspace_tab_summaries(&headless.model)
        .into_iter()
        .find(|tab| tab.id == remote_id)
        .unwrap();
    assert_eq!(summary.label, "project");
    assert_eq!(
        summary.tooltip, "project\n/project\nSSH: remote-opencode-parity (remote-opencode-parity)",
        "an SSH shell tab's tooltip has the full remote path and the host"
    );
    assert!(
        tab_session_dots(&initial_output, initial_tab).is_empty(),
        "a remote shell tab without OpenCode paints no session dots"
    );

    // The real current-attach snapshot path: an unsolicited session snapshot
    // riding the attach request id connects the owning remote integration and
    // populates that tab's remote session map.
    let snapshot: SessionSnapshot = serde_json::from_value(json!({
        "revision": 1,
        "activeSessionID": "busy-1",
        "tabsEnabled": true,
        "sessions": [
            {
                "sessionID": "busy-1",
                "title": "Busy",
                "active": true,
                "busy": true,
                "directory": "/project"
            },
            {
                "sessionID": "atten-1",
                "title": "Attention",
                "active": false,
                "attention": true,
                "directory": "/project"
            },
            {
                "sessionID": "idle-1",
                "title": "Idle",
                "active": false,
                "directory": "/project"
            }
        ]
    }))
    .unwrap();
    {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let identity = remote.identity().clone();
        remote
            .accept_session_event(WireEnvelope::new(
                identity,
                1,
                Operation::SessionSnapshot { snapshot },
            ))
            .expect("the current-attach session snapshot applies");
    }
    headless.pump_until(|model| {
        model
            .workspace(remote_id)
            .unwrap()
            .session_map()
            .rows()
            .len()
            == 3
    });
    // The extra pass settles the tab geometry after the branding switch.
    headless.render();

    let output = headless.render_events_at(Vec::new(), headless.last_time + 0.5);
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "Busy", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "a connected remote OpenCode tab is labeled with its active session title"
    );
    assert!(
        text_rects(&output, "project", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "the server name must not be the tab label while the integration is connected"
    );
    let opencode_icon = icon_named("opencode.svg");
    let icon_image = painted_images(&output)
        .into_iter()
        .find(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && tab.contains_rect(image.rect)
        })
        .expect("a connected remote OpenCode tab must paint opencode.svg in its tab");
    assert_eq!(
        icon_image.texture,
        icon_texture(&headless.ctx, opencode_icon),
        "the tab must reuse the vendored opencode.svg bytes"
    );
    assert_status_dot(
        &output,
        tab,
        made_app::theme::WARNING,
        "busy, attention and idle",
    );

    headless.hover(workspace_tab_id(remote_id));
    headless.advance(0.2);
    let hovered = output_text(&headless.render());
    assert!(
        hovered.contains("Needs attention") && !hovered.contains("Sessions:"),
        "the remote OpenCode tab tooltip must say its status: {hovered}"
    );
}

#[test]
fn remote_opencode_direct_launch_keeps_branding_until_exit_or_disconnect() {
    if isolated("remote_opencode_direct_launch_keeps_branding_until_exit_or_disconnect") {
        return;
    }
    use made_app::remote_workspace::{IntegrationState as RemoteIntegrationState, RemoteWorkspace};
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{Identity, RemotePath, TabCapability};

    let name = "remote-opencode-direct";
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let authority = model
        .add_ssh_metadata(ServerMetadata {
            display_name: name.into(),
            host: name.into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("server metadata saves");
    model
        .attach_remote_model(
            authority,
            RemoteWorkspace::new(
                Identity {
                    authority,
                    tab: TabCapability::random().unwrap(),
                    epoch: 1,
                    generation: 1,
                },
                RemotePath::new(b"/project".to_vec()).unwrap(),
            )
            .unwrap(),
            true,
        )
        .expect("remote model attaches");
    let remote_id = model.active_workspace_id().unwrap();
    assert_eq!(
        model.workspace(remote_id).unwrap().terminal_target(),
        TerminalTarget::RemoteOpenCode { authority },
        "the direct launch must own the OpenCode SSH target"
    );
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.render();

    // The directly launched remote OpenCode keeps the local OpenCode
    // presentation while its remote process is alive, even before the first
    // integration handshake.
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "OpenCode", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "a directly launched remote OpenCode tab keeps the OpenCode label before the first handshake"
    );
    let opencode_icon = icon_named("opencode.svg");
    let icon_image = painted_images(&output)
        .into_iter()
        .find(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && tab.contains_rect(image.rect)
        })
        .expect("the directly launched remote OpenCode tab must paint opencode.svg");
    assert_eq!(
        icon_image.texture,
        icon_texture(&headless.ctx, opencode_icon),
        "the tab must reuse the vendored opencode.svg bytes"
    );
    assert!(
        tab_session_dots(&output, tab).is_empty(),
        "no remote sessions are open yet, so no dots may paint"
    );

    // The remote OpenCode exits normally: the owning tab returns to the
    // server-name presentation and the shared session map stays empty.
    {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let identity = remote.identity().clone();
        remote
            .integration_changed(&identity, RemoteIntegrationState::Unavailable)
            .expect("the remote integration change applies");
    }
    headless.pump_until(|model| {
        model
            .workspace(remote_id)
            .unwrap()
            .session_map()
            .rows()
            .is_empty()
    });
    // The extra pass settles the tab geometry after the presentation reverts.
    headless.render();
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "project", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "the tab returns to the server-name presentation after the remote OpenCode exits"
    );
    assert!(
        text_rects(&output, "OpenCode", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "no OpenCode label may survive the remote exit"
    );
    assert!(
        tab_session_dots(&output, tab).is_empty(),
        "stale session dots must clear with the remote exit"
    );
    assert_eq!(
        headless
            .model
            .workspace(remote_id)
            .unwrap()
            .terminal_target(),
        TerminalTarget::RemoteOpenCode { authority },
        "the exit must not restart or replace the remote terminal target"
    );

    // A connected integration restores the presentation, and a transport
    // disconnect reverts it again without touching the tab.
    {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let identity = remote.identity().clone();
        remote
            .integration_changed(&identity, RemoteIntegrationState::Connected)
            .expect("the remote integration reconnect applies");
    }
    headless.render();
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "OpenCode", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "a connected remote integration restores the OpenCode presentation"
    );
    {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        workbench.remote_workspace_mut().unwrap().disconnect();
    }
    headless.render();
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "project", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "the tab returns to the server-name presentation after the transport disconnects"
    );
    assert!(
        tab_session_dots(&output, tab).is_empty(),
        "the disconnect must leave no session dots"
    );
}

#[test]
fn remote_grok_tab_shows_grok_build_branding_and_dots() {
    if isolated("remote_grok_tab_shows_grok_build_branding_and_dots") {
        return;
    }
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{
        GrokActivity, GrokSessionInfo, GrokSessionSnapshot, Identity, Operation, RemotePath,
        TabCapability, WireEnvelope,
    };

    let name = "remote-grok-parity";
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let authority = model
        .add_ssh_metadata(ServerMetadata {
            display_name: name.into(),
            host: name.into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("server metadata saves");
    // A remote shell tab where the user typed `grok` manually: the target is
    // the shell, so branding comes from owned sessions, not from a process.
    model
        .attach_remote_model(
            authority,
            RemoteWorkspace::new(
                Identity {
                    authority,
                    tab: TabCapability::random().unwrap(),
                    epoch: 1,
                    generation: 1,
                },
                RemotePath::new(b"/project".to_vec()).unwrap(),
            )
            .unwrap(),
            false,
        )
        .expect("remote model attaches");
    let remote_id = model.active_workspace_id().unwrap();
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    headless.render();

    let session = |id: &str, cwd: &str, opened_at: u64, activity: GrokActivity| GrokSessionInfo {
        session_id: id.to_owned(),
        cwd: Some(RemotePath::new(cwd.as_bytes().to_vec()).unwrap()),
        opened_at,
        activity,
    };
    let push = |headless: &mut Headless, snapshot: GrokSessionSnapshot| {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let identity = remote.identity().clone();
        remote
            .accept_grok_push(WireEnvelope::new(
                identity,
                1,
                Operation::GrokSnapshot { snapshot },
            ))
            .expect("the current-attach Grok snapshot applies");
    };

    // A living sessionless grok process does not brand a shell tab: only the
    // tab's own managed grok process earns the label before any session.
    push(
        &mut headless,
        GrokSessionSnapshot {
            revision: 1,
            running: false,
            hooks_ready: false,
            sessions: vec![],
        },
    );
    headless.render();
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "project", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "a remote shell tab stays on the server name until a Grok session opens"
    );
    assert!(
        tab_session_dots(&output, tab).is_empty(),
        "a remote shell tab paints no Grok dots before a session"
    );

    // One owned session is enough: the tab is branded Grok Build with the
    // official mark and the local dot treatment.
    push(
        &mut headless,
        GrokSessionSnapshot {
            revision: 2,
            running: false,
            hooks_ready: false,
            sessions: vec![session("a", "/grok-a", 1, GrokActivity::Idle)],
        },
    );
    headless.render();
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "Grok Build", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "an owned remote Grok session must brand the shell tab Grok Build"
    );
    assert!(
        text_rects(&output, "project", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "the server name must not be the label while a Grok session is open"
    );
    let grok_image = painted_images(&output)
        .into_iter()
        .find(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && tab.contains_rect(image.rect)
        })
        .expect("a branded remote Grok tab must paint the official grok.svg mark");
    let grok_px = (output.pixels_per_point * grok_image.rect.size()).round();
    assert_eq!(
        grok_image.texture,
        embedded_svg_texture(
            &headless.ctx,
            "bytes://grok.svg",
            include_bytes!("../assets/grok.svg"),
            grok_px.x as u32,
            grok_px.y as u32,
        ),
        "the leading slot must use grok.svg"
    );
    headless.hover(workspace_tab_id(remote_id));
    headless.advance(0.2);
    let hovered = output_text(&headless.render());
    assert!(
        hovered.contains("Idle") && hovered.contains("/project"),
        "a branded Grok tab tooltip says its status and folder: {hovered}"
    );

    // Of owned sessions in three states the tab shows the most urgent.
    push(
        &mut headless,
        GrokSessionSnapshot {
            revision: 3,
            running: false,
            hooks_ready: false,
            sessions: vec![
                session("a", "/grok-a", 1, GrokActivity::Idle),
                session("b", "/grok-b", 2, GrokActivity::Working),
                session("c", "/grok-c", 3, GrokActivity::Attention),
            ],
        },
    );
    // Move the pointer off the tab so the close reveal fades and the dots
    // paint at full strength, as they do without a pointer over the tab.
    headless.render_events(vec![egui::Event::PointerMoved(egui::pos2(
        4.0,
        headless.height - 4.0,
    ))]);
    headless.advance(0.3);
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert_status_dot(
        &output,
        tab,
        made_app::theme::WARNING,
        "idle, working and attention",
    );
    headless.hover(workspace_tab_id(remote_id));
    headless.advance(0.2);
    let hovered = output_text(&headless.render());
    assert!(
        hovered.contains("Needs attention") && !hovered.contains("Sessions:"),
        "the remote Grok tab tooltip must say its status: {hovered}"
    );
    assert!(
        hovered.contains("/project"),
        "a Grok Build tab tooltip names the folder: {hovered}"
    );
}

#[test]
fn remote_grok_direct_launch_brands_before_a_session_and_exits() {
    if isolated("remote_grok_direct_launch_brands_before_a_session_and_exits") {
        return;
    }
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{
        GrokSessionSnapshot, Identity, Operation, RemotePath, TabCapability, WireEnvelope,
    };

    let name = "remote-grok-direct";
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let authority = model
        .add_ssh_metadata(ServerMetadata {
            display_name: name.into(),
            host: name.into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("server metadata saves");
    model
        .attach_remote_grok_model(
            authority,
            RemoteWorkspace::new(
                Identity {
                    authority,
                    tab: TabCapability::random().unwrap(),
                    epoch: 1,
                    generation: 1,
                },
                RemotePath::new(b"/project".to_vec()).unwrap(),
            )
            .unwrap(),
        )
        .expect("remote model attaches");
    let remote_id = model.active_workspace_id().unwrap();
    assert_eq!(
        model.workspace(remote_id).unwrap().terminal_target(),
        TerminalTarget::RemoteGrok { authority },
        "the direct launch must own the Grok SSH target"
    );
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    headless.render();

    let push = |headless: &mut Headless, snapshot: GrokSessionSnapshot| {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let identity = remote.identity().clone();
        remote
            .accept_grok_push(WireEnvelope::new(
                identity,
                1,
                Operation::GrokSnapshot { snapshot },
            ))
            .expect("the current-attach Grok snapshot applies");
    };

    // The tab's remote target is a living grok process: the label is
    // `Grok Build` with the official mark before any session exists.
    push(
        &mut headless,
        GrokSessionSnapshot {
            revision: 1,
            running: true,
            hooks_ready: false,
            sessions: vec![],
        },
    );
    headless.render();
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "Grok Build", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "a directly launched remote grok must be labeled Grok Build before any session"
    );
    assert!(
        text_rects(&output, "project", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "the server name must not be the label while the remote grok process runs"
    );
    let grok_image = painted_images(&output)
        .into_iter()
        .find(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && tab.contains_rect(image.rect)
        })
        .expect("a branded remote Grok tab must paint the official grok.svg mark");
    let grok_px = (output.pixels_per_point * grok_image.rect.size()).round();
    assert_eq!(
        grok_image.texture,
        embedded_svg_texture(
            &headless.ctx,
            "bytes://grok.svg",
            include_bytes!("../assets/grok.svg"),
            grok_px.x as u32,
            grok_px.y as u32,
        ),
        "the leading slot must use grok.svg"
    );
    assert!(
        tab_session_dots(&output, tab).is_empty(),
        "a sessionless Grok tab paints no dots"
    );
    headless.hover(workspace_tab_id(remote_id));
    headless.advance(0.2);
    let hovered = output_text(&headless.render());
    assert!(
        hovered.contains("/project") && !hovered.contains("Sessions:"),
        "a sessionless Grok Build tab names its folder: {hovered}"
    );

    // When the grok process is gone and no session remains, the tab returns
    // to the server-name label and terminal glyph.
    push(
        &mut headless,
        GrokSessionSnapshot {
            revision: 2,
            running: false,
            hooks_ready: false,
            sessions: vec![],
        },
    );
    headless.render();
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "project", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "an exited remote grok with no sessions restores the server-name label"
    );
    assert!(
        text_rects(&output, "Grok Build", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "the Grok Build label must drop when the process exits with no sessions"
    );
    assert!(
        !painted_images(&output).into_iter().any(|image| {
            (image.rect.width() - 16.0).abs() < 0.75 && tab.contains_rect(image.rect)
        }),
        "the official grok mark must drop when the process exits"
    );
    assert!(
        tab_session_dots(&output, tab).is_empty(),
        "an exited remote grok leaves no stale dots"
    );
}

#[test]
fn remote_grok_exit_disconnect_and_opencode_precedence() {
    if isolated("remote_grok_exit_disconnect_and_opencode_precedence") {
        return;
    }
    use made_app::remote_workspace::{IntegrationState as RemoteIntegrationState, RemoteWorkspace};
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{
        GrokActivity, GrokSessionInfo, GrokSessionSnapshot, Identity, Operation, RemotePath,
        TabCapability, WireEnvelope,
    };

    let name = "remote-grok-exit";
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let authority = model
        .add_ssh_metadata(ServerMetadata {
            display_name: name.into(),
            host: name.into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("server metadata saves");
    model
        .attach_remote_model(
            authority,
            RemoteWorkspace::new(
                Identity {
                    authority,
                    tab: TabCapability::random().unwrap(),
                    epoch: 1,
                    generation: 1,
                },
                RemotePath::new(b"/project".to_vec()).unwrap(),
            )
            .unwrap(),
            false,
        )
        .expect("remote model attaches");
    let remote_id = model.active_workspace_id().unwrap();
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    headless.render();

    let push = |headless: &mut Headless, snapshot: GrokSessionSnapshot| {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let identity = remote.identity().clone();
        remote
            .accept_grok_push(WireEnvelope::new(
                identity,
                1,
                Operation::GrokSnapshot { snapshot },
            ))
            .expect("the Grok snapshot applies");
    };
    let session = |id: &str, cwd: &str, opened_at: u64, activity: GrokActivity| GrokSessionInfo {
        session_id: id.to_owned(),
        cwd: Some(RemotePath::new(cwd.as_bytes().to_vec()).unwrap()),
        opened_at,
        activity,
    };
    let pointer_away = |headless: &mut Headless| {
        headless.render_events(vec![egui::Event::PointerMoved(egui::pos2(
            4.0,
            headless.height - 4.0,
        ))]);
        headless.advance(0.3);
    };

    push(
        &mut headless,
        GrokSessionSnapshot {
            revision: 1,
            running: false,
            hooks_ready: false,
            sessions: vec![session("a", "/grok-a", 1, GrokActivity::Working)],
        },
    );
    headless.render();
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "Grok Build", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "the fixture starts branded Grok Build with one open session"
    );

    // OpenCode keeps precedence: a connected remote integration owns the
    // label, icon and dots even while Grok sessions are open.
    {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let identity = remote.identity().clone();
        remote
            .integration_changed(&identity, RemoteIntegrationState::Connected)
            .expect("the remote integration connects");
    }
    headless.render();
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "OpenCode", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "a connected remote OpenCode integration owns the tab presentation"
    );
    assert!(
        text_rects(&output, "Grok Build", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "the Grok Build label must yield to the connected OpenCode integration"
    );
    push(
        &mut headless,
        GrokSessionSnapshot {
            revision: 2,
            running: true,
            hooks_ready: false,
            sessions: vec![session("a", "/grok-a", 1, GrokActivity::Working)],
        },
    );
    pointer_away(&mut headless);
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "OpenCode", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "OpenCode keeps the label even when Grok sessions exist"
    );
    let opencode_icon = icon_named("opencode.svg");
    let icon_image = painted_images(&output)
        .into_iter()
        .find(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && tab.contains_rect(image.rect)
        })
        .expect("the OpenCode tab must keep opencode.svg");
    assert_eq!(
        icon_image.texture,
        icon_texture(&headless.ctx, opencode_icon),
        "the tab must keep the vendored opencode.svg bytes"
    );
    assert!(
        tab_session_dots(&output, tab).is_empty(),
        "no OpenCode sessions are open, so Grok dots must not paint either"
    );

    // The integration becomes unavailable again: the owned Grok session
    // retakes the presentation above the shell fallback.
    {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let identity = remote.identity().clone();
        remote
            .integration_changed(&identity, RemoteIntegrationState::Unavailable)
            .expect("the remote integration becomes unavailable");
    }
    pointer_away(&mut headless);
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "Grok Build", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "the open Grok session retakes the presentation when OpenCode leaves"
    );
    assert_eq!(
        tab_session_dots(&output, tab).len(),
        1,
        "the owned Grok session paints its dot again"
    );

    // The grok process exits and no session remains: the tab returns to the
    // server-name label and terminal glyph, with no stale dots.
    push(
        &mut headless,
        GrokSessionSnapshot {
            revision: 3,
            running: false,
            hooks_ready: false,
            sessions: vec![],
        },
    );
    pointer_away(&mut headless);
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "project", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "an exited remote grok with no open sessions restores the server-name label"
    );
    assert!(
        text_rects(&output, "Grok Build", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "the Grok Build label must drop when grok exits with no sessions"
    );
    assert!(
        !painted_images(&output).into_iter().any(|image| {
            (image.rect.width() - 16.0).abs() < 0.75 && tab.contains_rect(image.rect)
        }),
        "the official grok mark must drop when grok exits"
    );
    assert!(
        tab_session_dots(&output, tab).is_empty(),
        "an exited remote grok leaves no stale dots"
    );

    // A previous-attachment snapshot with a stale identity is discarded and
    // must not restore activity after the exit.
    {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let mut stale = remote.identity().clone();
        stale.epoch = 9;
        assert!(
            remote
                .accept_grok_push(WireEnvelope::new(
                    stale,
                    1,
                    Operation::GrokSnapshot {
                        snapshot: GrokSessionSnapshot {
                            revision: 4,
                            running: true,
                            hooks_ready: false,
                            sessions: vec![session("a", "/grok-a", 1, GrokActivity::Working)],
                        },
                    },
                ))
                .is_err(),
            "a stale-epoch Grok snapshot must be discarded",
        );
    }
    pointer_away(&mut headless);
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        tab_session_dots(&output, tab).is_empty(),
        "stale-epoch Grok state must not repaint dots"
    );
    assert!(
        text_rects(&output, "project", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "discarded stale state keeps the remote cwd presentation"
    );

    // A transport disconnect clears Grok activity without touching the
    // terminal presentation.
    push(
        &mut headless,
        GrokSessionSnapshot {
            revision: 5,
            running: true,
            hooks_ready: false,
            sessions: vec![session("a", "/grok-a", 1, GrokActivity::Working)],
        },
    );
    headless.render();
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "Grok Build", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "the fixture is branded again before the transport disconnect"
    );
    {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        workbench.remote_workspace_mut().unwrap().disconnect();
    }
    pointer_away(&mut headless);
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(remote_id)).rect;
    assert!(
        text_rects(&output, "project", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "the disconnect restores the remote cwd presentation"
    );
    assert!(
        tab_session_dots(&output, tab).is_empty(),
        "the disconnect clears stale Grok dots"
    );
}

#[test]
fn remote_open_prompt_refuses_changed_key_without_a_secret_field() {
    if isolated("remote_open_prompt_refuses_changed_key_without_a_secret_field") {
        return;
    }
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{Identity, RemotePath, TabCapability};

    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "Changed".into(),
            host: "server-b".into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("metadata saves");
    let workspace = RemoteWorkspace::new(
        Identity {
            authority: id,
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        },
        RemotePath::new(b"/project".to_vec()).unwrap(),
    )
    .unwrap();
    model
        .attach_remote_model(id, workspace, false)
        .expect("remote model");
    let remote_id = model.active_workspace_id().unwrap();
    model
        .workspace_mut(remote_id)
        .unwrap()
        .present_open_failure(
            made_app::remote_session::SshFailureClass::ChangedHostKey,
            "the remote host key changed and was refused",
            Some("SHA256:must-not-appear"),
        );
    let mut headless = Headless::new(model, 1100.0, 700.0);
    headless.advance(0.2);
    let text = output_text(&headless.render());
    assert!(
        text.contains("the remote host key changed and was refused"),
        "changed key must use the static refusal: {text}"
    );
    assert!(
        !text.contains("SHA256:must-not-appear"),
        "a changed key must not show a fingerprint field: {text}"
    );
    assert!(
        !text.contains("Approve host"),
        "a changed key must not offer acceptance: {text}"
    );
    assert!(!text.contains("password"), "no secret field copy: {text}");
}

fn local_and_remote_headless(temp: &Path, name: &str) -> (Headless, WorkspaceId, WorkspaceId) {
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{Identity, RemotePath, TabCapability};

    assert_ssh_fixture_is_isolated("local_and_remote_headless");
    let root = fixture_workspace(temp, name, "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let local_id = open_workspace(&mut model, &root);
    let authority = model
        .add_ssh_metadata(ServerMetadata {
            display_name: name.into(),
            host: name.into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("metadata saves");
    let workspace = RemoteWorkspace::new(
        Identity {
            authority,
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        },
        RemotePath::new(b"/project".to_vec()).unwrap(),
    )
    .unwrap();
    model
        .attach_remote_model(authority, workspace, false)
        .expect("remote model attaches");
    let remote_id = model.active_workspace_id().unwrap();
    assert_ne!(remote_id, local_id);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, local_id);
    (headless, local_id, remote_id)
}

#[test]
fn ssh_prompt_answer_releases_hold_and_local_terminal_takes_each_frame_input() {
    if isolated("ssh_prompt_answer_releases_hold_and_local_terminal_takes_each_frame_input") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut headless, local_id, remote_id) = local_and_remote_headless(temp.path(), "ssh-hold");
    assert!(headless
        .model
        .workspace_mut(remote_id)
        .unwrap()
        .present_remote_prompt("user@server's password:"));
    let field = ssh_field_id("prompt");
    for _ in 0..2 {
        headless.render();
        assert_eq!(
            headless.ctx.memory(|memory| memory.focused()),
            Some(field),
            "a live SSH prompt must keep its secret field focused"
        );
    }

    // Leave the prompt live but hidden for one pass so the end-pass plugin has
    // to reject its previous-pass response, then answer and type immediately.
    headless.model.switch_workspace(local_id);
    headless.render();
    headless
        .model
        .workspace_mut(remote_id)
        .unwrap()
        .submit_remote_auth(true);
    assert_terminal_takes_each_frame_input(&mut headless, local_id);
}

#[test]
fn ssh_prompt_cancel_and_tab_close_clear_the_field_focus_hold() {
    if isolated("ssh_prompt_cancel_and_tab_close_clear_the_field_focus_hold") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut headless, local_id, remote_id) =
        local_and_remote_headless(temp.path(), "ssh-hold-close");
    let field = ssh_field_id("prompt");

    assert!(headless
        .model
        .workspace_mut(remote_id)
        .unwrap()
        .present_remote_prompt("user@server's password:"));
    for _ in 0..2 {
        headless.render();
    }
    assert_eq!(
        headless.ctx.memory(|memory| memory.focused()),
        Some(field),
        "a live SSH prompt must keep its secret field focused"
    );
    headless.model.switch_workspace(local_id);
    headless.render();
    headless
        .model
        .workspace_mut(remote_id)
        .unwrap()
        .submit_remote_auth(false);
    assert!(headless
        .model
        .workspace(remote_id)
        .unwrap()
        .remote_auth()
        .is_none());
    assert_terminal_takes_each_frame_input(&mut headless, local_id);

    headless.model.switch_workspace(remote_id);
    assert!(headless
        .model
        .workspace_mut(remote_id)
        .unwrap()
        .present_remote_prompt("user@server's password:"));
    for _ in 0..2 {
        headless.render();
    }
    assert_eq!(
        headless.ctx.memory(|memory| memory.focused()),
        Some(field),
        "the repainted prompt must hold its field again"
    );
    assert!(headless.model.close_workspace(remote_id));
    assert_terminal_takes_each_frame_input(&mut headless, local_id);
}

#[test]
fn ssh_prompt_hidden_passes_repaint_regains_focus_and_dismissal_is_stable() {
    if isolated("ssh_prompt_hidden_passes_repaint_regains_focus_and_dismissal_is_stable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut headless, local_id, remote_id) =
        local_and_remote_headless(temp.path(), "ssh-hold-repaint");
    let field = ssh_field_id("prompt");

    assert!(headless
        .model
        .workspace_mut(remote_id)
        .unwrap()
        .present_remote_prompt("user@server's password:"));
    for _ in 0..2 {
        headless.render();
    }
    assert_eq!(
        headless.ctx.memory(|memory| memory.focused()),
        Some(field),
        "a live SSH prompt must keep its secret field focused"
    );

    headless.click(workspace_tab_id(local_id));
    for _ in 0..3 {
        headless.render();
    }
    assert!(
        headless.ctx.read_response(field).is_none(),
        "the live prompt must stay unpainted for at least two completed passes"
    );

    headless.click(workspace_tab_id(remote_id));
    let mut regained = false;
    for _ in 0..4 {
        headless.render();
        if headless.ctx.memory(|memory| memory.focused()) == Some(field) {
            regained = true;
            break;
        }
    }
    assert!(
        regained,
        "a repainted live SSH prompt must regain its secret field focus without a click"
    );

    headless.model.switch_workspace(local_id);
    headless.render();
    headless
        .model
        .workspace_mut(remote_id)
        .unwrap()
        .submit_remote_auth(true);
    assert_terminal_takes_each_frame_input(&mut headless, local_id);
}

fn assert_terminal_takes_each_frame_input(headless: &mut Headless, id: WorkspaceId) {
    let alphabet = "abcdefghijklmnopqrstuvwxyz";
    let mut focus_per_frame = Vec::new();
    for character in alphabet.chars() {
        headless.render_events(vec![egui::Event::Text(character.to_string())]);
        focus_per_frame.push(
            headless
                .model
                .workspace(id)
                .unwrap()
                .terminal()
                .unwrap()
                .is_focused(),
        );
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let echoed = loop {
        headless.render();
        let painted = headless
            .model
            .workspace(id)
            .unwrap()
            .terminal()
            .unwrap()
            .painted_text();
        let flat: String = painted
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect();
        if flat.contains(alphabet) || Instant::now() >= deadline {
            break flat;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(
        echoed.contains(alphabet),
        "the terminal dropped typed characters (focus per frame: {focus_per_frame:?}): {echoed}"
    );
    assert!(
        focus_per_frame.iter().all(|focused| *focused),
        "the terminal must keep focus on every frame while typing: {focus_per_frame:?}"
    );
}

#[test]
fn remote_open_unknown_host_shows_failure_fingerprint_and_requires_approval() {
    if isolated("remote_open_unknown_host_shows_failure_fingerprint_and_requires_approval") {
        return;
    }
    use made_app::remote_session::SshFailureClass;
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{Identity, RemotePath, TabCapability};

    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "Unknown".into(),
            host: "server-c".into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("metadata saves");
    let workspace = RemoteWorkspace::new(
        Identity {
            authority: id,
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        },
        RemotePath::new(b"/project".to_vec()).unwrap(),
    )
    .unwrap();
    model
        .attach_remote_model(id, workspace, false)
        .expect("remote model");
    let remote_id = model.active_workspace_id().unwrap();
    model
        .workspace_mut(remote_id)
        .unwrap()
        .present_open_failure(
            SshFailureClass::UnknownHost,
            "the remote host key is not in the app trust file",
            Some("SHA256:abcDEF123"),
        );
    let mut headless = Headless::new(model, 1100.0, 700.0);
    headless.advance(0.2);
    let text = output_text(&headless.render());
    assert!(
        text.contains("the remote host key is not in the app trust file"),
        "unknown host must show the static detail: {text}"
    );
    assert!(
        text.contains("SHA256:abcDEF123"),
        "unknown host must show the failure fingerprint: {text}"
    );
    assert!(
        text.contains("Approve host"),
        "approval must be explicit: {text}"
    );
    assert!(!text.contains("password"), "no secret field: {text}");
}

#[test]
fn stage_error_does_not_spawn_the_companion() {
    if isolated("stage_error_does_not_spawn_the_companion") {
        return;
    }
    use made_app::remote_session::SshFailureClass;
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::{AttemptError, ServerMetadata};
    use made_remote::protocol::{Identity, RemotePath, TabCapability};

    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "Stage".into(),
            host: "server-d".into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("metadata saves");
    let workspace = RemoteWorkspace::new(
        Identity {
            authority: id,
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        },
        RemotePath::new(b"/project".to_vec()).unwrap(),
    )
    .unwrap();
    model
        .attach_remote_model(id, workspace, false)
        .expect("remote model");
    let remote_id = model.active_workspace_id().unwrap();
    model
        .workspace_mut(remote_id)
        .unwrap()
        .deliver_stage_result(Err(AttemptError {
            class: SshFailureClass::UnknownHost,
            detail: "the remote host key is not in the app trust file".to_owned(),
            fingerprint: Some("SHA256:stageOnly".to_owned()),
        }));
    let workbench = model.workspace(remote_id).unwrap();
    assert!(
        !workbench.companion_spawn_requested(),
        "a stage error must not start the companion"
    );
    assert!(workbench.remote_needs_host_approval());
    let mut headless = Headless::new(model, 1100.0, 700.0);
    headless.advance(0.2);
    let text = output_text(&headless.render());
    assert!(
        text.contains("Approve host"),
        "host approval must stay visible after a stage error: {text}"
    );
    assert!(text.contains("SHA256:stageOnly"), "{text}");
    assert!(
        !text.contains("Opening the authenticated session"),
        "stage failure must not continue into the companion: {text}"
    );

    headless
        .model
        .workspace_mut(remote_id)
        .unwrap()
        .deliver_stage_result(Err(AttemptError {
            class: SshFailureClass::ChangedHostKey,
            detail: "the remote host key changed and was refused".to_owned(),
            fingerprint: Some("SHA256:must-not-appear".to_owned()),
        }));
    let workbench = headless.model.workspace(remote_id).unwrap();
    assert!(!workbench.companion_spawn_requested());
    assert!(!workbench.remote_needs_host_approval());
    let text = output_text(&headless.render());
    assert!(
        text.contains("the remote host key changed and was refused"),
        "{text}"
    );
    assert!(!text.contains("Approve host"), "{text}");
    assert!(!text.contains("SHA256:must-not-appear"), "{text}");
}

#[test]
fn same_version_update_card_is_actionable_and_explorer_is_bounded() {
    if isolated("same_version_update_card_is_actionable_and_explorer_is_bounded") {
        return;
    }
    use made_app::remote_session::SshFailureClass;
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::{AttemptError, ServerMetadata};
    use made_remote::protocol::{Identity, RemotePath, TabCapability};

    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "Update".into(),
            host: "update-server".into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("metadata saves");
    let workspace = RemoteWorkspace::new(
        Identity {
            authority: id,
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        },
        RemotePath::new(b"/project".to_vec()).unwrap(),
    )
    .unwrap();
    model
        .attach_remote_model(id, workspace, false)
        .expect("remote model");
    let remote_id = model.active_workspace_id().unwrap();
    let workbench = model.workspace_mut(remote_id).unwrap();
    workbench.hold_remote_target("x86_64-unknown-linux-gnu");
    workbench.deliver_stage_result(Err(AttemptError {
        class: SshFailureClass::UpdateRequired,
        detail: "the installed companion must be updated with explicit approval".to_owned(),
        fingerprint: None,
    }));

    let mut headless = Headless::new(model, 1100.0, 700.0);
    headless.advance(0.2);
    let text = output_text(&headless.render());
    assert!(text.contains("Companion update"), "{text}");
    assert!(
        text.contains("the installed companion must be updated"),
        "the terminal card keeps the real reason: {text}"
    );
    assert!(text.contains("Update companion"), "{text}");
    assert!(
        text.contains(made_app::APP_VERSION),
        "the update card names the sanitized version: {text}"
    );
    assert!(
        text.contains("x86_64-unknown-linux-gnu"),
        "the update card names the sanitized target: {text}"
    );
    assert!(
        !text.contains("Approve companion"),
        "update approval is separate from initial staging consent: {text}"
    );
    assert!(
        !text.contains("Loading folder…"),
        "a pre-attach failure must not leave a perpetual loading explorer: {text}"
    );
    assert!(
        text.contains("Explorer unavailable"),
        "the explorer shows the bounded failure: {text}"
    );
    assert!(
        !text.contains("The explorer remains available"),
        "a failed pre-attach stage must not claim the explorer is usable: {text}"
    );
    assert!(
        !text.to_ascii_lowercase().contains("bump"),
        "no app-version bump advice is allowed: {text}"
    );
}

#[test]
fn an_open_file_is_a_tab_member_that_drags_out_and_closes_back() {
    if isolated("an_open_file_is_a_tab_member_that_drags_out_and_closes_back") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let alpha_root = fixture_workspace(temp.path(), "alpha", "a.txt");
    let beta_root = fixture_workspace(temp.path(), "beta", "b.txt");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let alpha = open_workspace(&mut model, &alpha_root);
    let beta = open_workspace(&mut model, &beta_root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, alpha);
    wait_explorer_ready(&mut headless, beta);

    // Opening a file makes it the focused member of alpha's tab.
    headless.click(workspace_tab_id(alpha));
    headless.render();
    let row = headless
        .model
        .workspace(alpha)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    headless.click(row);
    headless.render();
    headless.render();
    assert_eq!(
        headless.model.tab_slots()[0].focused(),
        TabMember::File(alpha),
        "the opened file is the focused tab member"
    );
    assert_eq!(
        headless.model.workspace(alpha).unwrap().left_surface(),
        LeftSurface::Preview
    );

    // The terminal is the companion member; activating it shows the terminal.
    headless.click(group_member_icon_id(alpha));
    assert_eq!(
        headless.model.workspace(alpha).unwrap().left_surface(),
        LeftSurface::Terminal
    );
    headless.render();

    // Reopening the file from the Explorer while its member exists focuses
    // the file member again: tab and surface agree.
    headless.click(row);
    headless.render();
    headless.render();
    assert_eq!(
        headless.model.workspace(alpha).unwrap().left_surface(),
        LeftSurface::Preview
    );
    assert_eq!(
        headless.model.tab_slots()[0].focused(),
        TabMember::File(alpha),
        "reopening from the Explorer focuses the existing file member"
    );
    headless.click(group_member_icon_id(alpha));
    assert_eq!(
        headless.model.workspace(alpha).unwrap().left_surface(),
        LeftSurface::Terminal
    );
    headless.render();

    // Dragging the file icon out of the tab extracts it into its own tab,
    // like any other member.
    let beta_rect = headless.response(workspace_tab_id(beta)).rect;
    let to = egui::pos2(beta_rect.right() + 12.0, beta_rect.center().y);
    headless.drag_to(tab_file_member_icon_id(alpha), to);
    headless.render();
    assert_eq!(
        headless.model.tab_slots()[2],
        Slot::Single(TabMember::File(alpha)),
        "the dragged file member becomes its own tab: {:?}",
        headless.model.tab_slots()
    );
    assert_eq!(slot_members(&headless.model), [[alpha], [beta], [alpha]]);

    // The extracted file tab presents the file; alpha's own tab the terminal.
    let file_tab = tab_slot_id(&headless.model.tab_slots()[2]);
    headless.click(file_tab);
    assert_eq!(headless.model.active_workspace_id(), Some(alpha));
    assert_eq!(
        headless.model.workspace(alpha).unwrap().left_surface(),
        LeftSurface::Preview
    );
    headless.click(workspace_tab_id(alpha));
    assert_eq!(
        headless.model.workspace(alpha).unwrap().left_surface(),
        LeftSurface::Terminal
    );

    // Closing the file removes only its member and its tab.
    headless.model.workspace_mut(alpha).unwrap().close_preview();
    headless.render();
    assert_eq!(slot_members(&headless.model), [[alpha], [beta]]);
}

#[test]
fn file_preview_roundtrip_keeps_the_live_terminal_and_blocks_hidden_input() {
    if isolated("file_preview_roundtrip_keeps_the_live_terminal_and_blocks_hidden_input") {
        return;
    }
    if !std::path::Path::new("/bin/bash").exists() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "preview", "note.txt");
    let marker = temp.path().join("hidden-input-marker");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.pump_until(|model| {
        model
            .workspace(id)
            .and_then(Workbench::terminal)
            .is_some_and(made_app::TerminalPane::is_running)
    });
    type_terminal_command(
        headless.model.workspace_mut(id).unwrap(),
        "while :; do echo tick; sleep 0.01; done",
    );
    headless.render();
    let file_row = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    headless.click(file_row);
    assert_eq!(
        headless.model.workspace(id).unwrap().left_surface(),
        LeftSurface::Preview
    );
    let preview_path = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .preview_path()
        .unwrap()
        .to_path_buf();
    assert_eq!(preview_path, root.join("note.txt"));
    headless.pump_until(|model| {
        model
            .workspace(id)
            .and_then(Workbench::explorer)
            .and_then(made_app::ExplorerPane::preview_document)
            .is_some()
    });
    let output = headless.render();
    let text = output_text(&output);
    assert!(text.contains("EDITOR"));
    assert!(
        !text.contains("read-only"),
        "a writable file shows no read-only label: {text}"
    );
    assert!(
        headless
            .ctx
            .read_response(
                headless
                    .model
                    .workspace(id)
                    .unwrap()
                    .explorer()
                    .unwrap()
                    .preview_action_id(PreviewAction::Save)
            )
            .is_some(),
        "Save icon must be present"
    );
    assert!(
        headless
            .ctx
            .read_response(
                headless
                    .model
                    .workspace(id)
                    .unwrap()
                    .explorer()
                    .unwrap()
                    .preview_action_id(PreviewAction::Close)
            )
            .is_some(),
        "Close icon must be present"
    );
    let workbench = headless.model.workspace(id).unwrap();
    let pid = workbench.terminal().unwrap().pid();
    let before_output = workbench.terminal().unwrap().output_bytes();
    let before_paints = workbench.terminal().unwrap().grid_paint_count();
    assert!(!workbench.terminal().unwrap().is_focused());
    headless.render();
    assert_eq!(
        headless
            .model
            .workspace(id)
            .unwrap()
            .terminal()
            .unwrap()
            .grid_paint_count(),
        before_paints,
        "hidden terminal must not paint its grid"
    );
    headless.pump_until(|model| {
        model
            .workspace(id)
            .and_then(Workbench::terminal)
            .is_some_and(|terminal| terminal.output_bytes() > before_output)
    });

    let at_leak = headless
        .model
        .workspace(id)
        .unwrap()
        .terminal()
        .unwrap()
        .output_bytes();
    headless.render_events(typed_events(&format!(
        "printf leaked > '{}'\n",
        marker.display()
    )));
    // Pump until the shell has consumed fresh output after the keystrokes:
    // the same passes that would deliver a leak have run, so the marker's
    // absence below is proven, not timed.
    headless.pump_until(|model| {
        model
            .workspace(id)
            .and_then(Workbench::terminal)
            .is_some_and(|terminal| terminal.output_bytes() > at_leak)
    });
    assert!(
        !marker.exists(),
        "preview keystrokes must never reach the hidden shell"
    );

    headless.click(top_workspace_action_id(id, "explorer"));
    assert!(!headless.model.workspace(id).unwrap().explorer_visible());
    headless.settle_animation();
    assert_eq!(
        headless.model.workspace(id).unwrap().left_surface(),
        LeftSurface::Preview
    );
    assert!(headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .preview_path()
        .is_some());
    assert!(!output_text(&headless.render()).contains("EXPLORER"));
    headless.click(top_workspace_action_id(id, "explorer"));
    assert!(headless.model.workspace(id).unwrap().explorer_visible());
    headless.settle_animation();
    assert!(output_text(&headless.render()).contains("EXPLORER"));
    let close_id = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .preview_action_id(PreviewAction::Close);
    headless.click(close_id);
    assert_eq!(
        headless.model.workspace(id).unwrap().left_surface(),
        LeftSurface::Terminal,
        "Close must return to the live terminal"
    );
    for _ in 0..4 {
        headless.render();
        if headless
            .model
            .workspace(id)
            .unwrap()
            .terminal()
            .unwrap()
            .is_focused()
        {
            break;
        }
    }
    assert!(headless
        .model
        .workspace(id)
        .unwrap()
        .terminal()
        .unwrap()
        .is_focused());
    assert!(headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .preview_path()
        .is_none());
    assert_eq!(
        headless
            .model
            .workspace(id)
            .unwrap()
            .terminal()
            .unwrap()
            .pid(),
        pid
    );

    let selected_file = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    headless.click(selected_file);
    assert_eq!(
        headless.model.workspace(id).unwrap().left_surface(),
        LeftSurface::Preview,
        "clicking the file again must reopen the preview"
    );
    headless.pump_until(|model| {
        model
            .workspace(id)
            .and_then(Workbench::explorer)
            .and_then(made_app::ExplorerPane::preview_document)
            .is_some()
    });
    let preview_focus = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .preview_focus_id();
    headless.render();
    assert_eq!(
        headless.ctx.memory(|memory| memory.focused()),
        Some(preview_focus),
        "reopening a file must give the preview explicit focus"
    );
    let text = output_text(&headless.render());
    let close_id = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .preview_action_id(PreviewAction::Close);
    assert!(
        headless.ctx.read_response(close_id).is_some(),
        "Close icon must be present"
    );
    for retired in ["updated", " ago"] {
        assert!(
            !text.contains(retired),
            "preview header must not paint {retired:?}: {text}"
        );
    }
    headless.click(close_id);
    assert_eq!(
        headless.model.workspace(id).unwrap().left_surface(),
        LeftSurface::Terminal
    );
    assert!(headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .preview_path()
        .is_none());
    assert_eq!(
        headless
            .model
            .workspace(id)
            .unwrap()
            .terminal()
            .unwrap()
            .pid(),
        pid
    );
}

#[test]
fn primary_screen_terminal_card_uses_glass_fill() {
    if isolated("primary_screen_terminal_card_uses_glass_fill") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "terminal-glass", "notes.txt");
    for (width, height) in [(1280.0, 800.0), (720.0, 480.0)] {
        let mut model =
            AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
        let id = open_workspace(&mut model, &root);
        let mut headless = Headless::new(model, width, height);
        wait_explorer_ready(&mut headless, id);
        let output = headless.render();
        let glass = rects_with_fill(&output, made_app::theme::BG_TERMINAL_GLASS);
        assert_eq!(
            glass.len(),
            1,
            "{width}x{height} primary terminal must paint exactly one glass layer: {glass:?}"
        );
        let card = glass[0];
        assert!(
            card.width() > 300.0 && card.height() > 200.0,
            "{width}x{height} terminal card must occupy the left surface: {card:?}"
        );
        assert!(
            card.left() < 200.0,
            "{width}x{height} terminal card must be on the left: {card:?}"
        );
        headless.model.shutdown();
    }
}

#[cfg(unix)]
#[test]
fn alternate_screen_terminal_surface_is_opaque_and_has_no_glass() {
    use std::os::unix::fs::PermissionsExt;

    if isolated("alternate_screen_terminal_surface_is_opaque_and_has_no_glass") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "terminal-alt", "notes.txt");
    let shell = temp.path().join("alternate-shell");
    fs::write(
        &shell,
        "#!/bin/sh\nprintf '\\033[?1049h'\nwhile :; do sleep 1; done\n",
    )
    .unwrap();
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var(made_platform::SHELL_ENV, &shell);

    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.pump_until(|model| {
        model
            .workspace(id)
            .and_then(Workbench::terminal)
            .is_some_and(|terminal| terminal.alternate_screen())
    });
    let output = headless.render();
    let glass = rects_with_fill(&output, made_app::theme::BG_TERMINAL_GLASS);
    assert!(
        glass.is_empty(),
        "alternate-screen terminal must not paint a glass layer: {glass:?}"
    );
    let opaque = rects_with_fill(&output, made_app::theme::BG_TERMINAL);
    assert!(
        opaque
            .iter()
            .any(|rect| rect.width() > 500.0 && rect.height() > 300.0),
        "alternate-screen terminal card/body must be opaque BG_TERMINAL: {opaque:?}"
    );
    headless.model.shutdown();
}

#[test]
fn explorer_glass_uses_native_tokens_only_when_backdrop_is_applied() {
    if isolated("explorer_glass_uses_native_tokens_only_when_backdrop_is_applied") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "explorer-glass", "notes.txt");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);

    let fallback = headless.render();
    assert!(largest_rect(&fallback, made_app::theme::BG_CARD_GLASS).is_some());
    assert!(largest_rect(&fallback, made_app::theme::BG_HEADER_GLASS).is_some());
    assert!(largest_rect(&fallback, made_app::theme::BG_CARD_GLASS_NATIVE).is_none());
    assert!(largest_rect(&fallback, made_app::theme::BG_HEADER_GLASS_NATIVE).is_none());

    for (kind, reason) in [
        (NativeBackdropKind::MacosVibrancy, "test macOS vibrancy"),
        (NativeBackdropKind::WindowsAcrylic, "test Windows Acrylic"),
    ] {
        headless.model.set_native_backdrop(NativeBackdropStatus {
            kind,
            applied: true,
            reason: reason.to_owned(),
        });
        let output = headless.render();
        assert!(
            largest_rect(&output, made_app::theme::BG_CARD_GLASS_NATIVE).is_some(),
            "{kind:?} applied must paint the native Explorer card tint"
        );
        assert!(
            largest_rect(&output, made_app::theme::BG_HEADER_GLASS_NATIVE).is_some(),
            "{kind:?} applied must paint the native Explorer header tint"
        );
        assert!(
            largest_rect(&output, made_app::theme::BG_CARD_GLASS).is_none(),
            "{kind:?} applied must not paint the fallback Explorer card"
        );
        assert!(
            largest_rect(&output, made_app::theme::BG_HEADER_GLASS).is_none(),
            "{kind:?} applied must not paint the fallback Explorer header"
        );
    }

    headless
        .model
        .set_native_backdrop(NativeBackdropStatus::default());
    let fallback = headless.render();
    assert!(largest_rect(&fallback, made_app::theme::BG_CARD_GLASS).is_some());
    assert!(largest_rect(&fallback, made_app::theme::BG_HEADER_GLASS).is_some());
    assert!(largest_rect(&fallback, made_app::theme::BG_CARD_GLASS_NATIVE).is_none());
    assert!(largest_rect(&fallback, made_app::theme::BG_HEADER_GLASS_NATIVE).is_none());
    headless.model.shutdown();
}

#[test]
fn explorer_hide_restore_and_resize_keep_state_and_reclaim_width() {
    if isolated("explorer_hide_restore_and_resize_keep_state_and_reclaim_width") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "layout", "visible.txt");
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/nested.txt"), "nested\n").unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    let output = headless.render();
    let visible_terminal =
        largest_rect(&output, made_app::theme::BG_TERMINAL_GLASS).expect("terminal card painted");
    let explorer_width = headless.model.workspace(id).unwrap().explorer_width();
    assert!(explorer_width >= made_app::theme::EXPLORER_MIN_WIDTH);

    let directory_row = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    headless.click(directory_row);
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut expanded_text = String::new();
    while Instant::now() < deadline {
        expanded_text = output_text(&headless.render());
        if expanded_text.contains("nested.txt") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        expanded_text.contains("nested.txt"),
        "directory did not expand: {expanded_text}"
    );
    assert_eq!(
        headless
            .model
            .workspace(id)
            .unwrap()
            .explorer()
            .unwrap()
            .selected_path()
            .map(Path::to_path_buf),
        Some(root.join("sub"))
    );

    headless.click(top_workspace_action_id(id, "explorer"));
    assert!(!headless.model.workspace(id).unwrap().explorer_visible());
    headless.settle_animation();
    assert!(
        headless
            .model
            .workspace(id)
            .unwrap()
            .terminal()
            .unwrap()
            .is_focused(),
        "hiding the explorer must not steal terminal keyboard focus"
    );
    let hidden = headless.render();
    let hidden_text = output_text(&hidden);
    assert!(!hidden_text.contains("EXPLORER"));
    let hidden_terminal = largest_rect(&hidden, made_app::theme::BG_TERMINAL_GLASS)
        .expect("terminal card painted while hidden");
    assert!(
        hidden_terminal.width() > visible_terminal.width() + 300.0,
        "hiding the explorer must reclaim left width"
    );

    headless.click(top_workspace_action_id(id, "explorer"));
    assert!(headless.model.workspace(id).unwrap().explorer_visible());
    headless.settle_animation();
    let restored = headless.render();
    let restored_text = output_text(&restored);
    assert!(restored_text.contains("EXPLORER"));
    assert!(restored_text.contains("visible.txt"));
    assert!(
        restored_text.contains("nested.txt"),
        "expansion must survive hide/restore: {restored_text}"
    );
    assert_eq!(
        headless
            .model
            .workspace(id)
            .unwrap()
            .explorer()
            .unwrap()
            .selected_path(),
        Some(root.join("sub").as_path()),
        "selection must survive hide/restore"
    );

    let splitter = explorer_splitter_id(headless.model.workspace(id).unwrap().pane_id());
    let before_drag = headless.model.workspace(id).unwrap().explorer_width();
    headless.drag(splitter, egui::vec2(-20.0, 0.0));
    let after_drag = headless.model.workspace(id).unwrap().explorer_width();
    assert!(
        after_drag > before_drag,
        "dragging the splitter left must widen the explorer"
    );
    assert!(
        (after_drag - 380.0).abs() < 1.0,
        "the deliberate 380px drag width must survive away from the default sentinels: {after_drag}"
    );
    headless.render();
    headless.click(top_workspace_action_id(id, "explorer"));
    headless.render();
    headless.click(top_workspace_action_id(id, "explorer"));
    assert_eq!(
        headless.model.workspace(id).unwrap().explorer_width(),
        after_drag,
        "hide/restore must retain the chosen width"
    );
}

#[test]
fn each_workspace_keeps_its_own_preview_width_and_surface() {
    if isolated("each_workspace_keeps_its_own_preview_width_and_surface") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let alpha = fixture_workspace(temp.path(), "alpha", "a.txt");
    let beta = fixture_workspace(temp.path(), "beta", "b.txt");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let alpha_id = open_workspace(&mut model, &alpha);
    let beta_id = open_workspace(&mut model, &beta);
    headless_set_width(&mut model, alpha_id, 333.0);
    headless_set_width(&mut model, beta_id, 300.0);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, alpha_id);
    wait_explorer_ready(&mut headless, beta_id);

    headless.click(workspace_tab_id(alpha_id));
    headless.render();
    let row = headless
        .model
        .workspace(alpha_id)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    headless.click(row);
    assert_eq!(
        headless.model.workspace(alpha_id).unwrap().left_surface(),
        LeftSurface::Preview
    );

    headless.click(workspace_tab_id(beta_id));
    let beta_workbench = headless.model.workspace(beta_id).unwrap();
    assert_eq!(beta_workbench.left_surface(), LeftSurface::Terminal);
    assert!(beta_workbench.explorer().unwrap().preview_path().is_none());
    assert_eq!(beta_workbench.explorer_width(), 300.0);

    let alpha_pid = headless
        .model
        .workspace(alpha_id)
        .unwrap()
        .terminal()
        .unwrap()
        .pid();
    let beta_pid = headless
        .model
        .workspace(beta_id)
        .unwrap()
        .terminal()
        .unwrap()
        .pid();
    headless
        .model
        .workspace_mut(beta_id)
        .unwrap()
        .set_explorer_visible(false);
    // With its file open, alpha's tab is the two-member group tab.
    let alpha_tab = tab_slot_id(&headless.model.tab_slots()[0]);
    headless.click(alpha_tab);
    let alpha_workbench = headless.model.workspace(alpha_id).unwrap();
    assert_eq!(alpha_workbench.left_surface(), LeftSurface::Preview);
    assert_eq!(alpha_workbench.explorer_width(), 333.0);
    assert!(alpha_workbench.explorer_visible());
    assert_eq!(
        alpha_workbench.explorer().unwrap().preview_path().unwrap(),
        alpha.join("a.txt")
    );
    assert_eq!(alpha_workbench.terminal().unwrap().pid(), alpha_pid);
    let preview_focus = alpha_workbench.explorer().unwrap().preview_focus_id();
    headless.render();
    assert_eq!(
        headless.ctx.memory(|memory| memory.focused()),
        Some(preview_focus),
        "restored preview must receive explicit focus"
    );
    headless.click(workspace_tab_id(beta_id));
    let beta_workbench = headless.model.workspace(beta_id).unwrap();
    assert_eq!(beta_workbench.explorer_width(), 300.0);
    assert!(!beta_workbench.explorer_visible());
    assert_eq!(beta_workbench.terminal().unwrap().pid(), beta_pid);
    let alpha_scope = headless
        .model
        .workspace(alpha_id)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    let beta_scope = headless
        .model
        .workspace(beta_id)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    assert_ne!(
        alpha_scope, beta_scope,
        "explorer widget ids must be workspace-scoped"
    );
}

#[test]
fn explorer_animation_slides_without_reflow_and_stops_capturing_when_closed() {
    if isolated("explorer_animation_slides_without_reflow_and_stops_capturing_when_closed") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "animation", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    let output = headless.render();
    let pane = headless.model.workspace(id).unwrap().pane_id().to_owned();
    let splitter = explorer_splitter_id(&pane);
    let row = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    let full_left = headless.response(splitter).rect.left();
    let full_card =
        largest_rect(&output, made_app::theme::BG_CARD_GLASS).expect("explorer glass card");

    headless
        .model
        .workspace_mut(id)
        .unwrap()
        .set_explorer_visible(false);
    let mut closing = None;
    let mut frame_time = headless.last_time;
    for _ in 0..40 {
        frame_time += 1.0 / 60.0;
        let output = headless.render_events_at(Vec::new(), frame_time);
        if let Some(response) = headless.ctx.read_response(splitter) {
            let left = response.rect.left();
            if left > full_left + 4.0 && left < 1270.0 {
                closing = Some(output);
                break;
            }
        } else {
            break;
        }
    }
    let closing = closing.expect("closing panel should expose an intermediate width frame");
    let closing_card =
        largest_rect(&closing, made_app::theme::BG_CARD_GLASS).expect("closing glass card");
    assert!(
        (closing_card.width() - full_card.width()).abs() < 2.0,
        "explorer content must not reflow during the slide: {:?} vs {:?}",
        closing_card,
        full_card
    );

    headless.settle_animation();
    let closed = headless.render();
    assert!(
        headless.ctx.read_response(splitter).is_none(),
        "closed animation must remove the splitter"
    );
    assert!(
        headless.ctx.read_response(row).is_none(),
        "closed animation must remove tree row input"
    );
    assert!(!output_text(&closed).contains("EXPLORER"));

    headless
        .model
        .workspace_mut(id)
        .unwrap()
        .set_explorer_visible(true);
    let mut opening = None;
    let mut frame_time = headless.last_time;
    for _ in 0..60 {
        frame_time += 1.0 / 60.0;
        let output = headless.render_events_at(Vec::new(), frame_time);
        if let Some(response) = headless.ctx.read_response(splitter) {
            let left = response.rect.left();
            if left > full_left + 4.0 && left < 1270.0 {
                opening = Some(output);
                break;
            }
        }
    }
    let opening = opening.expect("opening panel should expose an intermediate width frame");
    let opening_card =
        largest_rect(&opening, made_app::theme::BG_CARD_GLASS).expect("opening glass card");
    assert!((opening_card.width() - full_card.width()).abs() < 2.0);

    headless.settle_animation();
    let opened = headless.render();
    assert!(
        (headless.response(splitter).rect.left() - full_left).abs() < 2.0,
        "opening animation must finish at the stored width"
    );
    assert!(output_text(&opened).contains("EXPLORER"));

    // Interrupt a close with a show; the final state must still settle open.
    headless
        .model
        .workspace_mut(id)
        .unwrap()
        .set_explorer_visible(false);
    headless.render();
    std::thread::sleep(Duration::from_millis(40));
    headless.render();
    headless
        .model
        .workspace_mut(id)
        .unwrap()
        .set_explorer_visible(true);
    headless.render();
    headless.settle_animation();
    assert!(
        (headless.response(splitter).rect.left() - full_left).abs() < 2.0,
        "repeated toggle must settle at the full width"
    );
    let settled = headless.render();
    let settled_card =
        largest_rect(&settled, made_app::theme::BG_CARD_GLASS).expect("settled glass card");
    assert!((settled_card.width() - full_card.width()).abs() < 2.0);
}

#[test]
fn explorer_splitter_is_invisible_at_rest_and_reveals_on_hover_and_drag() {
    if isolated("explorer_splitter_is_invisible_at_rest_and_reveals_on_hover_and_drag") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "splitter", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    let output = headless.render();
    let splitter = explorer_splitter_id(headless.model.workspace(id).unwrap().pane_id());
    let splitter_response = headless.response(splitter);
    assert!(
        !splitter_response.sense.is_focusable(),
        "the resize splitter must not be a Tab stop"
    );
    assert!(
        splitter_response.rect.width() >= made_app::theme::SPLITTER_HIT_WIDTH,
        "the resize splitter must keep its pointer hit area"
    );
    let position = splitter_response.rect.center();
    assert!(
        !shape_hits_point(&output, position),
        "the splitter must paint nothing at rest"
    );
    let capsule_at = |output: &egui::FullOutput, center: egui::Pos2| {
        rect_shapes(output).into_iter().find(|shape| {
            shape.rect.contains(center)
                && (shape.rect.width() - 2.0).abs() < 0.01
                && (shape.rect.height() - 32.0).abs() < 0.01
        })
    };
    let rgb_matches = |actual: [u8; 4], expected: egui::Color32| {
        let expected = expected.to_srgba_unmultiplied();
        actual[..3]
            .iter()
            .zip(&expected[..3])
            .all(|(actual, expected)| actual.abs_diff(*expected) <= 1)
    };

    let before_hover = headless.model.workspace(id).unwrap().explorer_width();
    let hover_start = headless.render_events_at(
        vec![egui::Event::PointerMoved(position)],
        headless.last_time + 1.0 / 60.0,
    );
    let early_alpha = capsule_at(&hover_start, position)
        .map(|shape| shape.fill.to_srgba_unmultiplied()[3])
        .unwrap_or(0);
    headless.advance(0.20);
    let hovered = headless.render();
    let capsule =
        capsule_at(&hovered, position).expect("hovered splitter must fade in a 2×32 capsule");
    let capsule_rgba = capsule.fill.to_srgba_unmultiplied();
    assert!(
        rgb_matches(capsule_rgba, made_app::theme::BORDER_CONTROL),
        "hover capsule must use muted BORDER_CONTROL"
    );
    assert!(
        capsule_rgba[3] > 0 && capsule_rgba[3] < 255,
        "hover capsule must be partial opacity: {capsule_rgba:?}"
    );
    assert!(
        capsule_rgba[3] > early_alpha,
        "splitter must fade in rather than snap: early {early_alpha}, settled {}",
        capsule_rgba[3]
    );
    assert_eq!(
        capsule.stroke.width, 0.0,
        "the capsule is filled, not stroked"
    );
    assert!(
        capsule.corner_radius == egui::CornerRadius::same(1),
        "the capsule must be fully rounded"
    );
    assert!(
        !rect_shapes(&hovered).iter().any(|shape| {
            shape.rect.contains(position)
                && shape.rect.height() > 100.0
                && shape.rect.width() <= 2.0
        }),
        "the splitter must not paint a full-height line"
    );
    // The capsule sits inside the 4px pane gap without touching either card.
    let explorer_card =
        largest_rect(&hovered, made_app::theme::BG_CARD_GLASS).expect("explorer card");
    let left_card = rects_with_fill(&hovered, made_app::theme::BG_TERMINAL_GLASS)
        .into_iter()
        .chain(rects_with_fill(&hovered, made_app::theme::BG_TERMINAL))
        .filter(|rect| rect.right() <= explorer_card.left() && rect.height() > 300.0)
        .max_by(|a, b| a.area().total_cmp(&b.area()))
        .expect("terminal card");
    assert!(
        (explorer_card.left() - left_card.right() - 4.0).abs() < 0.5,
        "pane gap must be 4px: {left_card:?} {explorer_card:?}"
    );
    assert!(
        !capsule.rect.intersects(left_card.shrink(0.01))
            && !capsule.rect.intersects(explorer_card.shrink(0.01))
            && capsule.rect.left() >= left_card.right()
            && capsule.rect.right() <= explorer_card.left(),
        "capsule {:?} must stay inside the gap {left_card:?} {explorer_card:?}",
        capsule.rect
    );
    assert!(
        output_text(&hovered).contains("Drag to resize explorer"),
        "splitter tooltip missing"
    );
    assert_eq!(
        headless.model.workspace(id).unwrap().explorer_width(),
        before_hover,
        "hover alone must not change the stored width"
    );

    let start = position;
    let end = start + egui::vec2(-48.0, 0.0);
    headless.render_events(vec![egui::Event::PointerMoved(start)]);
    headless.render_events(vec![pointer_button(start, true)]);
    headless.render_events(vec![egui::Event::PointerMoved(end)]);
    headless.advance(0.20);
    let dragged = headless.render();
    let dragged_center = headless.response(splitter).rect.center();
    let drag_rgba = capsule_at(&dragged, dragged_center)
        .expect("dragging splitter must keep the capsule")
        .fill
        .to_srgba_unmultiplied();
    assert!(
        rgb_matches(drag_rgba, made_app::theme::ACCENT),
        "dragging splitter must use the green accent"
    );
    assert!(
        drag_rgba[3] > 0 && drag_rgba[3] < 255,
        "dragging accent must stay restrained: {drag_rgba:?}"
    );
    assert!(
        headless.model.workspace(id).unwrap().explorer_width() > before_hover,
        "dragging left must widen the explorer"
    );

    headless.render_events(vec![pointer_button(dragged_center, false)]);
    let away = egui::pos2(100.0, 400.0);
    // Frame-paced clock for the fade-out check: a loaded runner's wall clock
    // can pass the whole ~140 ms fade between two frames.
    let left_at = headless.last_time;
    headless.render_events_at(vec![egui::Event::PointerMoved(away)], left_at + 1.0 / 60.0);
    let leaving_center = headless.response(splitter).rect.center();
    let leaving = headless.render_events_at(Vec::new(), left_at + 2.0 / 60.0);
    assert!(
        capsule_at(&leaving, leaving_center).is_some(),
        "leaving the splitter must fade out rather than vanish instantly"
    );
    headless.advance(0.20);
    let rest = headless.render();
    let rested_center = headless.response(splitter).rect.center();
    assert!(
        !shape_hits_point(&rest, rested_center),
        "the splitter paint must disappear after the fade-out"
    );
    assert!(
        capsule_at(&rest, rested_center).is_none(),
        "no faded splitter capsule may remain at rest"
    );
}

#[test]
fn preview_fills_the_entire_left_pane_without_an_extra_row() {
    for (width, height) in [(1280.0, 800.0), (720.0, 480.0)] {
        if isolated("preview_fills_the_entire_left_pane_without_an_extra_row") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = fixture_workspace(temp.path(), "preview-fill", "main.rs");
        let mut model =
            AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
        let id = open_workspace(&mut model, &root);
        let mut headless = Headless::new(model, width, height);
        wait_explorer_ready(&mut headless, id);
        headless.render();
        let row = headless
            .model
            .workspace(id)
            .unwrap()
            .explorer()
            .unwrap()
            .row_widget_id(0);
        headless.click(row);
        headless.pump_until(|model| {
            model
                .workspace(id)
                .and_then(Workbench::explorer)
                .and_then(made_app::ExplorerPane::preview_document)
                .is_some()
        });
        let output = headless.render();
        assert_eq!(
            headless.model.workspace(id).unwrap().explorer_width(),
            360.0,
            "the workbench must initialize at the new wide default"
        );
        let layout = made_app::theme::Layout::for_window(width, height);
        let explorer_width = layout.explorer_width(
            headless.model.workspace(id).unwrap().explorer_width(),
            layout.content_width(),
        );
        let (expected_explorer_width, expected_left_width) = if width >= 1100.0 {
            (360.0, 908.0)
        } else {
            (288.0, 420.0)
        };
        assert_eq!(layout.right_card_width, expected_explorer_width);
        assert_eq!(explorer_width, expected_explorer_width);
        assert!((layout.explorer_default_width() - expected_explorer_width).abs() < 0.01);
        let expected_left = layout.content_width() - layout.pane_gap - explorer_width;
        assert!((expected_left - expected_left_width).abs() < 2.0);
        let expected_height = height - layout.content_top() - layout.gutter;
        let explorer_card =
            largest_rect(&output, made_app::theme::BG_CARD_GLASS).expect("explorer card");
        let expected_explorer_left = width - layout.gutter - expected_explorer_width;
        assert!(
            (explorer_card.width() - expected_explorer_width).abs() < 2.0
                && (explorer_card.left() - expected_explorer_left).abs() < 2.0
                && (explorer_card.right() - (width - layout.gutter)).abs() < 2.0,
            "{width}x{height} explorer card {explorer_card:?} expected {expected_explorer_width} at {expected_explorer_left}"
        );
        let cards = rects_with_fill(&output, made_app::theme::BG_CARD);
        let left_card = cards
            .iter()
            .filter(|rect| rect.left() < width / 2.0 && rect.height() > 300.0)
            .max_by(|a, b| a.area().total_cmp(&b.area()))
            .expect("left preview card");
        assert!(
            (left_card.left() - layout.gutter).abs() < 1.0
                && (left_card.width() - expected_left).abs() < 2.0
                && (left_card.height() - expected_height).abs() < 2.0,
            "{width}x{height} preview card {left_card:?} expected width {expected_left} height {expected_height}"
        );
        // Left, right and bottom window margins are 4px in both layouts; the
        // header strip is centered in the 38/34 band above the cards.
        let expected_card_top = if width >= 900.0 { 38.0 } else { 34.0 };
        assert_eq!(layout.header_top(), if width >= 900.0 { 6.0 } else { 5.0 });
        assert!(
            (left_card.left() - 4.0).abs() < 1.0
                && (explorer_card.right() - (width - 4.0)).abs() < 1.0
                && (explorer_card.bottom() - (height - 4.0)).abs() < 1.0
                && (left_card.bottom() - (height - 4.0)).abs() < 1.0
                && (explorer_card.top() - expected_card_top).abs() < 1.0
                && (left_card.top() - expected_card_top).abs() < 1.0,
            "{width}x{height} cards {left_card:?} {explorer_card:?} must sit 4px from the window edges"
        );
        let text = output_text(&output);
        let close_id = headless
            .model
            .workspace(id)
            .unwrap()
            .explorer()
            .unwrap()
            .preview_action_id(PreviewAction::Close);
        assert!(
            headless.ctx.read_response(close_id).is_some(),
            "preview header must provide the close action"
        );
        assert!(
            !text.contains("updated"),
            "preview header must not paint a refresh age: {text}"
        );
    }
}

#[test]
fn root_change_clears_a_loaded_preview_and_returns_terminal() {
    if isolated("root_change_clears_a_loaded_preview_and_returns_terminal") {
        return;
    }
    if !std::path::Path::new("/bin/bash").exists() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "root-a", "note.txt");
    let target = fixture_workspace(temp.path(), "root-b", "other.txt");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.render();
    let row = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    headless.click(row);
    headless.pump_until(|model| {
        model
            .workspace(id)
            .and_then(Workbench::explorer)
            .and_then(made_app::ExplorerPane::preview_document)
            .is_some()
    });
    headless.click(top_workspace_action_id(id, "explorer"));
    assert!(!headless.model.workspace(id).unwrap().explorer_visible());
    headless.settle_animation();
    assert_eq!(
        headless.model.workspace(id).unwrap().left_surface(),
        LeftSurface::Preview
    );
    assert!(headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .preview_path()
        .is_some());
    assert!(!output_text(&headless.render()).contains("EXPLORER"));
    headless.click(top_workspace_action_id(id, "explorer"));
    assert!(headless.model.workspace(id).unwrap().explorer_visible());
    headless.settle_animation();
    assert!(output_text(&headless.render()).contains("EXPLORER"));
    assert_eq!(
        headless.model.workspace(id).unwrap().left_surface(),
        LeftSurface::Preview
    );
    type_terminal_command(
        headless.model.workspace_mut(id).unwrap(),
        &format!("cd '{}'", target.display()),
    );
    headless
        .pump_until(|model| model.workspace(id).unwrap().explorer_root() == Some(target.as_path()));
    let workbench = headless.model.workspace(id).unwrap();
    assert_eq!(workbench.left_surface(), LeftSurface::Terminal);
    assert!(workbench.explorer().unwrap().preview_path().is_none());
}

#[test]
fn compact_workspace_overflow_keeps_the_active_tab_visible() {
    if isolated("compact_workspace_overflow_keeps_the_active_tab_visible") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let mut ids = Vec::new();
    for index in 0..5 {
        let root = fixture_workspace(
            temp.path(),
            &format!("workspace-with-a-long-name-{index}"),
            "file.txt",
        );
        ids.push(open_workspace(&mut model, &root));
    }
    let mut headless = Headless::new(model, 720.0, 480.0);
    for id in &ids {
        wait_explorer_ready(&mut headless, *id);
    }
    let active = *ids.last().unwrap();
    headless.render();
    headless.render();
    assert_eq!(headless.model.active_workspace_id(), Some(active));
    let active_response = headless.response(workspace_tab_id(active));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 480.0));
    assert!(screen.contains_rect(active_response.rect));
    assert!(
        headless
            .ctx
            .read_response(workspace_tab_id(ids[3]))
            .is_none(),
        "a non-active tab should move into the labeled overflow at 720px"
    );
    headless.click(top_action_id("workspace-overflow"));
    headless.render();
    let menu = output_text(&headless.render());
    assert!(
        menu.contains("workspace-with-a-long-name"),
        "overflow menu should list workspace labels: {menu}"
    );
    assert!(
        !menu.contains('●') && !menu.contains('○'),
        "overflow labels must not carry marker circles: {menu}"
    );
}

#[test]
fn f6_leaves_terminal_focus_for_workspace_chrome_and_focus_returns() {
    if isolated("f6_leaves_terminal_focus_for_workspace_chrome_and_focus_returns") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "focus", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    for _ in 0..3 {
        headless.render();
    }
    assert!(headless
        .model
        .workspace(id)
        .unwrap()
        .terminal()
        .unwrap()
        .is_focused());
    headless.press_key(egui::Key::F6);
    assert_eq!(
        headless.ctx.memory(|memory| memory.focused()),
        Some(top_workspace_action_id(id, "explorer")),
        "F6 must move focus to the workspace chrome"
    );
    headless.render();
    assert!(!headless
        .model
        .workspace(id)
        .unwrap()
        .terminal()
        .unwrap()
        .is_focused());

    let term_id = headless
        .model
        .workspace(id)
        .unwrap()
        .terminal()
        .unwrap()
        .focus_id()
        .expect("terminal focus id");
    headless.click(term_id);
    for _ in 0..3 {
        headless.render();
        if headless
            .model
            .workspace(id)
            .unwrap()
            .terminal()
            .unwrap()
            .is_focused()
        {
            break;
        }
    }
    assert!(headless
        .model
        .workspace(id)
        .unwrap()
        .terminal()
        .unwrap()
        .is_focused());
}

#[test]
fn workspace_strip_budget_keeps_controls_inside_and_non_overlapping() {
    if isolated("workspace_strip_budget_keeps_controls_inside_and_non_overlapping") {
        return;
    }
    let short: Vec<String> = (0..11)
        .map(|index| char::from(b'a' + index as u8).to_string())
        .collect();
    let long: Vec<String> = (0..11)
        .map(|index| format!("long-workspace-label-{index:02}"))
        .collect();
    let cases: Vec<(f32, f32, Vec<String>)> = vec![
        (
            720.0,
            480.0,
            // Three tabs fit even where the macOS traffic lights take 74px.
            vec![
                "a".to_owned(),
                "b".to_owned(),
                "long-active-workspace-name".to_owned(),
            ],
        ),
        (
            720.0,
            480.0,
            vec![
                "a".to_owned(),
                "b".to_owned(),
                "c".to_owned(),
                "d".to_owned(),
                "long-active-workspace-name".to_owned(),
            ],
        ),
        (1280.0, 800.0, short),
        (1280.0, 800.0, long),
    ];
    let mut saw_fit = false;
    let mut saw_overflow_at_1280 = false;
    for (width, height, names) in cases {
        let temp = tempfile::tempdir().unwrap();
        let mut model =
            AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
        let mut ids = Vec::new();
        for name in &names {
            let root = fixture_workspace(temp.path(), name, "file.txt");
            ids.push(open_workspace(&mut model, &root));
        }
        let active = *ids.last().unwrap();
        let mut headless = Headless::new(model, width, height);
        headless.render();
        headless.render();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
        let overflow = headless
            .ctx
            .read_response(top_action_id("workspace-overflow"));
        let mut controls = vec![
            headless.response(top_action_id("open-folder")).rect,
            headless
                .response(top_workspace_action_id(active, "explorer"))
                .rect,
            headless.response(made_app::theme::wordmark_id()).rect,
        ];
        if let Some(response) = &overflow {
            controls.push(response.rect);
        }
        for control in &controls {
            assert!(
                screen.contains_rect(*control),
                "{width}x{height} control clipped: {control:?}"
            );
        }
        for (index, first) in controls.iter().enumerate() {
            for second in &controls[index + 1..] {
                assert!(
                    !first.intersects(*second),
                    "{width}x{height} controls overlap: {first:?} vs {second:?}"
                );
            }
        }

        let active_tab = headless.response(workspace_tab_id(active)).rect;
        assert!(screen.contains_rect(active_tab));
        let mut visible_tabs = Vec::new();
        for id in &ids {
            if let Some(response) = headless.ctx.read_response(workspace_tab_id(*id)) {
                assert!(
                    screen.contains_rect(response.rect),
                    "{width}x{height} tab clipped: {:?}",
                    response.rect
                );
                for control in &controls {
                    assert!(
                        !response.rect.intersects(*control),
                        "{width}x{height} tab overlaps fixed control"
                    );
                }
                visible_tabs.push(response.rect);
            }
        }
        assert!(visible_tabs.contains(&active_tab));
        for (index, first) in visible_tabs.iter().enumerate() {
            for second in &visible_tabs[index + 1..] {
                assert!(
                    !first.intersects(*second),
                    "{width}x{height} tabs overlap: {first:?} vs {second:?}"
                );
            }
        }
        let all_tabs_rendered = visible_tabs.len() == ids.len();
        assert_eq!(
            overflow.is_some(),
            !all_tabs_rendered,
            "{width}x{height} overflow button must appear exactly when tabs do not all fit              (rendered {}/{})",
            visible_tabs.len(),
            ids.len()
        );
        if overflow.is_some() {
            saw_overflow_at_1280 |= width >= 1280.0;
        } else {
            saw_fit = true;
        }
    }
    assert!(
        saw_fit,
        "one case must prove the compact header can fit all tabs"
    );
    assert!(
        saw_overflow_at_1280,
        "one 1280px case must still force the overflow menu"
    );
}

#[test]
fn diagnostics_expose_workspace_shell_and_inactive_integration() {
    if isolated("diagnostics_expose_workspace_shell_and_inactive_integration") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "diagnostics", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 960.0);
    wait_explorer_ready(&mut headless, id);
    let token = bridge_token(headless.model.workspace(id).unwrap());
    headless.render();
    open_about_diagnostics(&mut headless, id);
    let text = output_text(&headless.render());
    for expected in [
        "WORKSPACE",
        "Identity",
        "Shell cwd",
        "Cwd reporting",
        "Effective root",
        "Root source",
        "Watcher",
        "inactive",
        "Copy diagnostics",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }
    assert!(!text.contains("Waiting means"));
    if let Some(token) = token.as_deref() {
        assert!(!text.contains(token), "diagnostics leaked the bridge token");
    }
    let copy_id = diagnostics_copy_id(headless.model.workspace(id).unwrap().pane_id());
    let copied = headless.click(copy_id);
    let copied_text = copied
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .expect("copy diagnostics command");
    assert!(copied_text.contains("Made diagnostics"));
    assert!(copied_text.contains("workspace identity"));
    assert!(copied_text.contains("cwd reporting"));
    if let Some(token) = token {
        assert!(!copied_text.contains(token.as_str()));
    }
}

#[test]
fn diagnostics_previous_log_row_reflects_existence_and_copies() {
    if isolated("diagnostics_previous_log_row_reflects_existence_and_copies") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "previous-log", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 720.0, 480.0);
    wait_explorer_ready(&mut headless, id);
    let snapshot = headless.model.workspace(id).unwrap().diagnostics_snapshot();
    let previous = snapshot
        .previous_log_location
        .clone()
        .expect("previous log path");
    assert!(!snapshot.previous_log_exists);
    headless.render();
    open_about_diagnostics(&mut headless, id);
    let text = output_text(&headless.render());
    for expected in ["Previous log", "Copy previous log path", "not yet rotated"] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }
    let pane_id = headless.model.workspace(id).unwrap().pane_id();
    let previous_copy_id = diagnostics_previous_log_copy_id(pane_id);
    let response = headless.response(previous_copy_id);
    assert!(
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 480.0))
            .contains_rect(response.rect),
        "previous-log action clipped at 720x480: {:?}",
        response.rect
    );
    let output = headless.click(previous_copy_id);
    assert!(
        !output
            .platform_output
            .commands
            .iter()
            .any(|command| matches!(command, egui::OutputCommand::CopyText(_))),
        "copy action must not copy without a previous log"
    );

    std::fs::write(&previous, b"previous record\n").unwrap();
    // The `.1` existence probe is bucketed to at most once per second.
    headless.render_events_at(Vec::new(), headless.last_time + 1.1);
    let text = output_text(&headless.render());
    assert!(!text.contains("not yet rotated"), "{text}");
    assert!(headless.response(previous_copy_id).enabled());

    let pane_id = headless.model.workspace(id).unwrap().pane_id();
    let path_id = diagnostics_previous_log_path_id(pane_id);
    let window_id = egui::Id::unique(("made-about-window", pane_id));
    let window = headless
        .ctx
        .memory(|memory| memory.area_rect(window_id))
        .expect("diagnostics window rect");
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 480.0));
    assert!(screen.contains_rect(window), "window clipped: {window:?}");
    assert!(window.contains_rect(headless.response(path_id).rect));
    assert!(window.contains_rect(headless.response(previous_copy_id).rect));

    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    headless.render_events_at(Vec::new(), headless.last_time + 1.0);
    let before_tooltip = output_text(&headless.render()).matches(&previous).count();
    let hovered = headless.hover_until(path_id, |text| {
        text.matches(&previous).count() > before_tooltip
    });
    let after_tooltip = output_text(&hovered).matches(&previous).count();
    assert!(
        after_tooltip > before_tooltip,
        "previous-log full-path tooltip did not appear: {before_tooltip} -> {after_tooltip}"
    );

    let output = headless.click(previous_copy_id);
    let copied = output
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .expect("copy previous log command");
    assert_eq!(copied, previous);
}

#[test]
fn diagnostics_degraded_state_keeps_previous_log_row_at_720() {
    if isolated("diagnostics_degraded_state_keeps_previous_log_row_at_720") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "degraded-diagnostics", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 720.0, 480.0);
    wait_explorer_ready(&mut headless, id);
    let options = bridge_options(headless.model.workspace(id).unwrap()).expect("bridge options");
    let mut socket = connect(&options);
    send(
        &mut socket,
        json!({"type":"state", "revision":1, "activeSessionID":"ui-session", "tabsEnabled":false,
        "sessions":[{"sessionID":"ui-session", "title":"Owned session", "active":true, "busy":false, "attention":false, "unread":false,
        "promptPulse":0, "renaming":false, "directory":root, "subpath":null, "projectID":null}]}),
    );
    headless.pump_until(|model| {
        model
            .workspace(id)
            .is_some_and(|workspace| workspace.diagnostics_snapshot().status_label == "degraded")
    });

    headless.render();
    open_about_diagnostics(&mut headless, id);
    let output = headless.render();
    let text = output_text(&output);
    for expected in ["degraded", "Previous log", "not yet rotated"] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }
    let pane_id = headless.model.workspace(id).unwrap().pane_id();
    let copy_id = diagnostics_previous_log_copy_id(pane_id);
    let window = headless
        .ctx
        .memory(|memory| memory.area_rect(egui::Id::unique(("made-about-window", pane_id))))
        .expect("diagnostics window rect");
    assert!(window.contains_rect(headless.response(copy_id).rect));
    assert_text_clipped_inside(
        &output,
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 480.0)),
    );
}

#[test]
fn diagnostics_warn_about_unsafe_previous_and_lock_paths_at_startup() {
    if isolated("diagnostics_warn_about_unsafe_previous_and_lock_paths_at_startup") {
        return;
    }
    let log = isolated_log_path();
    let backup = PathBuf::from(format!("{}.1", log.display()));
    let lock = PathBuf::from(format!("{}.lock", log.display()));
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, b"active record\n").unwrap();
    fs::create_dir(&backup).unwrap();
    fs::create_dir(&lock).unwrap();

    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "unsafe-log-paths", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 720.0, 480.0);
    wait_explorer_ready(&mut headless, id);

    let warnings: Vec<String> = headless
        .model
        .workspace(id)
        .unwrap()
        .diagnostics_snapshot()
        .entries
        .iter()
        .filter(|entry| entry.level == made_app::LogLevel::Warn)
        .map(|entry| entry.message.clone())
        .collect();
    let joined = warnings.join("\n");
    assert!(
        joined.contains("previous diagnostics log path is not a regular file"),
        "{joined}"
    );
    assert!(
        joined.contains("diagnostics log lock path is not a regular file"),
        "{joined}"
    );

    headless.render();
    open_about_diagnostics(&mut headless, id);
    let text = output_text(&headless.render());
    assert!(text.contains("previous diagnostics log path is not a regular file"));
    assert!(text.contains("diagnostics log lock path is not a regular file"));

    headless.model.shutdown();
    assert_eq!(
        fs::read(&log).expect("active log must be untouched by a refused append"),
        b"active record\n"
    );
    assert!(backup.is_dir(), "unsafe previous path must be untouched");
    assert!(lock.is_dir(), "unsafe lock path must be untouched");
}

#[test]
fn oversized_legacy_log_warns_with_previous_row_at_720_and_rotates_on_shutdown() {
    if isolated("oversized_legacy_log_warns_with_previous_row_at_720_and_rotates_on_shutdown") {
        return;
    }
    let log = isolated_log_path();
    let backup = PathBuf::from(format!("{}.1", log.display()));
    let lock = PathBuf::from(format!("{}.lock", log.display()));
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&backup, b"previous record\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&backup, fs::Permissions::from_mode(0o644)).unwrap();
    }
    {
        let file = fs::File::create(&log).unwrap();
        file.set_len(made_app::diagnostics::MAX_LOG_FILE_BYTES + 1)
            .unwrap();
    }

    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "legacy-log", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 720.0, 480.0);
    wait_explorer_ready(&mut headless, id);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let active_mode = fs::metadata(&log).unwrap().permissions().mode() & 0o777;
        let previous_mode = fs::metadata(&backup).unwrap().permissions().mode() & 0o777;
        assert_eq!(active_mode, 0o600, "active log mode after preflight");
        assert_eq!(
            previous_mode, 0o600,
            "existing previous log must be tightened at startup"
        );
    }

    let snapshot = headless.model.workspace(id).unwrap().diagnostics_snapshot();
    assert!(
        !snapshot
            .entries
            .iter()
            .any(|entry| entry.level == made_app::LogLevel::Error
                && entry.message.contains("will not be written")),
        "legacy size must not refuse future writes: {:?}",
        snapshot.entries
    );
    assert!(
        snapshot.entries.iter().any(|entry| {
            entry.level == made_app::LogLevel::Warn
                && entry.message.contains("above the 1 MiB threshold")
        }),
        "missing legacy warning: {:?}",
        snapshot.entries
    );

    headless.render();
    open_about_diagnostics(&mut headless, id);
    let output = headless.render();
    let text = output_text(&output);
    for expected in [
        "above the 1 MiB threshold",
        "Previous log",
        "Copy previous log path",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }
    assert!(!text.contains("not yet rotated"), "{text}");
    assert!(!text.contains("will not be written"), "{text}");

    let pane_id = headless.model.workspace(id).unwrap().pane_id();
    let path_id = diagnostics_previous_log_path_id(pane_id);
    let copy_id = diagnostics_previous_log_copy_id(pane_id);
    let window_id = egui::Id::unique(("made-about-window", pane_id));
    let window = headless
        .ctx
        .memory(|memory| memory.area_rect(window_id))
        .expect("diagnostics window rect");
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 480.0));
    assert!(window.contains_rect(headless.response(path_id).rect));
    assert!(window.contains_rect(headless.response(copy_id).rect));
    assert_text_clipped_inside(&output, screen);
    assert!(
        screen.expand(16.0).contains_rect(window),
        "diagnostics window shadow/content clipped: {window:?}"
    );

    headless.render_events_at(Vec::new(), headless.last_time + 1.0);
    let previous = backup.to_string_lossy();
    let before_tooltip = output_text(&headless.render())
        .matches(previous.as_ref())
        .count();
    let hovered = headless.hover_until(path_id, |text| {
        text.matches(previous.as_ref()).count() > before_tooltip
    });
    let after_tooltip = output_text(&hovered).matches(previous.as_ref()).count();
    assert!(
        after_tooltip > before_tooltip,
        "previous-log full-path tooltip did not appear: {before_tooltip} -> {after_tooltip}"
    );

    let copied = headless.click(copy_id);
    let copied_path = copied
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .expect("copy previous log command");
    assert_eq!(copied_path, backup.to_string_lossy());

    headless.model.shutdown();

    assert_eq!(
        fs::metadata(&backup).expect("rotated previous log").len(),
        made_app::diagnostics::MAX_LOG_FILE_BYTES + 1
    );
    assert!(
        fs::metadata(&log).expect("new active log").len()
            < made_app::diagnostics::MAX_LOG_FILE_BYTES
    );
    assert!(lock.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [&log, &backup, &lock] {
            assert_eq!(
                fs::metadata(path)
                    .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
                    .permissions()
                    .mode()
                    & 0o777,
                0o600,
                "{} must be 0600",
                path.display()
            );
        }
    }
}

#[test]
fn closing_the_preview_clears_it_and_reselecting_reopens_it() {
    if isolated("closing_the_preview_clears_it_and_reselecting_reopens_it") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "file-sessions", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.render();
    let options = bridge_options(headless.model.workspace(id).unwrap()).expect("bridge options");
    let mut socket = connect(&options);
    send_state(&mut socket, 1, &root);
    service_bridge_heartbeat(socket);
    headless.pump_until(|model| !model.workspace(id).unwrap().session_map().is_empty());
    headless.render();
    let row = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    let loaded = |model: &AppModel| {
        model
            .workspace(id)
            .and_then(Workbench::explorer)
            .and_then(made_app::ExplorerPane::preview_document)
            .is_some()
    };
    headless.click(row);
    headless.pump_until(loaded);
    assert_eq!(
        headless.model.workspace(id).unwrap().left_surface(),
        LeftSurface::Preview
    );
    // Close: the terminal returns and the preview is cleared.
    let close = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .preview_action_id(PreviewAction::Close);
    headless.click(close);
    headless.render();
    let workbench = headless.model.workspace(id).unwrap();
    assert_eq!(workbench.left_surface(), LeftSurface::Terminal);
    assert!(
        workbench.explorer().unwrap().preview_path().is_none(),
        "closing clears the preview"
    );
    // A programmatic return to the terminal clears it too.
    headless.click(row);
    headless.pump_until(loaded);
    headless.model.workspace_mut(id).unwrap().close_preview();
    assert!(headless
        .model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .preview_path()
        .is_none());
    // No File re-show control; the terminal stays on the single glass layer.
    let output = headless.render();
    let text = output_text(&output);
    assert!(text.contains("Owned session"));
    assert!(
        !text.lines().any(|line| line == "File"),
        "no File control: {text}"
    );
    let glass = rects_with_fill(&output, made_app::theme::BG_TERMINAL_GLASS);
    assert_eq!(
        glass.len(),
        1,
        "session/path primary state must keep exactly one terminal glass layer: {glass:?}"
    );
    assert!(
        glass[0].width() > 500.0 && glass[0].height() > 300.0,
        "the sole glass rect must be the terminal card: {glass:?}"
    );
    assert!(
        rects_with_fill(&output, made_app::theme::BG_TERMINAL).is_empty(),
        "primary terminal body and path chrome must not paint opaque BG_TERMINAL"
    );
    // Reselecting the file in the Explorer reopens the preview.
    headless.click(row);
    headless.pump_until(loaded);
    assert_eq!(
        headless.model.workspace(id).unwrap().left_surface(),
        LeftSurface::Preview
    );
}

#[test]
fn add_workspace_picker_has_only_close_and_close_or_escape_returns() {
    if isolated("add_workspace_picker_has_only_close_and_close_or_escape_returns") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "ctx", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    model.begin_new_workspace();
    let mut headless = Headless::new(model, 1100.0, 700.0);
    headless.render();
    let text = output_text(&headless.render());
    assert!(!text.contains("Back to"), "no Back action: {text}");
    assert!(!text.contains("Return to workspace"));
    assert!(
        headless
            .ctx
            .read_response(picker_control_id("back"))
            .is_none(),
        "the header has no Back control"
    );
    let close = headless.response(picker_control_id("close")).rect;
    assert!(close.width() >= 24.0 && close.height() >= 24.0);

    headless.press_key(egui::Key::Escape);
    assert!(!headless.model.is_picker());
    assert_eq!(headless.model.active_workspace_id(), Some(id));

    headless.model.begin_new_workspace();
    headless.render();
    headless.click(picker_control_id("close"));
    assert!(!headless.model.is_picker());
    assert_eq!(headless.model.active_workspace_id(), Some(id));
}

#[test]
fn picker_rows_and_launch_buttons_use_unified_states() {
    if isolated("picker_rows_and_launch_buttons_use_unified_states") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join("alpha")).unwrap();
    fs::create_dir(temp.path().join("beta")).unwrap();
    let mut picker = picker_headless(temp.path(), 900.0, 620.0);
    picker.model.picker_select(0).unwrap();
    let output = picker.render();
    let terminal = picker.response(launch_item("terminal")).rect;
    assert!(
        rects_with_fill(&output, made_app::theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.contains_rect(terminal)),
        "launch button rest fill must be BG_SELECTED"
    );

    let row_id = egui::Id::unique(("made-picker-row", 1));
    let row_rect = picker.response(row_id).rect;
    let hovered = picker.hover(row_id);
    assert!(
        rects_with_fill(&hovered, made_app::theme::BG_HOVER)
            .iter()
            .any(|rect| rect.intersects(row_rect)),
        "hovered picker row must use BG_HOVER"
    );

    let hovered = picker.hover(launch_item("terminal"));
    assert!(
        rects_with_fill(&hovered, made_app::theme::ACCENT_TINT)
            .iter()
            .any(|rect| rect.contains_rect(terminal)),
        "hovered launch button must use ACCENT_TINT"
    );
    let pressed = picker.press_hold(launch_item("terminal"));
    assert!(
        rects_with_fill(&pressed, made_app::theme::BG_HOVER)
            .iter()
            .any(|rect| rect.contains_rect(terminal)),
        "pressed launch button must use BG_HOVER"
    );
    picker.release(launch_item("terminal"));
}

#[test]
fn picker_rows_have_no_focus_outline_but_picker_controls_keep_focus_rings() {
    if isolated("picker_rows_have_no_focus_outline_but_picker_controls_keep_focus_rings") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    for name in ["alpha", "beta"] {
        fs::create_dir(temp.path().join(name)).unwrap();
    }
    let mut picker = picker_headless(temp.path(), 900.0, 620.0);
    picker.model.picker_select(0).unwrap();
    picker.render();
    let row_id = egui::Id::unique(("made-picker-row", 0));
    let selected_row = picker.response(row_id).rect;
    assert!(
        rects_with_fill(&picker.render(), made_app::theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.intersects(selected_row)),
        "selected picker row must keep the inset BG_SELECTED fill"
    );

    picker.focus(picker_list_id());
    let focused = picker.render();
    assert!(
        focus_ring_rects(&focused, selected_row).is_empty(),
        "selected picker row must not paint a focus outline: {:?}",
        focus_ring_rects(&focused, selected_row)
    );
    assert!(
        text_colors(&focused, "alpha", 400.0).contains(&made_app::theme::TEXT_PRIMARY),
        "selected picker row must keep primary text"
    );
    let row_rect = picker.response(row_id).rect;
    let label = text_rects(&focused, "alpha", 400.0)
        .into_iter()
        .find(|rect| rect.intersects(row_rect))
        .expect("selected picker label");
    assert!(
        (label.left() - (row_rect.left() + 24.0)).abs() < 1.0,
        "picker text must start 24px from the row edge: {label:?}"
    );
    assert!(
        (label.center().y - row_rect.center().y).abs() < 0.75,
        "picker label must be vertically centered: {label:?} vs {row_rect:?}"
    );
    let marker = path_shapes(&focused)
        .into_iter()
        .filter(|path| {
            path.points.len() == 3
                && !path.closed
                && path.fill == egui::Color32::TRANSPARENT
                && path.stroke.color
                    == egui::epaint::ColorMode::Solid(made_app::theme::TEXT_SECONDARY)
        })
        .find(|path| row_rect.contains(path_center(path)))
        .expect("selected row paints the stroked TEXT_SECONDARY chevron");
    let marker_rect = egui::Rect::from_points(&marker.points);
    assert!(
        (marker_rect.center().x - (row_rect.left() + 12.0)).abs() < 1.5,
        "picker 16px icon slot center must sit 12px from the row edge: {marker_rect:?}"
    );
    assert!(
        (marker_rect.center().y - label.center().y).abs() < 0.75,
        "picker chevron must share the label's optical center: {marker_rect:?} vs {label:?}"
    );

    let current = picker.response(launch_item("terminal")).rect;
    picker.focus(launch_item("terminal"));
    let button_focused = picker.render();
    assert!(
        !focus_ring_rects(&button_focused, current).is_empty(),
        "picker buttons must keep their visible focus ring"
    );
}

#[test]
fn picker_click_expands_tree_keeps_ancestors_and_updates_target() {
    if isolated("picker_click_expands_tree_keeps_ancestors_and_updates_target") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    fs::create_dir_all(root.join("alpha/nested")).unwrap();
    fs::create_dir(root.join("beta")).unwrap();
    fs::write(root.join("not-a-folder.txt"), "x").unwrap();
    let alpha = fs::canonicalize(root.join("alpha")).unwrap();
    let root = fs::canonicalize(&root).unwrap();
    let mut picker = picker_headless(&root, 900.0, 620.0);
    picker.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    picker.render();
    let row_id = egui::Id::unique(("made-picker-row", 0));
    picker.click(row_id);

    let current = picker.model.launch().picker().expect("picker remains");
    assert_eq!(
        current.current_dir(),
        root,
        "expanding must not replace the root rows"
    );
    assert_eq!(current.selection(), Some(0));
    assert_eq!(current.path_target(), alpha);
    assert_eq!(
        current
            .rows()
            .iter()
            .map(|row| (row.name(), row.depth(), row.expanded()))
            .collect::<Vec<_>>(),
        vec![("alpha", 0, true), ("nested", 1, false), ("beta", 0, false)]
    );
    assert!(picker.model.is_picker());
    assert_eq!(picker.model.surfaces(), Surfaces::Picker);
    assert!(picker.model.workbench().is_none());
    assert_eq!(picker.model.workspace_count(), 0);
    assert!(!picker.model.start_pending());
    assert_eq!(
        picker_current_target(&picker.model),
        Some(alpha.display().to_string()),
        "the clicked folder must be the current target"
    );

    let output = picker.render();
    let text = output_text(&output);
    assert!(text.contains("nested"), "child rows must be listed: {text}");
    let nested_row = picker
        .response(egui::Id::unique(("made-picker-row", 1)))
        .rect;
    let nested_label = text_rects(&output, "nested", 500.0)
        .into_iter()
        .find(|rect| rect.intersects(nested_row))
        .expect("nested label");
    assert!(
        (nested_label.left() - (nested_row.left() + 24.0 + 14.0)).abs() < 1.0,
        "depth-1 label must indent 14px: {nested_label:?} vs {nested_row:?}"
    );
    let nested_marker = path_shapes(&output)
        .into_iter()
        .filter(|path| path.points.len() == 3)
        .find(|path| nested_row.contains(path_center(path)))
        .expect("nested disclosure marker");
    assert!(
        (path_center(&nested_marker).x - (nested_row.left() + 12.0 + 14.0)).abs() < 1.5,
        "depth-1 marker must indent 14px"
    );
    let selected_row = picker.response(row_id).rect;
    assert!(
        rects_with_fill(&output, made_app::theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.intersects(selected_row)),
        "the clicked folder row must stay selected"
    );
    let list_rect = picker.response(picker_list_id()).rect;
    assert!(
        focus_ring_rects(&output, list_rect).is_empty(),
        "pointer focus in the picker must not paint a row or container outline: {:?}",
        focus_ring_rects(&output, list_rect)
    );
    let chip = picker.response(picker_path_id()).rect;
    assert!(
        rects_with_fill(&output, made_app::theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.intersects(chip)),
        "the path chip must use the selected row target: {chip:?}"
    );
    let hovered =
        output_text(&picker.hover_until_text(picker_path_id(), &alpha.display().to_string()));
    assert!(
        hovered.contains(&alpha.display().to_string()),
        "the path chip tooltip must expose the selected row path: {hovered}"
    );

    picker.advance(0.4);
    picker.click(egui::Id::unique(("made-picker-row", 1)));
    let nested_target = picker.model.launch().picker().expect("picker remains");
    assert_eq!(nested_target.selection(), Some(1));
    assert_eq!(
        nested_target.path_target(),
        fs::canonicalize(root.join("alpha/nested")).unwrap()
    );
    let nested = fs::canonicalize(root.join("alpha/nested"))
        .unwrap()
        .display()
        .to_string();
    let hovered = output_text(&picker.hover_until_text(picker_path_id(), &nested));
    assert!(
        hovered.contains(&nested),
        "the path chip must follow the selected child row: {hovered}"
    );

    picker.advance(0.4);
    picker.click(row_id);
    let collapsed = picker.model.launch().picker().expect("picker remains");
    assert_eq!(
        collapsed.current_dir(),
        root,
        "collapsing must not re-root the picker"
    );
    assert_eq!(collapsed.selection(), Some(0));
    assert!(!collapsed.rows()[0].expanded());
    assert_eq!(
        collapsed
            .rows()
            .iter()
            .map(|row| row.name())
            .collect::<Vec<_>>(),
        vec!["alpha", "beta"],
        "collapsing removes only the expanded subtree"
    );
    assert_eq!(collapsed.path_target(), alpha);
}

#[test]
fn picker_keyboard_tree_navigation_and_confirmation() {
    if isolated("picker_keyboard_tree_navigation_and_confirmation") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    fs::create_dir_all(root.join("alpha/nested/deep")).unwrap();
    fs::create_dir(root.join("beta")).unwrap();
    let root = fs::canonicalize(&root).unwrap();

    let mut confirm_root = picker_headless(&root, 900.0, 620.0);
    confirm_root.focus(picker_list_id());
    confirm_root.press_key_with_modifiers(egui::Key::Enter, egui::Modifiers::COMMAND);
    assert!(
        !confirm_root.model.is_picker(),
        "Ctrl/Cmd+Enter with no selection must confirm the root"
    );
    assert_eq!(
        confirm_root.model.launch().explorer_root(),
        Some(root.as_path())
    );

    let mut tree = picker_headless(&root, 900.0, 620.0);
    tree.focus(picker_list_id());
    tree.press_key(egui::Key::ArrowDown);
    assert_eq!(
        tree.model.launch().picker().unwrap().selection(),
        Some(0),
        "the first Down from no selection must select the first row"
    );
    tree.press_key(egui::Key::ArrowRight);
    let expanded = tree.model.launch().picker().unwrap();
    assert!(expanded.rows()[0].expanded());
    assert_eq!(expanded.path_target(), root.join("alpha"));
    tree.press_key(egui::Key::ArrowDown);
    assert_eq!(
        tree.model.launch().picker().unwrap().path_target(),
        root.join("alpha/nested")
    );
    let keyboard_selected = tree.render();
    let selected_rect = tree.response(egui::Id::unique(("made-picker-row", 1))).rect;
    assert!(
        rects_with_fill(&keyboard_selected, made_app::theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.intersects(selected_rect)),
        "keyboard selection must be visible on the child row"
    );
    tree.press_key(egui::Key::ArrowLeft);
    assert_eq!(
        tree.model.launch().picker().unwrap().path_target(),
        root.join("alpha"),
        "Left on a collapsed child selects its parent row"
    );
    tree.press_key(egui::Key::ArrowRight);
    assert_eq!(
        tree.model.launch().picker().unwrap().path_target(),
        root.join("alpha/nested"),
        "Right on an expanded folder selects its first child"
    );
    tree.press_key(egui::Key::Enter);
    assert!(
        tree.model
            .launch()
            .picker()
            .unwrap()
            .rows()
            .iter()
            .any(|row| row.name() == "deep"),
        "Enter expands the selected folder"
    );
    tree.press_key(egui::Key::Enter);
    assert!(
        !tree
            .model
            .launch()
            .picker()
            .unwrap()
            .rows()
            .iter()
            .any(|row| row.name() == "deep"),
        "Enter collapses the selected folder"
    );
    tree.press_key(egui::Key::ArrowRight);
    tree.press_key(egui::Key::ArrowRight);
    assert_eq!(
        tree.model.launch().picker().unwrap().path_target(),
        root.join("alpha/nested/deep"),
        "Right expands then selects the first child"
    );
    tree.press_key_with_modifiers(egui::Key::Enter, egui::Modifiers::COMMAND);
    assert!(
        !tree.model.is_picker(),
        "Ctrl/Cmd+Enter must confirm the selected tree row"
    );
    assert_eq!(
        tree.model.launch().explorer_root(),
        Some(root.join("alpha/nested/deep").as_path())
    );

    let mut enter = picker_headless(&root, 900.0, 620.0);
    enter.focus(picker_list_id());
    enter.press_key(egui::Key::ArrowDown);
    enter.press_key(egui::Key::Enter);
    assert!(enter.model.is_picker(), "Enter must only toggle expansion");
    assert!(enter
        .model
        .launch()
        .picker()
        .unwrap()
        .rows()
        .iter()
        .any(|row| row.name() == "nested"));
    enter.press_key(egui::Key::Enter);
    assert!(!enter
        .model
        .launch()
        .picker()
        .unwrap()
        .rows()
        .iter()
        .any(|row| row.name() == "nested"));
    assert_eq!(
        enter.model.launch().picker().unwrap().current_dir(),
        root,
        "Enter must not re-root or start a workspace"
    );

    let mut selected = picker_headless(&root, 900.0, 620.0);
    selected.focus(picker_list_id());
    selected.press_key(egui::Key::ArrowDown);
    selected.press_key(egui::Key::ArrowRight);
    selected.press_key(egui::Key::ArrowDown);
    assert_eq!(
        selected.model.launch().picker().unwrap().path_target(),
        root.join("alpha/nested")
    );
    selected.click(launch_item("terminal"));
    assert!(
        !selected.model.is_picker(),
        "Terminal must open the selected row"
    );
    assert_eq!(
        selected.model.launch().explorer_root(),
        Some(root.join("alpha/nested").as_path())
    );
    assert!(selected.model.start_pending());
    assert!(selected.model.workbench().is_none());
}

#[test]
fn picker_compact_keyboard_deep_leaf_keeps_ancestor_chain_visible() {
    if isolated("picker_compact_keyboard_deep_leaf_keeps_ancestor_chain_visible") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    fs::create_dir_all(root.join("alpha/nested/deep/leaf")).unwrap();
    fs::create_dir(root.join("alpha/sibling-inside")).unwrap();
    fs::create_dir(root.join("beta")).unwrap();
    fs::create_dir(root.join("gamma")).unwrap();
    let root = fs::canonicalize(&root).unwrap();
    let mut picker = picker_headless(&root, 720.0, 480.0);
    picker.focus(picker_list_id());
    picker.press_key(egui::Key::ArrowDown);
    picker.press_key(egui::Key::ArrowRight);
    picker.press_key(egui::Key::ArrowDown);
    picker.press_key(egui::Key::ArrowRight);
    picker.press_key(egui::Key::ArrowDown);
    picker.press_key(egui::Key::ArrowRight);
    picker.press_key(egui::Key::ArrowDown);
    picker.render();
    let output = picker.render();

    let model = picker.model.launch().picker().expect("picker remains");
    assert_eq!(
        model.path_target(),
        root.join("alpha/nested/deep/leaf"),
        "keyboard traversal must select the deep leaf"
    );
    assert_eq!(model.selection(), Some(3));
    let list_rect = picker.response(picker_list_id()).rect;
    for (index, name) in [(0, "alpha"), (1, "nested"), (2, "deep"), (3, "leaf")] {
        let row = picker
            .response(egui::Id::unique(("made-picker-row", index)))
            .rect;
        assert!(
            list_rect.intersects(row),
            "{name} row must remain visible in the compact list: {row:?} vs {list_rect:?}"
        );
    }
    let leaf_row = picker
        .response(egui::Id::unique(("made-picker-row", 3)))
        .rect;
    assert!(
        rects_with_fill(&output, made_app::theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.intersects(leaf_row)),
        "the selected leaf row must keep its fill"
    );
    assert!(
        focus_ring_rects(&output, list_rect).is_empty(),
        "the compact tree must not paint a row/container outline"
    );
}

#[test]
fn picker_double_click_toggles_once() {
    if isolated("picker_double_click_toggles_once") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    fs::create_dir_all(root.join("alpha/nested")).unwrap();
    let root = fs::canonicalize(&root).unwrap();
    let mut picker = picker_headless(&root, 900.0, 620.0);
    picker.render();
    picker.render();
    let row_id = egui::Id::unique(("made-picker-row", 0));
    let position = picker.response(row_id).rect.center();

    // First click expands/selects alpha. The second click is a genuine
    // double-click and must not collapse the same row again.
    picker.render_events_at(vec![egui::Event::PointerMoved(position)], 1.0);
    picker.render_events_at(vec![pointer_button(position, true)], 1.0);
    picker.render_events_at(vec![pointer_button(position, false)], 1.0);
    let after_first = picker.model.launch().picker().expect("picker remains");
    assert_eq!(after_first.current_dir(), root);
    assert!(after_first.rows()[0].expanded());
    assert_eq!(after_first.selection(), Some(0));
    assert!(after_first.rows().iter().any(|row| row.name() == "nested"));

    picker.render_events_at(vec![egui::Event::PointerMoved(position)], 1.05);
    picker.render_events_at(vec![pointer_button(position, true)], 1.1);
    picker.render_events_at(vec![pointer_button(position, false)], 1.1);
    let after_double = picker.model.launch().picker().expect("picker remains");
    assert_eq!(after_double.current_dir(), root);
    assert!(
        after_double.rows()[0].expanded(),
        "a double-click must not toggle the row twice"
    );
    assert!(after_double.rows().iter().any(|row| row.name() == "nested"));
    assert_eq!(after_double.selection(), Some(0));
    assert!(picker.model.is_picker());
    assert!(picker.model.workbench().is_none());
}

#[test]
fn picker_current_path_chip_is_selected_and_fits() {
    if isolated("picker_current_path_chip_is_selected_and_fits") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut start = temp.path().to_path_buf();
    for index in 0..5 {
        start.push(format!("segment-{index}-with-a-long-name"));
    }
    fs::create_dir_all(&start).unwrap();
    let full = fs::canonicalize(&start).unwrap().display().to_string();
    for (width, height) in [(1280.0, 800.0), (720.0, 480.0)] {
        let mut picker = picker_headless(&start, width, height);
        picker.ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0
        });
        let output = picker.render();
        let chip = picker.response(picker_path_id()).rect;
        let refresh = picker.response(picker_control_id("refresh")).rect;
        assert!(
            chip.left() > refresh.right(),
            "path chip must not overlap Up/Refresh at {width}x{height}: {chip:?} vs {refresh:?}"
        );
        let card = largest_rect(&output, made_app::theme::BG_CARD_GLASS).expect("picker card");
        assert!(
            card.contains_rect(chip),
            "path chip must stay inside the card at {width}x{height}: {chip:?} vs {card:?}"
        );
        let shape = rect_shapes(&output)
            .into_iter()
            .find(|shape| {
                shape.rect.contains_rect(chip)
                    && shape.rect.height() <= 26.0
                    && shape.fill == made_app::theme::BG_SELECTED
            })
            .unwrap_or_else(|| {
                panic!(
                    "address bar must use the inset BG_SELECTED fill: chip {chip:?} fills {:?}",
                    rects_with_fill(&output, made_app::theme::BG_SELECTED)
                )
            });
        assert_eq!(shape.corner_radius, egui::CornerRadius::same(4));
        assert_eq!(
            shape.stroke,
            egui::Stroke::NONE,
            "path chip must not paint a border"
        );
        assert!(
            text_colors(&output, "segment", 250.0).contains(&made_app::theme::TEXT_PRIMARY),
            "path chip text must be primary at {width}x{height}"
        );
        let hovered = output_text(&picker.hover_until_text(picker_path_id(), &full));
        assert!(
            hovered.contains(&full),
            "path chip must keep the full-path tooltip at {width}x{height}: {hovered}"
        );
    }
}

#[test]
fn picker_up_reroots_list_to_top_and_clears_tree_state() {
    if isolated("picker_up_reroots_list_to_top_and_clears_tree_state") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("parent");
    let root = parent.join("root");
    fs::create_dir_all(&root).unwrap();
    for index in 0..40 {
        fs::create_dir(root.join(format!("dir-{index:02}"))).unwrap();
        fs::create_dir(parent.join(format!("sibling-{index:02}"))).unwrap();
    }
    for index in 0..20 {
        fs::create_dir(root.join(format!("dir-20/child-{index:02}"))).unwrap();
    }
    let root = fs::canonicalize(&root).unwrap();
    let parent = fs::canonicalize(&parent).unwrap();
    let mut picker = picker_headless(&root, 900.0, 620.0);
    picker.render();
    picker.model.picker_select(20).unwrap();
    picker.render();
    picker.render();
    let target_row = egui::Id::unique(("made-picker-row", 20));
    assert!(
        picker.ctx.read_response(target_row).is_some(),
        "scroll-to-selection must expose the target row"
    );
    picker.click(target_row);
    let expanded = picker.model.launch().picker().expect("picker remains");
    assert!(expanded.rows()[20].expanded());
    assert!(expanded.rows().iter().any(|row| row.name() == "child-00"));
    let list_rect = picker.response(picker_list_id()).rect;
    let expanded_row = picker.response(target_row).rect;
    assert!(
        list_rect.intersects(expanded_row),
        "expanding must scroll the selected row into view: {expanded_row:?} vs {list_rect:?}"
    );

    picker.click(picker_control_id("up"));
    let rerooted = picker.model.launch().picker().expect("picker remains");
    assert_eq!(rerooted.current_dir(), parent);
    assert_eq!(rerooted.selection(), None);
    assert!(rerooted.rows().iter().all(|row| row.depth() == 0));
    assert!(rerooted.rows().iter().all(|row| !row.expanded()));

    let output = picker.render();
    let list_rect = picker.response(picker_list_id()).rect;
    let first_row = egui::Id::unique(("made-picker-row", 0));
    let first_rect = picker.response(first_row).rect;
    assert!(
        (first_rect.top() - list_rect.top()).abs() < 1.5,
        "the re-rooted list must start at the top: {first_rect:?} vs {list_rect:?}"
    );
    let text = output_text(&output);
    assert!(
        text.contains("sibling-00"),
        "the parent's first children must be rendered: {text}"
    );

    let mut backspace = picker_headless(&root, 900.0, 620.0);
    backspace.focus(picker_list_id());
    backspace.press_key(egui::Key::ArrowDown);
    backspace.press_key(egui::Key::Backspace);
    let keyed = backspace.model.launch().picker().expect("picker remains");
    assert_eq!(keyed.current_dir(), parent);
    assert_eq!(keyed.selection(), None);
    assert!(keyed.rows().iter().all(|row| row.depth() == 0));
}

#[test]
fn picker_close_without_workspace_falls_back_to_home() {
    if isolated("picker_close_without_workspace_falls_back_to_home") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join("alpha")).unwrap();
    let mut closed = picker_headless(temp.path(), 900.0, 620.0);
    closed.model.picker_select(0).unwrap();
    closed.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    let picker_output = closed.render();
    let text = output_text(&picker_output);
    assert!(
        !rects_with_fill(&picker_output, made_app::theme::BG_SELECTED).is_empty(),
        "selected picker row must keep its rounded background"
    );
    let terminal = closed.response(launch_item("terminal")).rect;
    assert!(
        !rect_shapes(&picker_output)
            .iter()
            .any(|rect| rect.rect == terminal && rect.stroke.width > 0.0),
        "the Terminal launch button must be borderless"
    );
    let row = closed
        .response(egui::Id::unique(("made-picker-row", 0)))
        .rect;
    let selected_row = rects_with_fill(&picker_output, made_app::theme::BG_SELECTED)
        .into_iter()
        .find(|rect| row.contains_rect(*rect))
        .expect("selected picker row");
    assert!(
        (row.height() - 24.0).abs() < 0.5,
        "folder rows are 24px high: {row:?}"
    );
    assert!((selected_row.height() - 22.0).abs() < 1.0);
    assert!(
        (selected_row.left() - row.left() - 4.0).abs() < 0.5,
        "4px inset"
    );
    assert_eq!(
        rect_shapes(&picker_output)
            .into_iter()
            .find(|shape| shape.rect == selected_row)
            .expect("selected picker row shape")
            .corner_radius,
        egui::CornerRadius::same(6)
    );
    assert!(
        !rects_with_fill(&picker_output, made_app::theme::ACCENT)
            .iter()
            .any(|rect| rect.width() <= 3.0 && rect.height() > 20.0),
        "selected picker row must not paint a left accent bar"
    );
    assert!(
        text.contains(made_app::theme::WORDMARK),
        "picker wordmark missing"
    );
    assert!(
        text.contains(made_app::APP_VERSION),
        "picker version missing"
    );
    let close = closed.response(picker_control_id("close"));
    assert!(
        close.rect.width() >= 24.0 && close.rect.height() >= 24.0,
        "picker close target below 24px: {:?}",
        close.rect
    );
    let hovered = output_text(&closed.hover_until_text(picker_control_id("close"), "Close"));
    assert!(
        hovered.contains("Close"),
        "picker close tooltip missing: {hovered}"
    );
    closed.click(picker_control_id("close"));
    assert!(!closed.model.is_picker(), "Close must dismiss the picker");
    assert_eq!(
        closed.model.launch().source(),
        WorkspaceSource::DefaultHome,
        "Close without a workspace must open the default home"
    );
    assert!(
        closed.model.launch().surfaces().has_terminal(),
        "home fallback must have a terminal surface"
    );
    assert!(closed.model.start_pending(), "home fallback must start");

    let mut escaped = picker_headless(temp.path(), 900.0, 620.0);
    escaped.render();
    escaped.press_key(egui::Key::Escape);
    assert!(!escaped.model.is_picker(), "Escape must dismiss the picker");
    assert_eq!(
        escaped.model.launch().source(),
        WorkspaceSource::DefaultHome,
        "Escape without a workspace must open the default home"
    );
    assert!(escaped.model.start_pending());
}

#[test]
fn session_detection_continues_without_session_ui_chrome() {
    if isolated("session_detection_continues_without_session_ui_chrome") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "sessions", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    wait_explorer_ready(&mut headless, id);
    headless.render();
    assert!(
        headless
            .ctx
            .read_response(top_workspace_action_id(id, "sessions"))
            .is_none(),
        "no Sessions control is rendered"
    );
    assert!(headless
        .model
        .workspace(id)
        .unwrap()
        .session_map()
        .is_empty());

    let options = bridge_options(headless.model.workspace(id).unwrap()).expect("bridge options");
    let mut socket = connect(&options);
    send_state(&mut socket, 1, &root);
    service_bridge_heartbeat(socket);
    headless.pump_until(|model| !model.workspace(id).unwrap().session_map().is_empty());
    headless.render();
    assert_eq!(
        headless
            .model
            .workspace(id)
            .unwrap()
            .session_map()
            .rows()
            .len(),
        1,
        "session detection must keep populating the session map"
    );
    assert!(
        headless
            .ctx
            .read_response(top_workspace_action_id(id, "sessions"))
            .is_none(),
        "Sessions control stays absent when session data exists"
    );
    let explorer = headless
        .response(top_workspace_action_id(id, "explorer"))
        .rect;
    assert!(explorer.width() >= 24.0);
    assert!(
        headless
            .ctx
            .read_response(top_action_id("diagnostics"))
            .is_none(),
        "the header must not render a Diagnostics icon"
    );
    assert!(
        headless
            .ctx
            .read_response(top_action_id("ssh-servers"))
            .is_none(),
        "no Servidores SSH header action"
    );
    let text = output_text(&headless.render());
    for forbidden in [
        "No OpenCode sessions",
        "Open OpenCode in the terminal.",
        "Show OpenCode sessions",
        "Hide OpenCode sessions",
    ] {
        assert!(
            !text.contains(forbidden),
            "session UI chrome leaked {forbidden:?}: {text}"
        );
    }

    let beta = fixture_workspace(temp.path(), "sessions-beta", "beta.rs");
    let beta_id = open_workspace(&mut headless.model, &beta);
    wait_explorer_ready(&mut headless, beta_id);
    headless.render();
    assert_eq!(headless.model.active_workspace_id(), Some(beta_id));
    assert!(headless
        .model
        .workspace(beta_id)
        .unwrap()
        .session_map()
        .is_empty());
    assert!(
        headless
            .ctx
            .read_response(top_workspace_action_id(beta_id, "sessions"))
            .is_none(),
        "another workspace must not inherit session data or a Sessions control"
    );
    assert_eq!(
        headless
            .model
            .workspace(id)
            .unwrap()
            .session_map()
            .rows()
            .len(),
        1,
        "the first workspace keeps its detected session"
    );
}

#[test]
fn compact_layout_keeps_essential_controls_inside_the_window() {
    if isolated("compact_layout_keeps_essential_controls_inside_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "compact", "file.txt");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 720.0, 480.0);
    wait_explorer_ready(&mut headless, id);
    let output = headless.render();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 480.0));
    let open_folder = headless.response(top_action_id("open-folder"));
    assert!(
        screen.contains_rect(open_folder.rect),
        "open-folder control is clipped: {:?}",
        open_folder.rect
    );
    assert!(open_folder.rect.width() >= 24.0 && open_folder.rect.height() >= 24.0);
    assert!(
        headless
            .ctx
            .read_response(top_action_id("diagnostics"))
            .is_none(),
        "the header must not render a Diagnostics icon"
    );
    let wordmark = headless.response(made_app::theme::wordmark_id());
    assert!(
        screen.contains_rect(wordmark.rect),
        "wordmark trigger is clipped: {:?}",
        wordmark.rect
    );
    assert!(wordmark.rect.width() >= 24.0 && wordmark.rect.height() >= 24.0);
    {
        let response = headless.response(top_workspace_action_id(id, "explorer"));
        assert!(
            screen.contains_rect(response.rect),
            "explorer control is clipped: {:?}",
            response.rect
        );
        assert!(response.rect.width() >= 24.0 && response.rect.height() >= 24.0);
    }
    let tab = headless.response(workspace_tab_id(id));
    assert!(
        screen.contains_rect(tab.rect),
        "tab clipped: {:?}",
        tab.rect
    );
    let explorer_card = largest_rect(&output, made_app::theme::BG_CARD_GLASS).unwrap();
    assert!(
        (explorer_card.height() - 442.0).abs() < 2.0,
        "compact explorer must fill main height: {explorer_card:?}"
    );
    assert!(
        (explorer_card.width() - 288.0).abs() < 2.0,
        "compact explorer default width: {explorer_card:?}"
    );
}

#[test]
fn picker_focused_buttons_own_enter_and_list_keys_navigate_only_from_the_list() {
    if isolated("picker_focused_buttons_own_enter_and_list_keys_navigate_only_from_the_list") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let temp_root = temp.path().canonicalize().unwrap();
    let alpha = temp_root.join("alpha");
    fs::create_dir(&alpha).unwrap();

    let mut up = picker_headless(&alpha, 900.0, 620.0);
    up.render();
    up.focus(picker_control_id("up"));
    up.press_key(egui::Key::Enter);
    assert_eq!(up.model.launch().picker().unwrap().current_dir(), temp_root);
    assert!(up.model.is_picker());

    let mut refresh = picker_headless(&temp_root, 900.0, 620.0);
    refresh.render();
    let gamma = temp_root.join("gamma");
    fs::create_dir(&gamma).unwrap();
    refresh.focus(picker_control_id("refresh"));
    refresh.press_key(egui::Key::Enter);
    let refreshed = output_text(&refresh.render());
    assert!(
        refreshed.contains("gamma"),
        "refresh did not re-list: {refreshed}"
    );

    let mut backspace_button = picker_headless(&alpha, 900.0, 620.0);
    backspace_button.render();
    backspace_button.focus(picker_control_id("up"));
    backspace_button.press_key(egui::Key::Backspace);
    assert_eq!(
        backspace_button
            .model
            .launch()
            .picker()
            .unwrap()
            .current_dir(),
        temp_root,
        "Backspace must re-root even when a picker button has focus"
    );

    let mut list = picker_headless(&temp_root, 900.0, 620.0);
    list.render();
    list.focus(picker_list_id());
    list.press_key(egui::Key::ArrowDown);
    assert_eq!(list.model.launch().picker().unwrap().selection(), Some(0));
    list.press_key(egui::Key::Enter);
    let toggled = list.model.launch().picker().expect("picker remains");
    assert_eq!(
        toggled.current_dir(),
        temp_root,
        "Enter must not re-root the picker"
    );
    assert!(toggled.rows()[0].expanded());

    let mut button_switch = picker_headless(&temp_root, 900.0, 620.0);
    button_switch.render();
    button_switch.focus(picker_control_id("up"));
    button_switch.press_key(egui::Key::ArrowDown);
    assert_eq!(
        button_switch.model.launch().picker().unwrap().selection(),
        None,
        "a focused button must not let global arrows move the list"
    );

    let mut selected = picker_headless(&temp_root, 900.0, 620.0);
    selected.model.picker_select(0).unwrap();
    selected.render();
    selected.focus(launch_item("terminal"));
    selected.press_key(egui::Key::Enter);
    assert!(!selected.model.is_picker());
    assert_eq!(
        selected.model.launch().explorer_root(),
        Some(alpha.as_path())
    );

    let mut current = picker_headless(&temp_root, 900.0, 620.0);
    current.render();
    current.focus(launch_item("terminal"));
    current.press_key(egui::Key::Enter);
    assert!(!current.model.is_picker());
    assert_eq!(
        current.model.launch().explorer_root(),
        Some(temp_root.as_path())
    );
}

#[test]
fn picker_virtualizes_thousands_of_entries() {
    if isolated("picker_virtualizes_thousands_of_entries") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    for index in 0..3_000 {
        fs::create_dir(temp.path().join(format!("folder-{index:04}"))).unwrap();
    }
    let mut headless = picker_headless(temp.path(), 720.0, 480.0);
    let first = headless.render_once();
    let first_time = headless.started.elapsed();
    let second = headless.render_once();
    let second_time = headless.started.elapsed().saturating_sub(first_time);
    assert!(
        text_shape_count(&first) < 100,
        "picker rendered too many rows: {} text shapes",
        text_shape_count(&first)
    );
    assert_eq!(text_shape_count(&first), text_shape_count(&second));
    assert!(
        first_time < Duration::from_secs(2) && second_time < Duration::from_secs(1),
        "picker frames were slow: first={first_time:?} second={second_time:?}"
    );
    let text = output_text(&first);
    assert!(text.contains("folder-0000"));
    assert!(
        !text.contains("folder-0500"),
        "off-screen rows inside the cap must not be rendered"
    );
    assert!(text.contains("more are not listed"));
    let picker = headless.model.launch().picker().unwrap();
    assert_eq!(
        picker.entries().len(),
        made_app::workspace_picker::MAX_PICKER_ENTRIES
    );
    assert_eq!(
        picker.truncated_entries(),
        3_000 - made_app::workspace_picker::MAX_PICKER_ENTRIES
    );
    headless.model.picker_select(2).unwrap();
    let selected_text = output_text(&headless.render());
    assert!(selected_text.contains("folder-0002"));
    headless.focus(picker_list_id());
    headless.press_key(egui::Key::ArrowDown);
    assert_eq!(
        headless.model.launch().picker().unwrap().selection(),
        Some(3)
    );
    headless.press_key(egui::Key::ArrowUp);
    assert_eq!(
        headless.model.launch().picker().unwrap().selection(),
        Some(2)
    );
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 480.0));
    let list_rect = headless.response(picker_list_id()).rect;
    assert!(
        list_rect.height() >= 4.0 * 24.0,
        "the compact tree must keep at least four rows: {}",
        list_rect.height()
    );
    for id in [
        picker_control_id("up"),
        picker_control_id("refresh"),
        launch_item("terminal"),
    ] {
        let rect = headless.response(id).rect;
        assert!(
            screen.contains_rect(rect),
            "{id:?} control clipped: {rect:?}"
        );
    }
}

#[test]
fn launch_bar_names_the_target_and_empty_folders_launch() {
    if isolated("launch_bar_names_the_target_and_empty_folders_launch") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join("alpha")).unwrap();
    let mut picker = picker_headless(temp.path(), 720.0, 480.0);
    let output = picker.render();
    let text = output_text(&output);
    assert!(text.contains("Launch in"), "{text}");
    assert!(text.contains("Terminal"), "{text}");
    for retired in ["Use current folder", "Open selected folder"] {
        assert!(!text.contains(retired), "{retired} is retired: {text}");
    }
    let root = temp.path().canonicalize().unwrap();
    assert_eq!(
        picker_current_target(&picker.model),
        Some(root.display().to_string())
    );
    picker.model.picker_select(0).unwrap();
    picker.render();
    assert_eq!(
        picker_current_target(&picker.model),
        Some(root.join("alpha").display().to_string()),
        "the launch target follows the selected row"
    );

    let empty = tempfile::tempdir().unwrap();
    let mut empty_picker = picker_headless(empty.path(), 720.0, 480.0);
    empty_picker.render();
    assert_eq!(
        empty_picker.model.launch().picker().unwrap().selection(),
        None
    );
    empty_picker.focus(launch_item("terminal"));
    empty_picker.press_key(egui::Key::Enter);
    assert!(!empty_picker.model.is_picker());
    assert_eq!(
        empty_picker.model.launch().explorer_root(),
        Some(empty.path().canonicalize().unwrap().as_path())
    );
}

fn grok_home_dir() -> PathBuf {
    let dir = PathBuf::from(std::env::var_os("HOME").expect("isolated home")).join(".grok");
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_grok_inventory(rows: &[Value]) {
    fs::write(
        grok_home_dir().join("active_sessions.json"),
        serde_json::to_string(rows).unwrap(),
    )
    .unwrap();
}

fn append_grok_hook(line: &Value) {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(grok_home_dir().join("made-grok-status.jsonl"))
        .unwrap();
    writeln!(file, "{}", serde_json::to_string(line).unwrap()).unwrap();
}

#[test]
fn grok_tab_paints_working_attention_and_idle_dots_with_grok_build() {
    if isolated("grok_tab_paints_working_attention_and_idle_dots_with_grok_build") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "project-alpha", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    let pid = headless
        .model
        .workspace(id)
        .and_then(Workbench::terminal)
        .and_then(made_app::TerminalPane::pid)
        .expect("shell pid");
    let row = |session_id: &str, opened_at: &str| {
        json!({
            "pid": pid,
            "session_id": session_id,
            "cwd": "/tmp/made-grok-missing",
            "opened_at": opened_at
        })
    };
    write_grok_inventory(&[
        row("work", "2024-01-01T00:00:01Z"),
        row("ask", "2024-01-01T00:00:02Z"),
        row("idle", "2024-01-01T00:00:03Z"),
    ]);
    append_grok_hook(&json!({
        "sessionId": "history",
        "cwd": "/tmp/made-grok-history",
        "event": "UserPromptSubmit",
        "status": "working"
    }));
    // The first read skips lines already on disk. Later lines are the live ones.
    headless.render();

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        headless.render();
        let tab = headless.response(workspace_tab_id(id)).rect;
        if !tab_session_dots(&headless.render(), tab).is_empty() || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let idle_output = headless.render();
    let tab = headless.response(workspace_tab_id(id)).rect;
    assert_status_dot(
        &idle_output,
        tab,
        made_app::theme::TEXT_TERTIARY,
        "inventory-only sessions are idle",
    );

    append_grok_hook(&json!({
        "sessionId": "work",
        "cwd": "/tmp/made-grok-missing",
        "event": "UserPromptSubmit",
        "status": "working"
    }));
    append_grok_hook(&json!({
        "sessionId": "ask",
        "cwd": "/tmp/made-grok-missing",
        "event": "PreToolUse",
        "status": "attention"
    }));
    append_grok_hook(&json!({
        "sessionId": "idle",
        "cwd": "/tmp/made-grok-missing",
        "event": "SessionStart",
        "status": "idle"
    }));
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(id)).rect;
    assert_status_dot(
        &output,
        tab,
        made_app::theme::WARNING,
        "working, attention and idle",
    );
    let label = text_rects(&output, "Grok Build", 55.0)
        .into_iter()
        .find(|rect| tab.contains_rect(*rect))
        .expect("an open Grok tab must be labeled Grok Build");
    assert!(
        (label.left() - (tab.left() + 10.0 + 22.0)).abs() < 1.0,
        "the label follows the 16px icon and its 6px gap: {label:?} in {tab:?}"
    );
    assert!(
        text_rects(&output, "project-alpha", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "an open Grok tab must not keep the folder label"
    );
    assert!(
        text_rects(&output, "OpenCode", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "a Grok tab must not take the OpenCode label"
    );
    let grok_image = painted_images(&output)
        .into_iter()
        .find(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && tab.contains_rect(image.rect)
                && image.rect.right() <= label.left() - 1.0
        })
        .expect("an open Grok tab must paint grok.svg in the 16px leading slot");
    let grok_px = (output.pixels_per_point * grok_image.rect.size()).round();
    assert_eq!(
        grok_image.texture,
        embedded_svg_texture(
            &headless.ctx,
            "bytes://grok.svg",
            include_bytes!("../assets/grok.svg"),
            grok_px.x as u32,
            grok_px.y as u32,
        ),
        "the tab's 16px image must match grok.svg bytes"
    );
    assert_eq!(
        grok_image.tint,
        egui::Color32::WHITE,
        "the Grok mark keeps its shipped colors"
    );
    assert!(
        (grok_image.rect.center().x - (tab.left() + 10.0 + 8.0)).abs() < 1.0
            && (grok_image.rect.center().y - tab.center().y).abs() < 1.0,
        "grok.svg must be centered in the leading slot: {:?}",
        grok_image.rect
    );
    assert!(
        !rect_shapes(&output).into_iter().any(|shape| {
            (shape.rect.width() - 14.0).abs() < 0.75
                && (shape.rect.height() - 11.0).abs() < 0.75
                && tab.contains_rect(shape.rect)
                && shape.rect.right() <= label.left() - 2.0
        }),
        "an open Grok tab must not keep the terminal glyph"
    );

    let path = root.display().to_string();
    let hovered = output_text(&headless.hover_until_text(workspace_tab_id(id), "Needs attention"));
    assert!(
        !hovered.contains("Sessions:"),
        "the tooltip says only the most urgent status: {hovered}"
    );
    assert!(
        hovered.contains(&path),
        "a Grok Build tab names its folder: {hovered}"
    );

    append_grok_hook(&json!({
        "sessionId": "ask",
        "cwd": "/tmp/made-grok-missing",
        "event": "SessionEnd",
        "status": "idle"
    }));
    std::thread::sleep(Duration::from_millis(1100));
    // Off the tab, whose close glyph would hide the dot.
    headless.render_events(vec![egui::Event::PointerMoved(egui::pos2(
        4.0,
        headless.height - 4.0,
    ))]);
    headless.advance(0.3);
    let ended = headless.render();
    let tab = headless.response(workspace_tab_id(id)).rect;
    assert_status_dot(
        &ended,
        tab,
        made_app::theme::ACCENT,
        "session end removes that session and inventory must not put it back",
    );
    assert!(
        text_rects(&ended, "Grok Build", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "a tab that still has Grok sessions stays labeled Grok Build"
    );
    append_grok_hook(&json!({
        "sessionId": "idle",
        "cwd": "/tmp/made-grok-missing",
        "event": "StopFailure",
        "status": "error"
    }));
    let parallel = headless.render();
    let tab = headless.response(workspace_tab_id(id)).rect;
    assert_status_dot(
        &parallel,
        tab,
        made_app::theme::WARNING,
        "the idle session failed",
    );

    append_grok_hook(&json!({
        "sessionId": "work",
        "cwd": "/tmp/made-grok-missing",
        "event": "SessionEnd",
        "status": "idle"
    }));
    append_grok_hook(&json!({
        "sessionId": "idle",
        "cwd": "/tmp/made-grok-missing",
        "event": "SessionEnd",
        "status": "idle"
    }));
    std::thread::sleep(Duration::from_millis(1100));
    let closed = headless.render();
    let tab = headless.response(workspace_tab_id(id)).rect;
    assert!(
        tab_session_dots(&closed, tab).is_empty(),
        "ending every Grok session removes the dots"
    );
    let folder = text_rects(&closed, "project-alpha", 55.0)
        .into_iter()
        .find(|rect| tab.contains_rect(*rect))
        .expect("a closed Grok tab must return to the folder label");
    assert!(
        text_rects(&closed, "Grok Build", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "a closed Grok tab must not keep the Grok Build label"
    );
    assert!(
        !painted_images(&closed).into_iter().any(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && tab.contains_rect(image.rect)
        }),
        "a closed Grok tab must drop grok.svg"
    );
    let terminal_window = rect_shapes(&closed)
        .into_iter()
        .find(|shape| {
            (shape.rect.width() - 14.0).abs() < 0.75
                && (shape.rect.height() - 11.0).abs() < 0.75
                && shape.stroke.color == made_app::theme::TEXT_PRIMARY
                && tab.contains_rect(shape.rect)
                && shape.rect.right() <= folder.left() - 2.0
        })
        .map(|shape| shape.rect)
        .expect("terminal glyph in the 16px leading slot");
    assert!(
        (terminal_window.center().x - (tab.left() + 10.0 + 8.0)).abs() < 1.0,
        "the terminal glyph must return to the leading slot: {terminal_window:?}"
    );
    let restored = output_text(&headless.hover_until_text(workspace_tab_id(id), &path));
    assert!(
        restored.contains(&path),
        "the folder tab must restore its path tooltip: {restored}"
    );
}

#[cfg(unix)]
#[test]
fn running_grok_tui_shows_grok_build_before_a_session_and_reverts_on_exit() {
    if isolated("running_grok_tui_shows_grok_build_before_a_session_and_reverts_on_exit") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;

    let bin = PathBuf::from(std::env::var_os("HOME").expect("isolated home")).join("bin");
    let executable = bin.join("grok");
    fs::write(&executable, "#!/bin/sh\nexec sleep 60\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();

    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "project-alpha", "main.rs");
    let mut model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tuis([GROK]),
    );
    let shell_id = open_workspace(&mut model, &root);
    model
        .begin_tui_workspace_in(
            GROK,
            &PathBuf::from(std::env::var_os("HOME").expect("isolated home")),
        )
        .expect("grok tab");
    model.ensure_workbench();
    let grok_id = model.active_workspace_id().expect("grok tab");
    assert_ne!(grok_id, shell_id);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    headless.pump_until(|model| {
        model
            .workspace(grok_id)
            .and_then(Workbench::terminal)
            .is_some_and(made_app::TerminalPane::is_running)
    });
    headless.render();
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(grok_id)).rect;
    let label = text_rects(&output, "Grok Build", 55.0)
        .into_iter()
        .find(|rect| tab.contains_rect(*rect))
        .expect("a running Grok TUI must be labeled Grok Build before any session");
    let folder = {
        let workbench = headless.model.workspace(grok_id).unwrap();
        workbench
            .launch_plan()
            .map(|plan| plan.workspace.display_name().to_owned())
            .unwrap_or_else(|| {
                workbench
                    .shell_cwd()
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Workspace".to_owned())
            })
    };
    let path = headless
        .model
        .workspace(grok_id)
        .unwrap()
        .shell_cwd()
        .display()
        .to_string();
    assert_ne!(folder, "Grok Build");
    assert!(
        text_rects(&output, &folder, 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "a running Grok TUI must not keep the folder label {folder}"
    );
    let grok_image = painted_images(&output)
        .into_iter()
        .find(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && tab.contains_rect(image.rect)
                && image.rect.right() <= label.left() - 1.0
        })
        .expect("a running Grok TUI must paint grok.svg before any session");
    let grok_px = (output.pixels_per_point * grok_image.rect.size()).round();
    assert_eq!(
        grok_image.texture,
        embedded_svg_texture(
            &headless.ctx,
            "bytes://grok.svg",
            include_bytes!("../assets/grok.svg"),
            grok_px.x as u32,
            grok_px.y as u32,
        ),
        "the leading slot must use grok.svg"
    );
    headless.hover(workspace_tab_id(grok_id));
    headless.advance(0.2);
    let no_session = output_text(&headless.render());
    assert!(
        no_session.contains(&path) && !no_session.contains("Sessions:"),
        "a Grok Build tab with no sessions names its folder: {no_session}"
    );

    let pid = headless
        .model
        .workspace(grok_id)
        .and_then(Workbench::terminal)
        .and_then(made_app::TerminalPane::pid)
        .expect("grok pid");
    let status = std::process::Command::new("kill")
        .arg(pid.to_string())
        .status()
        .expect("kill grok");
    assert!(status.success(), "the running Grok child must be stoppable");
    headless.pump_until(|model| {
        !model
            .workspace(grok_id)
            .and_then(Workbench::terminal)
            .is_some_and(made_app::TerminalPane::is_running)
    });
    let closed = headless.render();
    let tab = headless.response(workspace_tab_id(grok_id)).rect;
    let folder_label = text_rects(&closed, &folder, 55.0)
        .into_iter()
        .find(|rect| tab.contains_rect(*rect))
        .expect("an exited Grok TUI with no sessions must return to the folder label");
    assert!(
        text_rects(&closed, "Grok Build", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "an exited Grok TUI must drop the Grok Build label"
    );
    assert!(
        !painted_images(&closed).into_iter().any(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && tab.contains_rect(image.rect)
        }),
        "an exited Grok TUI must drop grok.svg"
    );
    let terminal_window = rect_shapes(&closed)
        .into_iter()
        .find(|shape| {
            (shape.rect.width() - 14.0).abs() < 0.75
                && (shape.rect.height() - 11.0).abs() < 0.75
                && shape.stroke.color == made_app::theme::TEXT_PRIMARY
                && tab.contains_rect(shape.rect)
                && shape.rect.right() <= folder_label.left() - 2.0
        })
        .map(|shape| shape.rect)
        .expect("terminal glyph after Grok exits");
    assert!(
        (terminal_window.center().x - (tab.left() + 10.0 + 8.0)).abs() < 1.0,
        "the terminal glyph must return to the leading slot: {terminal_window:?}"
    );
    let restored = output_text(&headless.hover_until_text(workspace_tab_id(grok_id), &path));
    assert!(
        restored.contains(&path),
        "the folder tab must restore its path tooltip: {restored}"
    );
}

#[test]
fn an_opencode_tab_keeps_its_dots_and_root_when_grok_events_arrive() {
    if isolated("an_opencode_tab_keeps_its_dots_and_root_when_grok_events_arrive") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "opencode-owned", "main.rs");
    let grok_dir = temp.path().join("grok-dir");
    fs::create_dir(&grok_dir).unwrap();
    let grok_dir = grok_dir.canonicalize().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    let options = bridge_options(headless.model.workspace(id).unwrap()).expect("bridge options");
    let mut socket = connect(&options);
    headless.pump_until(|model| model.workspace(id).unwrap().is_connected());
    send_sessions_state(
        &mut socket,
        1,
        &root,
        &[
            ("busy-session", true, false),
            ("idle-session", false, false),
        ],
    );
    headless.pump_until(|model| model.workspace(id).unwrap().session_map().rows().len() == 2);
    append_grok_hook(&json!({
        "sessionId": "grok-1",
        "cwd": grok_dir,
        "event": "UserPromptSubmit",
        "status": "attention"
    }));
    headless.render();
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(id)).rect;
    assert_status_dot(
        &output,
        tab,
        made_app::theme::ACCENT,
        "OpenCode ignores Grok events",
    );
    assert!(
        text_rects(&output, "Session 0", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "the connected tab stays labeled with its OpenCode session title"
    );
    assert!(
        text_rects(&output, "Grok Build", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "OpenCode must keep the tab when Grok sessions exist"
    );
    let opencode_icon = icon_named("opencode.svg");
    let icon_image = painted_images(&output)
        .into_iter()
        .find(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && tab.contains_rect(image.rect)
        })
        .expect("the connected tab must keep opencode.svg");
    assert_eq!(
        icon_image.texture,
        icon_texture(&headless.ctx, opencode_icon),
        "Grok sessions must not replace the OpenCode icon"
    );
    assert_eq!(
        headless.model.workspace(id).unwrap().explorer_root(),
        Some(root.as_path()),
        "Grok must not replace the OpenCode explorer root"
    );
}

fn menu_model(root: &Path, tuis: &[IntegrationRef]) -> (Headless, WorkspaceId) {
    let mut model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tuis(tuis.iter().copied()),
    );
    let id = open_workspace(&mut model, root);
    let mut headless = Headless::new(model, 1100.0, 700.0);
    wait_explorer_ready(&mut headless, id);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    (headless, id)
}

#[cfg(unix)]
#[test]
fn detection_does_not_launch_grok_or_block_shell_startup() {
    if isolated("detection_does_not_launch_grok_or_block_shell_startup") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;

    let home = PathBuf::from(std::env::var_os("HOME").expect("isolated home"));
    let session = home.join("grok-session");
    let bin = std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .next()
        .expect("isolated bin");
    let codex = bin.join("codex");
    std::fs::write(&codex, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    let grok = bin.join("grok");
    std::fs::write(
        &grok,
        format!(
            "#!/bin/sh\nif [ \"$1\" = plugin ]; then exit 0; fi\nprintf launched >> '{}'\n",
            session.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&grok, std::fs::Permissions::from_mode(0o755)).unwrap();

    let model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tui_detection(),
    );
    assert!(
        model.compatible_tuis().is_empty(),
        "detection must not block construction"
    );
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "shell", "main.rs");
    let mut model = model;
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1100.0, 700.0);
    wait_explorer_ready(&mut headless, id);
    assert!(
        headless
            .model
            .workspace(id)
            .and_then(Workbench::terminal)
            .is_some(),
        "the shell must start without waiting for TUI detection"
    );
    assert_eq!(
        headless.model.workspace(id).unwrap().terminal_target(),
        TerminalTarget::Shell,
        "detection must not replace a shell tab with Grok"
    );
    headless.pump_until(|model| model.compatible_tuis() == [CODEX, GROK, OPENCODE].as_slice());
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        headless.model.logic(&headless.ctx);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !session.exists(),
        "detection must not launch a grok session"
    );
    assert_eq!(headless.model.workspace_count(), 1);
}

#[cfg(unix)]
#[test]
fn explicit_grok_catalog_does_not_install_the_plugin() {
    if isolated("explicit_grok_catalog_does_not_install_the_plugin") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;

    let home = PathBuf::from(std::env::var_os("HOME").expect("isolated home"));
    let sentinel = home.join("grok-install");
    let bin = std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .next()
        .expect("isolated bin");
    let grok = bin.join("grok");
    std::fs::write(
        &grok,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 0\n",
            sentinel.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&grok, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("GROK_HOME", home.join("grok-home"));

    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "catalog", "main.rs");
    let (mut headless, _) = menu_model(&root, &[GROK]);
    headless.click(top_action_id("open-folder"));
    headless.render();
    assert!(headless.ctx.read_response(launch_item("grok")).is_some());
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        headless.model.logic(&headless.ctx);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !sentinel.exists(),
        "an explicit Grok catalog must not run grok plugin install"
    );
}

const GROK_DIAGNOSTIC_SENTENCES: [&str; 7] = [
    "Checking for Grok Build.",
    "Grok Build is not on PATH.",
    "Installing the Grok Build plugin.",
    "Grok Build session follow is ready.",
    "Grok Build is not running.",
    "Grok Build session-status hooks are unavailable.",
    "Grok Build plugin was not installed for this launch.",
];

const OPENCODE_DIAGNOSTIC_SENTENCE: &str = "OpenCode is not running.";
const OPENCODE_READY_SENTENCE: &str = "OpenCode session follow is ready.";
const OPENCODE_MISSING_SENTENCE: &str = "OpenCode is not on PATH.";
const OPENCODE_WITHDRAWN_SENTENCE: &str = "Optional OpenCode integration is inactive.";

struct HitText {
    rect: egui::Rect,
    clip: egui::Rect,
    text: String,
    color: egui::Color32,
}

fn hit_texts(output: &egui::FullOutput, needle: &str) -> Vec<HitText> {
    fn visit(shape: &egui::Shape, clip: egui::Rect, needle: &str, hits: &mut Vec<HitText>) {
        match shape {
            egui::Shape::Text(text) if text.galley.job.text.contains(needle) => {
                let color = text
                    .galley
                    .job
                    .sections
                    .first()
                    .map(|section| {
                        if section.format.color == egui::Color32::PLACEHOLDER {
                            text.fallback_color
                        } else {
                            section.format.color
                        }
                    })
                    .unwrap_or(text.fallback_color);
                hits.push(HitText {
                    rect: egui::Rect::from_min_size(text.pos, text.galley.size()),
                    clip,
                    text: text.galley.job.text.clone(),
                    color,
                });
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, clip, needle, hits);
                }
            }
            _ => {}
        }
    }
    let mut hits = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, clipped.clip_rect, needle, &mut hits);
    }
    hits
}

fn assert_grok_sentences_absent(text: &str) {
    for sentence in GROK_DIAGNOSTIC_SENTENCES {
        assert!(
            !text.contains(sentence),
            "Grok diagnostics leaked {sentence:?} in {text}"
        );
    }
    assert!(
        !text.contains(OPENCODE_DIAGNOSTIC_SENTENCE),
        "OpenCode diagnostics leaked before Show diagnostics: {text}"
    );
    for pill in ["○ inactive", "● ready", "! degraded"] {
        assert!(
            !text.contains(pill),
            "status pill leaked {pill:?} in {text}"
        );
    }
}

fn pill_beside(output: &egui::FullOutput, sentence: egui::Rect, pill_text: &str) -> HitText {
    let pills: Vec<HitText> = hit_texts(output, pill_text)
        .into_iter()
        .filter(|hit| hit.text == pill_text)
        .filter(|hit| hit.rect.center().x < sentence.left())
        .filter(|hit| (hit.rect.center().y - sentence.center().y).abs() < 14.0)
        .collect();
    assert_eq!(
        pills.len(),
        1,
        "expected one {pill_text:?} beside {sentence:?}"
    );
    pills.into_iter().next().expect("pill")
}

fn assert_pill_tint(output: &egui::FullOutput, center: egui::Pos2, tint: egui::Color32) {
    let matched = rects_with_fill(output, tint)
        .into_iter()
        .any(|rect| rect.contains(center) && (rect.height() - 20.0).abs() < 1.5);
    assert!(matched, "missing pill fill {tint:?} around {center:?}");
}

fn copied_diagnostics(output: &egui::FullOutput) -> String {
    output
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .expect("copy diagnostics command")
}

/// OpenCode row that belongs to the catalog currently offered.
///
/// An explicit list that includes OpenCode keeps the inactive not-running
/// sentence. A list that omits it is the not-on-PATH row.
fn opencode_row_for_catalog(
    headless: &Headless,
) -> (&'static str, &'static str, egui::Color32, egui::Color32) {
    if headless.model.compatible_tuis().contains(&OPENCODE) {
        (
            OPENCODE_DIAGNOSTIC_SENTENCE,
            "○ inactive",
            made_app::theme::TEXT_TERTIARY,
            made_app::theme::BG_ELEVATED,
        )
    } else {
        (
            OPENCODE_MISSING_SENTENCE,
            "× unsupported",
            made_app::theme::ERROR,
            made_app::theme::ERROR_TINT,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn assert_revealed_grok_row(
    output: &egui::FullOutput,
    headless: &Headless,
    id: WorkspaceId,
    folder: &str,
    sentence: &str,
    pill_text: &str,
    tone: egui::Color32,
    tint: egui::Color32,
) {
    let text = output_text(output);
    assert_eq!(
        text.matches(sentence).count(),
        1,
        "expected one {sentence:?} in {text}"
    );
    for other in GROK_DIAGNOSTIC_SENTENCES {
        if other != sentence {
            assert!(
                !text.contains(other),
                "{sentence:?} frame also showed {other:?}: {text}"
            );
        }
    }
    let (opencode_sentence, opencode_pill, opencode_tone, opencode_tint) =
        opencode_row_for_catalog(headless);
    assert_eq!(
        text.matches(opencode_sentence).count(),
        1,
        "OpenCode sentence changed: {text}"
    );

    let pane_id = headless.model.workspace(id).unwrap().pane_id();
    let window = headless
        .ctx
        .memory(|memory| memory.area_rect(egui::Id::unique(("made-about-window", pane_id))))
        .expect("about window");
    let mut sentences = hit_texts(output, sentence);
    sentences.retain(|hit| hit.text == sentence);
    assert_eq!(sentences.len(), 1, "expected one painted {sentence:?}");
    let hit = &sentences[0];
    assert!(
        window.expand(1.0).contains_rect(hit.rect),
        "Grok sentence is outside About: {:?} window {window:?}",
        hit.rect
    );
    // About overlays the terminal. The clip must belong to that window so the
    // header, tabs, explorer, and terminal did not paint the row.
    assert!(
        window.expand(1.0).contains_rect(hit.clip),
        "Grok sentence clip is not About: {:?} window {window:?}",
        hit.clip
    );

    let mut sections = hit_texts(output, "WORKSPACE");
    sections.retain(|hit| hit.text == "WORKSPACE");
    sections.sort_by(|left, right| left.rect.top().total_cmp(&right.rect.top()));
    let section = sections.first().expect("WORKSPACE section");
    assert!(
        hit.rect.bottom() <= section.rect.top() + 0.5,
        "Grok row must sit with the OpenCode pill, above the sectioned detail: {:?} vs {:?}",
        hit.rect,
        section.rect
    );

    let tab = headless.response(workspace_tab_id(id)).rect;
    assert!(
        !hit.rect.intersects(tab),
        "Grok sentence intersected the workspace tab"
    );
    let header_bottom =
        made_app::theme::Layout::for_window(headless.width, headless.height).content_top();
    assert!(
        hit.rect.top() >= header_bottom,
        "Grok sentence intersected the header: {:?} bottom {header_bottom}",
        hit.rect
    );
    let splitter = headless.response(explorer_splitter_id(pane_id)).rect;
    assert!(
        hit.rect.right() < splitter.left(),
        "Grok sentence intersected the explorer: {:?} splitter {:?}",
        hit.rect,
        splitter
    );
    assert!(
        hit_texts(output, folder)
            .iter()
            .any(|label| label.text == folder && tab.contains_rect(label.rect)),
        "the workspace tab label changed"
    );
    assert!(
        hit_texts(output, "Grok Build")
            .iter()
            .filter(|label| label.text == "Grok Build")
            .all(|label| !tab.intersects(label.rect)),
        "the Grok Build tab label changed"
    );

    let pill = pill_beside(output, hit.rect, pill_text);
    assert_eq!(pill.color, tone, "Grok pill {pill_text:?} tone");
    assert_pill_tint(output, pill.rect.center(), tint);
    assert!(
        window.expand(1.0).contains_rect(pill.rect),
        "Grok pill is outside About"
    );

    let opencode = hit_texts(output, opencode_sentence);
    let opencode = opencode
        .iter()
        .find(|hit| hit.text == opencode_sentence)
        .expect("OpenCode sentence");
    let opencode_pill = pill_beside(output, opencode.rect, opencode_pill);
    assert_eq!(opencode_pill.color, opencode_tone);
    assert_pill_tint(output, opencode_pill.rect.center(), opencode_tint);
    assert!(
        opencode.rect.bottom() <= section.rect.top() + 0.5,
        "OpenCode pill moved into the sectioned detail"
    );
}

fn expect_revealed_grok_row(
    headless: &mut Headless,
    id: WorkspaceId,
    tab_label: &str,
    sentence: &str,
    pill: &str,
    tone: egui::Color32,
    tint: egui::Color32,
) {
    let output = headless.render();
    assert_revealed_grok_row(&output, headless, id, tab_label, sentence, pill, tone, tint);
    assert_copied_diagnostics(headless, id, sentence);
}

fn assert_copied_diagnostics(headless: &mut Headless, id: WorkspaceId, sentence: &str) {
    let pane_id = headless.model.workspace(id).unwrap().pane_id().to_owned();
    let copied = copied_diagnostics(&headless.click(diagnostics_copy_id(&pane_id)));
    assert_eq!(
        copied.matches(sentence).count(),
        1,
        "copy missing or duplicated {sentence:?}: {copied}"
    );
    let (opencode_sentence, _, _, _) = opencode_row_for_catalog(headless);
    assert_eq!(
        copied.matches(opencode_sentence).count(),
        1,
        "OpenCode copy changed: {copied}"
    );
}

#[test]
fn grok_build_diagnostics_row_follows_detection_and_install() {
    if isolated("grok_build_diagnostics_row_follows_detection_and_install") {
        return;
    }
    // A bug that reached the real installer must not write the user's Grok home.
    std::env::remove_var("GROK_HOME");

    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "grok-diag", "main.rs");
    let mut model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tuis([OPENCODE]),
    );
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    assert!(
        headless
            .model
            .workspace(id)
            .and_then(Workbench::terminal)
            .is_some(),
        "an explicit catalog must not block the shell"
    );
    let chrome = output_text(&headless.render());
    assert_grok_sentences_absent(&chrome);
    let tab = headless.response(workspace_tab_id(id)).rect;
    assert!(
        hit_texts(&headless.render(), "grok-diag")
            .iter()
            .any(|hit| hit.text == "grok-diag" && tab.contains_rect(hit.rect)),
        "the shell tab label changed before diagnostics were revealed"
    );

    headless.click(made_app::theme::wordmark_id());
    let hidden = output_text(&headless.render());
    assert!(
        hidden.contains("Show diagnostics"),
        "About did not open: {hidden}"
    );
    assert_grok_sentences_absent(&hidden);

    let pane_id = headless.model.workspace(id).unwrap().pane_id().to_owned();
    headless.click(about_diagnostics_toggle_id(&pane_id));
    settle_about_animation(&mut headless);
    let revealed = headless.render();
    assert_revealed_grok_row(
        &revealed,
        &headless,
        id,
        "grok-diag",
        "Grok Build is not on PATH.",
        "○ inactive",
        made_app::theme::TEXT_TERTIARY,
        made_app::theme::BG_ELEVATED,
    );
    assert_copied_diagnostics(&mut headless, id, "Grok Build is not on PATH.");

    let inactive = (
        "○ inactive",
        made_app::theme::TEXT_TERTIARY,
        made_app::theme::BG_ELEVATED,
    );
    let degraded = (
        "! degraded",
        made_app::theme::WARNING,
        made_app::theme::WARNING_TINT,
    );
    let states = [
        (
            GrokDiagnosticsHold::Detecting,
            "Checking for Grok Build.",
            inactive.0,
            inactive.1,
            inactive.2,
        ),
        (
            GrokDiagnosticsHold::NotOnPath,
            "Grok Build is not on PATH.",
            inactive.0,
            inactive.1,
            inactive.2,
        ),
        (
            GrokDiagnosticsHold::Installing,
            "Installing the Grok Build plugin.",
            inactive.0,
            inactive.1,
            inactive.2,
        ),
        (
            GrokDiagnosticsHold::Installed,
            "Grok Build is not running.",
            inactive.0,
            inactive.1,
            inactive.2,
        ),
        (
            GrokDiagnosticsHold::AlreadyCurrent,
            "Grok Build is not running.",
            inactive.0,
            inactive.1,
            inactive.2,
        ),
        (
            GrokDiagnosticsHold::InstallFailed,
            "Grok Build session-status hooks are unavailable.",
            degraded.0,
            degraded.1,
            degraded.2,
        ),
    ];
    for (hold, sentence, pill, tone, tint) in states {
        grok::hold_diagnostics(&mut headless.model, hold);
        let output = headless.render();
        assert_revealed_grok_row(
            &output,
            &headless,
            id,
            "grok-diag",
            sentence,
            pill,
            tone,
            tint,
        );
        assert_copied_diagnostics(&mut headless, id, sentence);
    }

    let menu_root = fixture_workspace(temp.path(), "grok-menu", "main.rs");
    let mut menu_model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tuis([GROK]),
    );
    let menu_id = open_workspace(&mut menu_model, &menu_root);
    let mut menu = Headless::new(menu_model, 1280.0, 800.0);
    wait_explorer_ready(&mut menu, menu_id);
    assert!(
        menu.model
            .workspace(menu_id)
            .and_then(Workbench::terminal)
            .is_some(),
        "a Grok catalog must not block the shell or install before the menu opens"
    );
    menu.click(top_action_id("open-folder"));
    menu.render();
    let menu_output = menu.render();
    let grok_row = menu.response(launch_item("grok")).rect;
    let menu_labels: Vec<String> = hit_texts(&menu_output, "Grok")
        .into_iter()
        .filter(|hit| grok_row.intersects(hit.rect))
        .map(|hit| hit.text)
        .collect();
    assert!(
        menu_labels.iter().any(|label| label == "Grok Build"),
        "the Grok Build menu row changed: {menu_labels:?}"
    );
    assert!(
        menu_labels
            .iter()
            .all(|label| !GROK_DIAGNOSTIC_SENTENCES.contains(&label.as_str())),
        "the menu row shows a diagnostics sentence: {menu_labels:?}"
    );
    menu.press_key(egui::Key::Escape);
    menu.render();

    menu.click(made_app::theme::wordmark_id());
    let menu_pane = menu.model.workspace(menu_id).unwrap().pane_id().to_owned();
    menu.click(about_diagnostics_toggle_id(&menu_pane));
    settle_about_animation(&mut menu);
    for _ in 0..3 {
        let output = menu.render();
        assert_revealed_grok_row(
            &output,
            &menu,
            menu_id,
            "grok-menu",
            "Grok Build plugin was not installed for this launch.",
            "○ inactive",
            made_app::theme::TEXT_TERTIARY,
            made_app::theme::BG_ELEVATED,
        );
    }
    assert_copied_diagnostics(
        &mut menu,
        menu_id,
        "Grok Build plugin was not installed for this launch.",
    );
}

#[test]
fn grok_build_diagnostics_row_is_ready_only_while_grok_is_running_in_that_workspace() {
    if isolated("grok_build_diagnostics_row_is_ready_only_while_grok_is_running_in_that_workspace")
    {
        return;
    }
    // A bug that reached the real installer must not write the user's Grok home.
    std::env::remove_var("GROK_HOME");

    let temp = tempfile::tempdir().unwrap();
    let here = fixture_workspace(temp.path(), "grok-here", "main.rs");
    let there = fixture_workspace(temp.path(), "grok-there", "main.rs");
    let mut model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tuis([OPENCODE]),
    );
    let here_id = open_workspace(&mut model, &here);
    let there_id = open_workspace(&mut model, &there);
    assert!(model.switch_workspace(here_id));
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, here_id);
    wait_explorer_ready(&mut headless, there_id);
    assert!(
        headless
            .model
            .workspace(here_id)
            .and_then(Workbench::terminal)
            .is_some_and(|terminal| terminal.is_running()),
        "the shell must be alive before a running mark is applied"
    );
    assert_grok_sentences_absent(&output_text(&headless.render()));

    open_about_diagnostics(&mut headless, here_id);

    let inactive = (
        "○ inactive",
        made_app::theme::TEXT_TERTIARY,
        made_app::theme::BG_ELEVATED,
    );
    let ready = (
        "● ready",
        made_app::theme::SUCCESS,
        made_app::theme::SUCCESS_TINT,
    );
    let degraded = (
        "! degraded",
        made_app::theme::WARNING,
        made_app::theme::WARNING_TINT,
    );

    for hold in [
        GrokDiagnosticsHold::Installed,
        GrokDiagnosticsHold::AlreadyCurrent,
    ] {
        grok::hold_diagnostics(&mut headless.model, hold);
        grok::hold_workspace_running(&mut headless.model, there_id, GrokRunningHold::LivingTarget);
        grok::hold_workspace_running(&mut headless.model, here_id, GrokRunningHold::NotRunning);
        expect_revealed_grok_row(
            &mut headless,
            here_id,
            "grok-here",
            "Grok Build is not running.",
            inactive.0,
            inactive.1,
            inactive.2,
        );

        grok::hold_workspace_running(&mut headless.model, there_id, GrokRunningHold::NotRunning);
        grok::hold_workspace_running(&mut headless.model, here_id, GrokRunningHold::LivingTarget);
        expect_revealed_grok_row(
            &mut headless,
            here_id,
            "grok-here",
            "Grok Build session follow is ready.",
            ready.0,
            ready.1,
            ready.2,
        );

        grok::hold_workspace_running(&mut headless.model, there_id, GrokRunningHold::LivingTarget);
        grok::hold_workspace_running(&mut headless.model, here_id, GrokRunningHold::OpenSession);
        expect_revealed_grok_row(
            &mut headless,
            here_id,
            "grok-here",
            "Grok Build session follow is ready.",
            ready.0,
            ready.1,
            ready.2,
        );
    }

    let unchanged = [
        (
            GrokDiagnosticsHold::Detecting,
            "Checking for Grok Build.",
            inactive.0,
            inactive.1,
            inactive.2,
        ),
        (
            GrokDiagnosticsHold::NotOnPath,
            "Grok Build is not on PATH.",
            inactive.0,
            inactive.1,
            inactive.2,
        ),
        (
            GrokDiagnosticsHold::Installing,
            "Installing the Grok Build plugin.",
            inactive.0,
            inactive.1,
            inactive.2,
        ),
        (
            GrokDiagnosticsHold::InstallFailed,
            "Grok Build session-status hooks are unavailable.",
            degraded.0,
            degraded.1,
            degraded.2,
        ),
    ];
    for running in [GrokRunningHold::LivingTarget, GrokRunningHold::NotRunning] {
        grok::hold_workspace_running(&mut headless.model, here_id, running);
        for (hold, sentence, pill, tone, tint) in unchanged {
            grok::hold_diagnostics(&mut headless.model, hold);
            expect_revealed_grok_row(
                &mut headless,
                here_id,
                "grok-here",
                sentence,
                pill,
                tone,
                tint,
            );
        }
    }

    grok::hold_diagnostics(&mut headless.model, GrokDiagnosticsHold::Installed);
    grok::hold_workspace_running(&mut headless.model, here_id, GrokRunningHold::LivingTarget);
    made_app::integrations::opencode::hold_label(&mut headless.model, here_id);
    expect_revealed_grok_row(
        &mut headless,
        here_id,
        "OpenCode",
        "Grok Build session follow is ready.",
        ready.0,
        ready.1,
        ready.2,
    );
    let labeled = headless.render();
    let tab = headless.response(workspace_tab_id(here_id)).rect;
    assert!(
        hit_texts(&labeled, "grok-here")
            .iter()
            .filter(|hit| hit.text == "grok-here")
            .all(|hit| !tab.intersects(hit.rect)),
        "OpenCode must own the tab label while Grok is running"
    );

    grok::hold_diagnostics(&mut headless.model, GrokDiagnosticsHold::AlreadyCurrent);
    grok::hold_workspace_running(&mut headless.model, here_id, GrokRunningHold::OpenSession);
    expect_revealed_grok_row(
        &mut headless,
        here_id,
        "OpenCode",
        "Grok Build session follow is ready.",
        ready.0,
        ready.1,
        ready.2,
    );

    grok::hold_workspace_running(&mut headless.model, there_id, GrokRunningHold::LivingTarget);
    grok::hold_workspace_running(&mut headless.model, here_id, GrokRunningHold::NotRunning);
    expect_revealed_grok_row(
        &mut headless,
        here_id,
        "OpenCode",
        "Grok Build is not running.",
        inactive.0,
        inactive.1,
        inactive.2,
    );

    let menu_root = fixture_workspace(temp.path(), "grok-other", "main.rs");
    let mut menu_model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tuis([GROK]),
    );
    let menu_id = open_workspace(&mut menu_model, &menu_root);
    let mut menu = Headless::new(menu_model, 1280.0, 800.0);
    wait_explorer_ready(&mut menu, menu_id);
    grok::hold_workspace_running(&mut menu.model, menu_id, GrokRunningHold::LivingTarget);
    assert!(
        menu.model
            .workspace(menu_id)
            .and_then(Workbench::terminal)
            .is_some(),
        "a running mark must not block the shell or install"
    );
    menu.click(top_action_id("open-folder"));
    menu.render();
    let menu_output = menu.render();
    let grok_row = menu.response(launch_item("grok")).rect;
    let menu_labels: Vec<String> = hit_texts(&menu_output, "Grok")
        .into_iter()
        .filter(|hit| grok_row.intersects(hit.rect))
        .map(|hit| hit.text)
        .collect();
    assert!(
        menu_labels.iter().any(|label| label == "Grok Build"),
        "the Grok Build menu row changed: {menu_labels:?}"
    );
    assert!(
        menu_labels
            .iter()
            .all(|label| !GROK_DIAGNOSTIC_SENTENCES.contains(&label.as_str())),
        "the menu row shows a diagnostics sentence: {menu_labels:?}"
    );
    menu.press_key(egui::Key::Escape);
    menu.render();

    open_about_diagnostics(&mut menu, menu_id);
    for running in [GrokRunningHold::LivingTarget, GrokRunningHold::NotRunning] {
        grok::hold_workspace_running(&mut menu.model, menu_id, running);
        expect_revealed_grok_row(
            &mut menu,
            menu_id,
            "grok-other",
            "Grok Build plugin was not installed for this launch.",
            inactive.0,
            inactive.1,
            inactive.2,
        );
    }
}

const GROK_EXPLICIT_CATALOG_SENTENCE: &str = "Grok Build plugin was not installed for this launch.";

fn assert_catalog_menu_unchanged(headless: &mut Headless) {
    headless.click(top_action_id("open-folder"));
    headless.render();
    let output = headless.render();
    let terminal = headless.response(launch_item("terminal")).rect;
    let opencode = headless.response(launch_item("opencode")).rect;
    let grok = headless.response(launch_item("grok")).rect;
    assert!(
        terminal.left() < grok.left() && grok.left() < opencode.left(),
        "launch bar order changed"
    );
    let opencode_labels: Vec<String> = hit_texts(&output, "OpenCode")
        .into_iter()
        .filter(|hit| opencode.intersects(hit.rect))
        .map(|hit| hit.text)
        .collect();
    assert!(
        opencode_labels.iter().any(|label| label == "OpenCode"),
        "the OpenCode menu row changed: {opencode_labels:?}"
    );
    for sentence in [
        OPENCODE_DIAGNOSTIC_SENTENCE,
        OPENCODE_READY_SENTENCE,
        OPENCODE_MISSING_SENTENCE,
        OPENCODE_WITHDRAWN_SENTENCE,
    ] {
        assert!(
            opencode_labels.iter().all(|label| label != sentence),
            "the OpenCode menu row shows {sentence:?}: {opencode_labels:?}"
        );
    }
    let grok_labels: Vec<String> = hit_texts(&output, "Grok")
        .into_iter()
        .filter(|hit| grok.intersects(hit.rect))
        .map(|hit| hit.text)
        .collect();
    assert!(
        grok_labels.iter().any(|label| label == "Grok Build"),
        "the Grok Build menu row changed: {grok_labels:?}"
    );
    assert!(
        grok_labels
            .iter()
            .all(|label| !GROK_DIAGNOSTIC_SENTENCES.contains(&label.as_str())),
        "the menu row shows a diagnostics sentence: {grok_labels:?}"
    ); // Back to the workspace: the screen leaves the live tab untouched.
    headless.press_key(egui::Key::Escape);
    headless.render();
    assert!(!headless.model.is_picker());
}

#[allow(clippy::too_many_arguments)]
fn assert_opencode_diagnostics_row(
    headless: &mut Headless,
    id: WorkspaceId,
    sentence: &str,
    pill_text: &str,
    tone: egui::Color32,
    tint: egui::Color32,
    status_label: &str,
    reason_code: &str,
    grok_sentence: &str,
) {
    let snapshot = headless.model.workspace(id).unwrap().diagnostics_snapshot();
    assert_eq!(snapshot.status_label, status_label);
    assert_eq!(
        snapshot.status.label(),
        status_label,
        "machine status code changed"
    );
    assert_eq!(snapshot.reason_code, reason_code);
    assert_eq!(snapshot.reason, sentence);
    assert_eq!(snapshot.row("grok status").unwrap().sentence, grok_sentence);

    let output = headless.render();
    let text = output_text(&output);
    assert!(
        !text.contains(OPENCODE_WITHDRAWN_SENTENCE),
        "revealed row still shows the withdrawn sentence: {text}"
    );
    let pane_id = headless.model.workspace(id).unwrap().pane_id();
    let window = headless
        .ctx
        .memory(|memory| memory.area_rect(egui::Id::unique(("made-about-window", pane_id))))
        .expect("about window");
    let mut sentences = hit_texts(&output, sentence);
    sentences.retain(|hit| hit.text == sentence);
    assert_eq!(
        sentences.len(),
        1,
        "expected one painted {sentence:?} in {text}"
    );
    let hit = &sentences[0];
    assert!(
        window.expand(1.0).contains_rect(hit.rect),
        "OpenCode sentence is outside About"
    );
    let pill = pill_beside(&output, hit.rect, pill_text);
    assert_eq!(pill.color, tone, "OpenCode pill {pill_text:?} tone");
    assert_pill_tint(&output, pill.rect.center(), tint);
    if status_label == "connected" {
        assert!(
            hit_texts(&output, "● connected")
                .iter()
                .all(|painted| painted.text != "● connected"),
            "connected OpenCode pill still says connected"
        );
    }
    let tab = headless.response(workspace_tab_id(id)).rect;
    assert!(
        hit_texts(&output, "Grok Build")
            .iter()
            .filter(|label| label.text == "Grok Build")
            .all(|label| !tab.intersects(label.rect)),
        "the Grok Build tab label changed"
    );
    for other in GROK_DIAGNOSTIC_SENTENCES {
        if other != grok_sentence {
            assert!(
                !text.contains(other),
                "Grok sentence changed to {other:?}: {text}"
            );
        }
    }

    let pane_id = headless.model.workspace(id).unwrap().pane_id().to_owned();
    let copied = copied_diagnostics(&headless.click(diagnostics_copy_id(&pane_id)));
    assert!(
        copied.contains(&format!("reason: {sentence}")),
        "copy missing {sentence:?}: {copied}"
    );
    assert!(
        copied.contains(&format!("status: {status_label}")),
        "copy status changed: {copied}"
    );
    assert!(
        copied.contains(&format!("reason code: {reason_code}")),
        "copy reason code changed: {copied}"
    );
    assert!(
        !copied.contains(OPENCODE_WITHDRAWN_SENTENCE),
        "copy still has the withdrawn sentence: {copied}"
    );
    assert!(
        copied.contains(&format!("grok: {grok_sentence}")),
        "copied Grok sentence changed: {copied}"
    );
}

/// Reveal About diagnostics without polling PATH detection.
fn reveal_diagnostics_without_logic(headless: &mut Headless, id: WorkspaceId) -> egui::FullOutput {
    fn click_ui_only(headless: &mut Headless, id: egui::Id) {
        headless.render_ui_only(Vec::new());
        headless.render_ui_only(Vec::new());
        let position = headless.response(id).rect.center();
        headless.render_ui_only(vec![egui::Event::PointerMoved(position)]);
        headless.render_ui_only(vec![pointer_button(position, true)]);
        headless.render_ui_only(vec![pointer_button(position, false)]);
    }

    click_ui_only(headless, made_app::theme::wordmark_id());
    let pane_id = headless.model.workspace(id).unwrap().pane_id().to_owned();
    click_ui_only(headless, about_diagnostics_toggle_id(&pane_id));
    let mut output = headless.render_ui_only(Vec::new());
    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(40));
        output = headless.render_ui_only(Vec::new());
    }
    output
}

#[test]
fn opencode_diagnostics_row_uses_the_grok_wording() {
    if isolated("opencode_diagnostics_row_uses_the_grok_wording") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "opencode-wording", "main.rs");
    let mut model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tuis([OPENCODE, GROK]),
    );
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    assert_catalog_menu_unchanged(&mut headless);

    open_about_diagnostics(&mut headless, id);
    let inactive = (
        "○ inactive",
        made_app::theme::TEXT_TERTIARY,
        made_app::theme::BG_ELEVATED,
    );
    let ready = (
        "● ready",
        made_app::theme::SUCCESS,
        made_app::theme::SUCCESS_TINT,
    );
    let unsupported = (
        "× unsupported",
        made_app::theme::ERROR,
        made_app::theme::ERROR_TINT,
    );
    assert_opencode_diagnostics_row(
        &mut headless,
        id,
        OPENCODE_DIAGNOSTIC_SENTENCE,
        inactive.0,
        inactive.1,
        inactive.2,
        "inactive",
        "inactive",
        GROK_EXPLICIT_CATALOG_SENTENCE,
    );

    let options = bridge_options(headless.model.workspace(id).unwrap()).expect("bridge options");
    let socket = connect(&options);
    headless.pump_until(|model| {
        let view = model.workspace(id).unwrap().diagnostics_snapshot();
        view.status_label == "connected" && view.reason_code == "connected"
    });
    assert_opencode_diagnostics_row(
        &mut headless,
        id,
        OPENCODE_READY_SENTENCE,
        ready.0,
        ready.1,
        ready.2,
        "connected",
        "connected",
        GROK_EXPLICIT_CATALOG_SENTENCE,
    );

    drop(socket);
    headless.pump_until(|model| {
        model
            .workspace(id)
            .unwrap()
            .diagnostics_snapshot()
            .reason_code
            == "bridge_closed"
    });
    let dropped = headless.model.workspace(id).unwrap().diagnostics_snapshot();
    assert!(
        dropped
            .reason
            .starts_with("The integration connection closed; waiting to reconnect while the terminal stays usable."),
        "bridge sentence changed: {}",
        dropped.reason
    );

    let socket = connect(&options);
    headless.pump_until(|model| {
        let view = model.workspace(id).unwrap().diagnostics_snapshot();
        view.status_label == "connected" && view.reason_code == "reconnected"
    });
    assert_opencode_diagnostics_row(
        &mut headless,
        id,
        OPENCODE_READY_SENTENCE,
        ready.0,
        ready.1,
        ready.2,
        "connected",
        "reconnected",
        GROK_EXPLICIT_CATALOG_SENTENCE,
    );

    drop(socket);
    headless.pump_until(|model| {
        model
            .workspace(id)
            .unwrap()
            .diagnostics_snapshot()
            .reason_code
            == "bridge_closed"
    });
    // About covers the popup's next frame. Close it before checking the menu.
    headless.click(made_app::theme::wordmark_id());
    assert_catalog_menu_unchanged(&mut headless);

    let omitted_root = fixture_workspace(temp.path(), "opencode-omitted", "main.rs");
    let omitted_later = fixture_workspace(temp.path(), "opencode-omitted-later", "main.rs");
    let mut omitted_model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tuis([GROK]),
    );
    let omitted_id = open_workspace(&mut omitted_model, &omitted_root);
    let mut omitted = Headless::new(omitted_model, 1280.0, 800.0);
    wait_explorer_ready(&mut omitted, omitted_id);
    open_about_diagnostics(&mut omitted, omitted_id);
    assert_opencode_diagnostics_row(
        &mut omitted,
        omitted_id,
        OPENCODE_MISSING_SENTENCE,
        unsupported.0,
        unsupported.1,
        unsupported.2,
        "unsupported",
        "opencode_missing",
        GROK_EXPLICIT_CATALOG_SENTENCE,
    );
    let omitted_later_id = open_workspace(&mut omitted.model, &omitted_later);
    let omitted_still = omitted
        .model
        .workspace(omitted_id)
        .unwrap()
        .diagnostics_snapshot();
    assert_eq!(omitted_still.reason, OPENCODE_MISSING_SENTENCE);
    assert_eq!(omitted_still.status_label, "unsupported");
    wait_explorer_ready(&mut omitted, omitted_later_id);
    omitted.click(made_app::theme::wordmark_id());
    open_about_diagnostics(&mut omitted, omitted_later_id);
    assert_opencode_diagnostics_row(
        &mut omitted,
        omitted_later_id,
        OPENCODE_MISSING_SENTENCE,
        unsupported.0,
        unsupported.1,
        unsupported.2,
        "unsupported",
        "opencode_missing",
        GROK_EXPLICIT_CATALOG_SENTENCE,
    );

    let path_only = tempfile::tempdir().unwrap();
    std::env::set_var("PATH", path_only.path());
    let detect_root = fixture_workspace(temp.path(), "opencode-detect", "main.rs");
    let detect_later = fixture_workspace(temp.path(), "opencode-detect-later", "main.rs");
    let mut detect_model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tui_detection(),
    );
    assert!(
        detect_model.compatible_tuis().is_empty(),
        "detection must not block construction"
    );
    let detect_id = open_workspace(&mut detect_model, &detect_root);
    let pending = detect_model
        .workspace(detect_id)
        .unwrap()
        .diagnostics_snapshot();
    assert_eq!(pending.reason, OPENCODE_DIAGNOSTIC_SENTENCE);
    assert_eq!(pending.status_label, "inactive");
    assert_eq!(
        pending.row("grok status").unwrap().sentence,
        "Checking for Grok Build."
    );
    assert!(
        !pending.reason.contains("not on PATH"),
        "detection still running must not say OpenCode is not on PATH"
    );
    let mut detecting = Headless::new(detect_model, 1280.0, 800.0);
    let pending_output = reveal_diagnostics_without_logic(&mut detecting, detect_id);
    let pending_text = output_text(&pending_output);
    assert!(
        pending_text.contains(OPENCODE_DIAGNOSTIC_SENTENCE),
        "in-flight detection painted the wrong OpenCode sentence: {pending_text}"
    );
    assert!(
        !pending_text.contains(OPENCODE_MISSING_SENTENCE),
        "in-flight detection already says OpenCode is not on PATH: {pending_text}"
    );
    assert!(
        pending_text.contains("Checking for Grok Build."),
        "in-flight detection adopted a Grok result early: {pending_text}"
    );
    detecting.pump_until(|model| {
        let view = model.workspace(detect_id).unwrap().diagnostics_snapshot();
        view.reason == OPENCODE_MISSING_SENTENCE
            && view.row("grok status").unwrap().sentence == "Grok Build is not on PATH."
    });
    wait_explorer_ready(&mut detecting, detect_id);
    assert_opencode_diagnostics_row(
        &mut detecting,
        detect_id,
        OPENCODE_MISSING_SENTENCE,
        unsupported.0,
        unsupported.1,
        unsupported.2,
        "unsupported",
        "opencode_missing",
        "Grok Build is not on PATH.",
    );
    let detect_later_id = open_workspace(&mut detecting.model, &detect_later);
    let detect_still = detecting
        .model
        .workspace(detect_id)
        .unwrap()
        .diagnostics_snapshot();
    assert_eq!(detect_still.reason, OPENCODE_MISSING_SENTENCE);
    assert_eq!(detect_still.status_label, "unsupported");
    wait_explorer_ready(&mut detecting, detect_later_id);
    detecting.click(made_app::theme::wordmark_id());
    open_about_diagnostics(&mut detecting, detect_later_id);
    assert_opencode_diagnostics_row(
        &mut detecting,
        detect_later_id,
        OPENCODE_MISSING_SENTENCE,
        unsupported.0,
        unsupported.1,
        unsupported.2,
        "unsupported",
        "opencode_missing",
        "Grok Build is not on PATH.",
    );
}

#[test]
fn remote_grok_diagnostics_follow_the_tab_tier_and_server_state() {
    if isolated("remote_grok_diagnostics_follow_the_tab_tier_and_server_state") {
        return;
    }
    use made_app::app::RemoteGrokInstallHold;
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{
        Capabilities, GrokActivity, GrokSessionInfo, GrokSessionSnapshot, Identity, Operation,
        RemotePath, RemoteTarget, TabCapability, WireEnvelope,
    };

    let grok_capabilities = Capabilities {
        grok: true,
        ..Capabilities::new(RemoteTarget::LinuxX64, "probe")
    };
    let no_grok_capabilities = Capabilities {
        grok: false,
        ..grok_capabilities.clone()
    };
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let authority = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "grok-server".into(),
            host: "grok-server".into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("server metadata saves");
    let other = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "plain-server".into(),
            host: "plain-server".into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("server metadata saves");
    model
        .hold_ssh_probe_result(authority, Ok(grok_capabilities))
        .expect("the probe result records");
    model
        .hold_ssh_probe_result(other, Ok(no_grok_capabilities))
        .expect("the probe result records");
    assert!(
        model.remote_grok_detected_on(authority).unwrap(),
        "the server's own probe detected grok"
    );
    assert!(!model.remote_grok_detected_on(other).unwrap());
    // A server without detected grok offers no Grok tier at all.
    assert!(!model.remote_grok_detected_on(other).unwrap());

    model
        .attach_remote_grok_model(
            authority,
            RemoteWorkspace::new(
                Identity {
                    authority,
                    tab: TabCapability::random().unwrap(),
                    epoch: 1,
                    generation: 1,
                },
                RemotePath::new(b"/project".to_vec()).unwrap(),
            )
            .unwrap(),
        )
        .expect("remote model attaches");
    let remote_id = model.active_workspace_id().unwrap();
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.render();

    let sentence = |headless: &Headless| {
        headless
            .model
            .workspace(remote_id)
            .unwrap()
            .diagnostics_snapshot()
            .row("grok status")
            .unwrap()
            .sentence
            .to_owned()
    };
    let pill = |headless: &Headless| {
        headless
            .model
            .workspace(remote_id)
            .unwrap()
            .diagnostics_snapshot()
            .row("grok status")
            .unwrap()
            .pill
    };

    // Attached, detected, nothing running: the honest row is not running.
    assert!(
        sentence(&headless).contains("Grok Build is not running."),
        "{}",
        sentence(&headless)
    );

    // An owned open session before the automatic install has run: the
    // inventory tier is degraded and says so. The host sentence never applies.
    {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let identity = remote.identity().clone();
        remote
            .accept_grok_push(WireEnvelope::new(
                identity,
                1,
                Operation::GrokSnapshot {
                    snapshot: GrokSessionSnapshot {
                        revision: 1,
                        running: false,
                        hooks_ready: false,
                        sessions: vec![GrokSessionInfo {
                            session_id: "a".to_owned(),
                            cwd: Some(RemotePath::new(b"/grok-a".to_vec()).unwrap()),
                            opened_at: 1,
                            activity: GrokActivity::Working,
                        }],
                    },
                },
            ))
            .expect("the current-attach Grok snapshot applies");
    }
    headless.advance(0.1);
    assert!(
        sentence(&headless).contains("hooks are unavailable"),
        "{}",
        sentence(&headless)
    );
    assert!(
        sentence(&headless).contains("has not run on this server yet")
            && !sentence(&headless).to_lowercase().contains("approv"),
        "{}",
        sentence(&headless)
    );
    assert_eq!(
        pill(&headless),
        made_app::diagnostics::DiagnosticsPill::Degraded
    );

    // The bounded attempt is busy while it runs.
    headless
        .model
        .hold_remote_grok_install(authority, RemoteGrokInstallHold::Running);
    assert!(
        sentence(&headless).contains("Installing the Grok Build plugin")
            && sentence(&headless).contains("only to Grok sessions started after the install"),
        "{}",
        sentence(&headless)
    );

    // A bounded companion reason names the failed install and no interpreter.
    headless.model.hold_remote_grok_install(
        authority,
        RemoteGrokInstallHold::Failed {
            reason: Some("install-failed"),
        },
    );
    assert!(
        sentence(&headless).contains("the plugin install failed")
            && !sentence(&headless).contains("python3"),
        "{}",
        sentence(&headless)
    );

    // A generic install failure names the failed install.
    headless
        .model
        .hold_remote_grok_install(authority, RemoteGrokInstallHold::Failed { reason: None });
    assert!(
        sentence(&headless).contains("the plugin install failed"),
        "{}",
        sentence(&headless)
    );

    // After a successful install the row is ready while the session is open.
    headless
        .model
        .hold_remote_grok_install(authority, RemoteGrokInstallHold::Succeeded);
    assert!(
        sentence(&headless).starts_with("Grok Build session follow is ready.")
            && sentence(&headless).contains("only to Grok sessions started after the install"),
        "{}",
        sentence(&headless)
    );

    // When the session closes the row says not running again.
    {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let identity = remote.identity().clone();
        remote
            .accept_grok_push(WireEnvelope::new(
                identity,
                1,
                Operation::GrokSnapshot {
                    snapshot: GrokSessionSnapshot {
                        revision: 2,
                        running: false,
                        hooks_ready: false,
                        sessions: vec![],
                    },
                },
            ))
            .expect("the exit snapshot applies");
    }
    headless.advance(0.1);
    assert!(
        sentence(&headless).contains("Grok Build is not running."),
        "{}",
        sentence(&headless)
    );

    // A transport disconnect leaves no stale Grok claim at all.
    {
        let workbench = headless.model.workspace_mut(remote_id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let identity = remote.identity().clone();
        remote
            .accept_grok_push(WireEnvelope::new(
                identity,
                1,
                Operation::GrokSnapshot {
                    snapshot: GrokSessionSnapshot {
                        revision: 3,
                        running: true,
                        hooks_ready: false,
                        sessions: vec![GrokSessionInfo {
                            session_id: "b".to_owned(),
                            cwd: Some(RemotePath::new(b"/grok-b".to_vec()).unwrap()),
                            opened_at: 1,
                            activity: GrokActivity::Working,
                        }],
                    },
                },
            ))
            .expect("the reconnect snapshot applies");
        workbench.remote_workspace_mut().unwrap().disconnect();
    }
    headless.advance(0.1);
    let row_sentence = sentence(&headless);
    assert!(
        row_sentence.contains("SSH transport is disconnected"),
        "no stale Grok claim may survive the disconnect: {row_sentence}"
    );
    assert!(
        !row_sentence.contains("ready") && !row_sentence.contains("hooks are unavailable"),
        "the transport row must not carry pre-disconnect tier claims: {row_sentence}"
    );
}

#[test]
fn grok_ssh_menu_row_follows_per_server_detection_and_no_install_card_exists() {
    if isolated("grok_ssh_menu_row_follows_per_server_detection_and_no_install_card_exists") {
        return;
    }
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{Capabilities, RemoteTarget};

    let capabilities = Capabilities {
        grok: true,
        ..Capabilities::new(RemoteTarget::LinuxX64, "probe")
    };
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let with_grok = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "Grok server".into(),
            host: "grok-server".into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("server metadata saves");
    let without_grok = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "Plain server".into(),
            host: "plain-server".into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("server metadata saves");
    model
        .hold_ssh_probe_result(with_grok, Ok(capabilities))
        .expect("probe result records");
    // A local workspace tab hosts the header; the servers exist beside it.
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "menu-host", "main.rs");
    open_workspace(&mut model, &root);
    let menu_host = model.active_workspace_id().unwrap();
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    wait_explorer_ready(&mut headless, menu_host);
    headless.render();

    // The launch bar offers `Grok SSH` only on the server whose own probe
    // detected grok; the other server keeps its terminal button.
    headless.click(top_action_id("open-folder"));
    assert!(headless.model.is_picker());
    headless.render();
    let labels = |headless: &Headless| {
        headless
            .model
            .open_workspace()
            .unwrap()
            .launch_buttons()
            .iter()
            .map(|button| button.kind.label())
            .collect::<Vec<_>>()
    };
    headless.click(made_app::ui::open_workspace_host_id(
        made_app::open_workspace::HostId::Ssh(without_grok),
    ));
    assert_eq!(labels(&headless), vec!["Terminal"]);
    let plain = output_text(&headless.render());
    assert!(
        !plain.contains("Grok Build plugin install"),
        "a server whose probe did not detect grok shows no Grok consent card: {plain}"
    );
    headless.click(made_app::ui::open_workspace_host_id(
        made_app::open_workspace::HostId::Ssh(with_grok),
    ));
    assert_eq!(labels(&headless), vec!["Terminal", "Grok Build"]);

    // No Grok install card exists in any state: not on selection, not once the
    // companion is staged or reused (which starts the automatic install), not
    // while it runs and not after it fails. The staging consent card is not
    // Grok-specific and never names the plugin.
    let assert_no_install_card = |headless: &mut Headless, state: &str| {
        headless.render();
        let text = output_text(&headless.render());
        for needle in [
            "Grok Build plugin install",
            "Install plugin",
            "Withdraw consent",
            "Refuse",
        ] {
            assert!(!text.contains(needle), "{state}: {needle}: {text}");
        }
        for id in [
            "ssh-grok-approve",
            "ssh-grok-refuse",
            "ssh-grok-install",
            "ssh-grok-withdraw",
        ] {
            assert!(
                headless.ctx.read_response(top_action_id(id)).is_none(),
                "{state}: {id} must not be painted"
            );
        }
    };
    assert_no_install_card(&mut headless, "selected, nothing staged");
    assert!(
        headless
            .model
            .remote_grok_install_state(with_grok)
            .is_none(),
        "viewing the screen must not start any install"
    );

    // A staged or reused companion on a grok server starts the install by
    // itself, with no approval; without the packaged helper it fails closed.
    headless
        .model
        .hold_remote_companion_provisioned(with_grok, true);
    assert_eq!(headless.model.remote_grok_install_requests(with_grok), 1);
    assert_no_install_card(&mut headless, "install running");
    headless.pump_until(|model| {
        !matches!(
            model.remote_grok_install_state(with_grok),
            Some(made_app::app::RemoteGrokInstallState::Running)
        )
    });
    assert!(matches!(
        headless.model.remote_grok_install_state(with_grok),
        Some(made_app::app::RemoteGrokInstallState::Failed { .. })
    ));
    assert_no_install_card(&mut headless, "install failed");
    assert_eq!(
        headless.model.remote_grok_install_requests(with_grok),
        1,
        "a failed install is not retried by rendering"
    );
}

// ── Open workspace screen (open-workspace-redesign task 7.2) ────────────────

use made_app::open_workspace::{HostId, LaunchKind};

fn launch_id(kind: LaunchKind) -> egui::Id {
    made_app::ui::launch_button_id(kind)
}

/// Run `git` in `dir` with an isolated identity and no user configuration.
fn git(dir: &Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Made Test",
            "-c",
            "user.email=test@made.invalid",
        ])
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// `work/made` with linked worktrees `work/made-wt/feature-a` (branch) and
/// `work/made-wt/fix` (detached); `None` when git is unavailable.
fn repo_with_worktrees(temp: &Path) -> Option<PathBuf> {
    let work = temp.join("work");
    let repo = work.join("made");
    fs::create_dir_all(repo.join("crates")).unwrap();
    fs::write(repo.join("tracked.txt"), "base\n").unwrap();
    if !git(&repo, &["init", "-q"]) || !git(&repo, &["add", "."]) {
        return None;
    }
    if !git(&repo, &["commit", "-q", "-m", "base"]) {
        return None;
    }
    fs::create_dir_all(work.join("made-wt")).unwrap();
    assert!(git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature-a",
            "../made-wt/feature-a"
        ]
    ));
    assert!(git(
        &repo,
        &["worktree", "add", "-q", "--detach", "../made-wt/fix"]
    ));
    // Two staged and one modified on the root, one untracked on feature-a.
    fs::write(repo.join("staged-1.txt"), "s1").unwrap();
    fs::write(repo.join("staged-2.txt"), "s2").unwrap();
    assert!(git(&repo, &["add", "staged-1.txt", "staged-2.txt"]));
    fs::write(repo.join("tracked.txt"), "changed\n").unwrap();
    fs::write(work.join("made-wt/feature-a/new.txt"), "n").unwrap();
    Some(fs::canonicalize(&repo).unwrap())
}

/// A repository without linked worktrees whose working tree has one
/// conflicted, one staged, one modified and one untracked path.
fn repo_with_four_kinds(root: &Path) -> bool {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("conflict.txt"), "base\n").unwrap();
    fs::write(root.join("tracked.txt"), "base\n").unwrap();
    if !git(root, &["init", "-q"]) || !git(root, &["add", "."]) {
        return false;
    }
    if !git(root, &["commit", "-q", "-m", "base"]) {
        return false;
    }
    assert!(git(root, &["checkout", "-q", "-b", "other"]));
    fs::write(root.join("conflict.txt"), "other\n").unwrap();
    assert!(git(root, &["commit", "-q", "-am", "other"]));
    assert!(git(root, &["checkout", "-q", "main"]));
    fs::write(root.join("conflict.txt"), "main\n").unwrap();
    assert!(git(root, &["commit", "-q", "-am", "main"]));
    // The merge stops on the conflict; that is the state under test.
    git(root, &["merge", "-q", "other"]);
    fs::write(root.join("staged.txt"), "s").unwrap();
    assert!(git(root, &["add", "staged.txt"]));
    fs::write(root.join("tracked.txt"), "changed\n").unwrap();
    fs::write(root.join("untracked.txt"), "u").unwrap();
    true
}

fn screen_headless(start: &Path, width: f32, height: f32, tuis: &[IntegrationRef]) -> Headless {
    let picker = WorkspacePicker::new(start).unwrap();
    let launch = WorkspaceLaunch::Picker {
        picker,
        error: None,
    };
    let headless = Headless::new(
        AppModel::from_launch(
            launch,
            AppOptions::new().with_compatible_tuis(tuis.iter().copied()),
        ),
        width,
        height,
    );
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    headless
}

/// Render until the screen's git reads for the current target settle.
fn until_git(
    headless: &mut Headless,
    mut done: impl FnMut(&made_app::open_workspace::OpenWorkspace) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        headless.render();
        if headless.model.open_workspace().is_some_and(&mut done) {
            break;
        }
        assert!(Instant::now() < deadline, "git reads did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
    headless.render();
}

fn counts_ready(open: &made_app::open_workspace::OpenWorkspace) -> bool {
    use made_app::open_workspace::{CountsState, GitState};
    match open.git_state() {
        Some(GitState::Repository {
            worktrees, counts, ..
        }) => {
            if open.worktrees_shown() {
                worktrees
                    .iter()
                    .all(|item| item.missing || matches!(item.counts, CountsState::Ready(_)))
            } else {
                matches!(counts, CountsState::Ready(_))
            }
        }
        Some(GitState::NoRepository) => true,
        None => false,
    }
}

fn all_text_sizes(output: &egui::FullOutput) -> Vec<(String, f32)> {
    fn visit(shape: &egui::Shape, sizes: &mut Vec<(String, f32)>) {
        match shape {
            egui::Shape::Text(text) => {
                if !text.galley.job.text.trim().is_empty() {
                    for section in &text.galley.job.sections {
                        sizes.push((text.galley.job.text.clone(), section.format.font_id.size));
                    }
                }
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, sizes)),
            _ => {}
        }
    }
    let mut sizes = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut sizes);
    }
    sizes
}

#[test]
fn plus_opens_the_screen_directly_in_every_detection_and_server_combination() {
    if isolated("plus_opens_the_screen_directly_in_every_detection_and_server_combination") {
        return;
    }
    use made_app::ssh_servers::ServerMetadata;
    // No TUI and no server first: saved servers persist in the isolated
    // app data for the rest of the test.
    for (tuis, servers) in [(Vec::new(), 0), (vec![OPENCODE, GROK, CLAUDE_CODE], 2)] {
        for keyboard in [None, Some(egui::Key::Enter), Some(egui::Key::Space)] {
            let temp = tempfile::tempdir().unwrap();
            let root = fixture_workspace(temp.path(), "plus", "main.rs");
            let mut model = AppModel::from_launch(
                WorkspaceLaunch::waiting_for_picker(),
                AppOptions::new().with_compatible_tuis(tuis.iter().copied()),
            );
            let existing = made_app::ssh_servers::ServerRegistry::load(
                made_app::ssh_servers::PrivateMetadataStorage::from_app_paths().unwrap(),
            )
            .map(|registry| registry.servers().len())
            .unwrap_or(0);
            for index in existing..servers {
                model
                    .add_ssh_metadata(ServerMetadata {
                        display_name: format!("server-{index}"),
                        host: format!("host-{index}"),
                        user: None,
                        port: None,
                        key_file: None,
                        initial_directory: None,
                    })
                    .unwrap();
            }
            let id = open_workspace(&mut model, &root);
            let mut headless = Headless::new(model, 1100.0, 700.0);
            headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
                style.interaction.tooltip_delay = 0.0
            });
            wait_explorer_ready(&mut headless, id);
            let hovered = output_text(
                &headless.hover_until_text(top_action_id("open-folder"), "Open workspace"),
            );
            assert!(hovered.contains("Open workspace"), "{hovered}");
            match keyboard {
                None => {
                    headless.click(top_action_id("open-folder"));
                }
                Some(key) => {
                    headless.focus(top_action_id("open-folder"));
                    headless.press_key(key);
                }
            }
            assert!(
                headless.model.is_picker(),
                "+ must open the screen directly ({tuis:?}, {servers} servers, {keyboard:?})"
            );
            let output = headless.render();
            let text = output_text(&output);
            assert!(text.contains("Open workspace"), "{text}");
            assert!(text.contains("Launch in"), "{text}");
            assert!(!text.contains("Terminal SSH"), "no menu rows: {text}");
            assert!(
                !egui::Popup::is_any_open(&headless.ctx),
                "+ must not open a menu"
            );
            assert!(
                headless
                    .model
                    .workspace(id)
                    .and_then(Workbench::terminal)
                    .is_some(),
                "the live workspace keeps running"
            );
            let labels: Vec<&str> = headless
                .model
                .open_workspace()
                .unwrap()
                .launch_buttons()
                .iter()
                .map(|button| button.kind.label())
                .collect();
            let expected: Vec<&str> = std::iter::once("Terminal")
                .chain(
                    made_app::integrations::PRODUCT
                        .iter()
                        .filter(|tui| tuis.contains(tui))
                        .map(|tui| tui.descriptor().label),
                )
                .collect();
            assert_eq!(labels, expected);
            assert_eq!(
                headless.model.screen_hosts().len(),
                1 + servers,
                "Local first, then every saved server"
            );
            headless.press_key(egui::Key::Escape);
            assert!(!headless.model.is_picker());
            assert_eq!(headless.model.active_workspace_id(), Some(id));
        }
    }
}

#[test]
fn backspace_reroots_only_from_folder_navigation() {
    if isolated("backspace_reroots_only_from_folder_navigation") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let child = temp.path().join("child");
    fs::create_dir(&child).unwrap();
    let child = child.canonicalize().unwrap();
    let mut headless = screen_headless(&child, 1280.0, 800.0, &[]);
    headless.render();
    let current = |headless: &Headless| {
        headless
            .model
            .launch()
            .picker()
            .unwrap()
            .current_dir()
            .to_path_buf()
    };
    for id in [
        made_app::ui::open_workspace_host_id(HostId::Local),
        launch_id(LaunchKind::Terminal),
        picker_control_id("close"),
    ] {
        headless.focus(id);
        headless.press_key(egui::Key::Backspace);
        assert_eq!(
            current(&headless),
            child,
            "Backspace on {id:?} must not re-root"
        );
    }
    headless.focus(picker_list_id());
    headless.press_key(egui::Key::Backspace);
    assert_eq!(current(&headless), child.parent().unwrap());
}

#[test]
fn command_enter_does_not_launch_while_a_text_field_is_edited() {
    if isolated("command_enter_does_not_launch_while_a_text_field_is_edited") {
        return;
    }
    use made_app::ssh_servers::HostField;
    let temp = tempfile::tempdir().unwrap();
    let mut headless = screen_headless(temp.path(), 1280.0, 800.0, &[]);
    headless.render();
    headless.model.screen_add_host();
    headless.render();
    for field in [
        picker_path_id(),
        made_app::ui::host_form_field_id(HostField::Name),
    ] {
        headless.focus(field);
        headless.press_key_with_modifiers(egui::Key::Enter, egui::Modifiers::COMMAND);
        assert!(
            headless.model.is_picker() && !headless.model.start_pending(),
            "Cmd/Ctrl+Enter in {field:?} must not launch"
        );
    }
    // In the folder tree it still opens Terminal.
    headless.model.screen_cancel_form();
    headless.focus(picker_list_id());
    headless.press_key_with_modifiers(egui::Key::Enter, egui::Modifiers::COMMAND);
    assert!(headless.model.start_pending() || !headless.model.is_picker());
}

#[test]
fn a_disabled_launch_button_is_a_tab_stop_that_says_why() {
    if isolated("a_disabled_launch_button_is_a_tab_stop_that_says_why") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let start = temp.path().join("gone");
    fs::create_dir(&start).unwrap();
    let picker = WorkspacePicker::new(&start).unwrap();
    fs::remove_dir(&start).unwrap();
    let mut headless = Headless::new(
        AppModel::from_launch(
            WorkspaceLaunch::Picker {
                picker,
                error: None,
            },
            AppOptions::new(),
        ),
        1280.0,
        800.0,
    );
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    headless.render();
    let button = headless.model.open_workspace().unwrap().launch_buttons()[0];
    assert!(!button.enabled);
    let reason = button.disabled_reason.expect("a reason");
    let id = launch_id(LaunchKind::Terminal);
    // Tab reaches the disabled button.
    headless.focus(made_app::ui::open_workspace_host_id(HostId::Local));
    let mut reached = false;
    for _ in 0..30 {
        headless.press_key(egui::Key::Tab);
        headless.render();
        if headless.ctx.memory(|memory| memory.focused()) == Some(id) {
            reached = true;
            break;
        }
    }
    assert!(reached, "the disabled launch button is a Tab stop");
    let output = headless.render();
    assert_eq!(headless.ctx.memory(|memory| memory.focused()), Some(id));
    assert!(
        all_text_sizes(&output)
            .iter()
            .any(|(text, _)| text.contains(reason)),
        "the focused disabled button shows why: {reason}"
    );
    // It still does not activate.
    headless.press_key(egui::Key::Enter);
    headless.press_key(egui::Key::Space);
    assert!(headless.model.is_picker() && !headless.model.start_pending());
}

#[test]
fn screen_tab_order_runs_host_bar_address_tree_worktrees_launch_then_close() {
    if isolated("screen_tab_order_runs_host_bar_address_tree_worktrees_launch_then_close") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_with_worktrees(temp.path()) else {
        return;
    };
    let mut headless = screen_headless(&repo, 1280.0, 800.0, &[]);
    until_git(&mut headless, counts_ready);
    assert!(headless.model.open_workspace().unwrap().worktrees_shown());
    headless.focus(made_app::ui::open_workspace_host_id(HostId::Local));
    let mut order = vec![headless.ctx.memory(|memory| memory.focused()).unwrap()];
    for _ in 0..60 {
        headless.press_key(egui::Key::Tab);
        headless.render();
        let Some(focused) = headless.ctx.memory(|memory| memory.focused()) else {
            break;
        };
        if order.contains(&focused) {
            break;
        }
        order.push(focused);
    }
    let position = |id: egui::Id| {
        order
            .iter()
            .position(|focused| *focused == id)
            .unwrap_or_else(|| panic!("{id:?} is not a Tab stop: {order:?}"))
    };
    let sequence = [
        made_app::ui::open_workspace_host_id(HostId::Local),
        made_app::ui::open_workspace_add_host_id(),
        picker_path_id(),
        picker_list_id(),
        made_app::ui::worktree_list_id(),
        launch_id(LaunchKind::Terminal),
        picker_control_id("close"),
    ];
    let positions: Vec<usize> = sequence.iter().map(|id| position(*id)).collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "Tab order must be host bar, address bar, tree, worktrees, launch bar, Close: {positions:?}"
    );
}

#[test]
fn host_bar_moves_with_left_right_and_scrolls_the_focused_host_into_view() {
    if isolated("host_bar_moves_with_left_right_and_scrolls_the_focused_host_into_view") {
        return;
    }
    use made_app::ssh_servers::ServerMetadata;
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::from_launch(
        WorkspaceLaunch::Picker {
            picker: WorkspacePicker::new(temp.path()).unwrap(),
            error: None,
        },
        AppOptions::new(),
    );
    for index in 0..12 {
        model
            .add_ssh_metadata(ServerMetadata {
                display_name: format!("server-number-{index:02}"),
                host: format!("host-{index:02}.example.org"),
                user: Some("deploy".into()),
                port: Some(2200 + index),
                key_file: None,
                initial_directory: None,
            })
            .unwrap();
    }
    let mut headless = Headless::new(model, 720.0, 480.0);
    let output = headless.render();
    let local = headless
        .response(made_app::ui::open_workspace_host_id(HostId::Local))
        .rect;
    let add = headless.response(made_app::ui::open_workspace_add_host_id());
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 480.0));
    assert!(
        !screen.contains_rect(add.rect),
        "twelve hosts overflow the compact row: {:?}",
        add.rect
    );
    let hosts: Vec<egui::Rect> = headless
        .model
        .screen_hosts()
        .iter()
        .map(|host| {
            headless
                .response(made_app::ui::open_workspace_host_id(host.id))
                .rect
        })
        .collect();
    assert!(
        hosts
            .iter()
            .all(|rect| (rect.center().y - local.center().y).abs() < 0.5),
        "the host row never wraps"
    );
    assert!(
        rects_with_fill(&output, made_app::theme::SCROLL_THUMB).is_empty(),
        "no scrollbar is painted at rest"
    );
    headless.focus(made_app::ui::open_workspace_host_id(HostId::Local));
    for _ in 0..13 {
        headless.press_key(egui::Key::ArrowRight);
        headless.render();
    }
    headless.render();
    assert_eq!(
        headless.ctx.memory(|memory| memory.focused()),
        Some(made_app::ui::open_workspace_add_host_id()),
        "Right reaches + Add host"
    );
    let add = headless
        .response(made_app::ui::open_workspace_add_host_id())
        .rect;
    assert!(
        screen.contains_rect(add),
        "the focused + Add host scrolls into view: {add:?}"
    );
    for _ in 0..13 {
        headless.press_key(egui::Key::ArrowLeft);
        headless.render();
    }
    headless.render();
    assert_eq!(
        headless.ctx.memory(|memory| memory.focused()),
        Some(made_app::ui::open_workspace_host_id(HostId::Local))
    );
    let local = headless
        .response(made_app::ui::open_workspace_host_id(HostId::Local))
        .rect;
    assert!(screen.contains_rect(local), "Local scrolls back into view");
}

#[test]
fn host_actions_button_and_context_menu_offer_edit_test_and_remove() {
    if isolated("host_actions_button_and_context_menu_offer_edit_test_and_remove") {
        return;
    }
    use made_app::ssh_servers::{HostAction, ServerMetadata};
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::from_launch(
        WorkspaceLaunch::Picker {
            picker: WorkspacePicker::new(temp.path()).unwrap(),
            error: None,
        },
        AppOptions::new(),
    );
    let prod = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "prod".into(),
            host: "prod.example.org".into(),
            user: Some("deploy".into()),
            port: Some(2222),
            key_file: None,
            initial_directory: Some(
                made_remote::protocol::RemotePath::new(b"/srv/app".to_vec()).unwrap(),
            ),
        })
        .unwrap();
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    let text = output_text(&headless.render());
    assert!(text.contains("deploy@prod.example.org:2222"), "{text}");
    let host = made_app::ui::open_workspace_host_id(HostId::Ssh(prod));
    let actions = made_app::ui::host_actions_id(prod);
    assert!(
        headless
            .ctx
            .read_response(made_app::ui::host_actions_id(prod))
            .is_some(),
        "SSH hosts expose Host actions"
    );
    let hovered = output_text(&headless.hover_until_text(actions, "Host actions"));
    assert!(hovered.contains("Host actions"), "{hovered}");
    let rect = headless.response(actions).rect;
    assert!(rect.width() >= 24.0 && rect.height() >= 24.0, "{rect:?}");
    let host_tooltip = output_text(&headless.hover_until_text(host, "SSH host"));
    for fact in ["prod", "SSH host · deploy@prod.example.org:2222"] {
        assert!(
            host_tooltip.lines().any(|line| line == fact),
            "{fact}: {host_tooltip}"
        );
    }

    // Keyboard: Tab from the host reaches the ⋯ button; Enter opens the menu.
    headless.focus(host);
    headless.press_key(egui::Key::Tab);
    headless.render();
    assert_eq!(
        headless.ctx.memory(|memory| memory.focused()),
        Some(actions)
    );
    let focused = headless.render();
    assert!(
        !focus_ring_rects(&focused, rect).is_empty(),
        "⋯ shows its focus ring"
    );
    headless.press_key(egui::Key::Enter);
    let menu = output_text(&headless.render());
    for label in ["Edit…", "Test connection", "Remove…"] {
        assert!(menu.contains(label), "{label} missing: {menu}");
    }
    headless.click(made_app::ui::host_action_item_id(prod, HostAction::Edit));
    let form = headless.model.screen_form().expect("Edit opens the form");
    assert_eq!(form.editing, Some(prod));
    assert_eq!(form.form.host, "prod.example.org");
    assert_eq!(form.form.directory, "/srv/app");
    headless.model.screen_cancel_form();

    // Shift+F10 on the focused host opens the same menu.
    headless.focus(host);
    headless.press_key_with_modifiers(egui::Key::F10, egui::Modifiers::SHIFT);
    let menu = output_text(&headless.render());
    assert!(
        menu.contains("Remove…"),
        "Shift+F10 opens Host actions: {menu}"
    );
    headless.click(made_app::ui::host_action_item_id(prod, HostAction::Remove));
    let prompt = headless.model.screen_removal().expect("Remove asks first");
    assert!(prompt.contains("prod"), "{prompt}");
    assert!(prompt.contains("Open tabs stay open"), "{prompt}");
    let text = output_text(&headless.render());
    assert!(text.contains("Remove prod?"), "{text}");
    headless.click(picker_control_id("remove-cancel"));
    assert!(headless.model.screen_removal().is_none());
    assert_eq!(
        headless.model.screen_hosts().len(),
        2,
        "Cancel keeps the host"
    );

    // Secondary click opens the context menu.
    headless.render();
    let center = headless.response(host).rect.center();
    headless.render_events(vec![egui::Event::PointerMoved(center)]);
    headless.render_events(vec![egui::Event::PointerButton {
        pos: center,
        button: egui::PointerButton::Secondary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    }]);
    headless.render_events(vec![egui::Event::PointerButton {
        pos: center,
        button: egui::PointerButton::Secondary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    let context = output_text(&headless.render());
    assert!(
        context.contains("Test connection"),
        "the context menu offers the host actions: {context}"
    );

    // Local offers no host actions.
    assert!(made_app::ssh_servers::host_actions(HostId::Local).is_empty());
}

#[test]
fn add_host_form_validates_saves_last_and_selects() {
    if isolated("add_host_form_validates_saves_last_and_selects") {
        return;
    }
    use made_app::ssh_servers::HostField;
    let temp = tempfile::tempdir().unwrap();
    let model = AppModel::from_launch(
        WorkspaceLaunch::Picker {
            picker: WorkspacePicker::new(temp.path()).unwrap(),
            error: None,
        },
        AppOptions::new(),
    );
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.render();
    headless.click(made_app::ui::open_workspace_add_host_id());
    let text = output_text(&headless.render());
    for label in [
        "ADD SSH HOST",
        "Display name",
        "Host or SSH alias",
        "Save host",
        "Cancel",
    ] {
        assert!(text.contains(label), "{label} missing: {text}");
    }
    {
        let form = headless.model.screen_form_mut().unwrap();
        form.host = "bad host".into();
        form.port = "99999".into();
    }
    headless.click(picker_control_id("form-save"));
    let errors: Vec<HostField> = headless
        .model
        .screen_form()
        .unwrap()
        .errors
        .iter()
        .map(|(field, _)| *field)
        .collect();
    assert_eq!(
        errors,
        vec![HostField::Name, HostField::Host, HostField::Port]
    );
    let text = output_text(&headless.render());
    assert!(text.contains("Port must be a number"), "{text}");
    {
        let form = headless.model.screen_form_mut().unwrap();
        form.name = "staging".into();
        form.host = "staging.example.org".into();
        form.port = "2201".into();
    }
    headless.click(picker_control_id("form-save"));
    assert!(
        headless.model.screen_form().is_none(),
        "Save closes the form"
    );
    let hosts = headless.model.screen_hosts();
    assert_eq!(hosts.len(), 2);
    assert_eq!(hosts[1].name, "staging", "a new host is added last");
    assert_eq!(hosts[1].address, "staging.example.org:2201");
    assert_eq!(
        headless.model.open_workspace().unwrap().selected_host(),
        hosts[1].id,
        "a new host is selected"
    );
    // Cancel discards the draft.
    headless.click(made_app::ui::open_workspace_add_host_id());
    headless.model.screen_form_mut().unwrap().name = "draft".into();
    headless.click(picker_control_id("form-cancel"));
    assert!(headless.model.screen_form().is_none());
    assert_eq!(headless.model.screen_hosts().len(), 2);
}

#[test]
fn rows_are_24px_with_inset_fills_and_the_chevron_follows_state() {
    if isolated("rows_are_24px_with_inset_fills_and_the_chevron_follows_state") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_with_worktrees(temp.path()) else {
        return;
    };
    let mut headless = screen_headless(&repo, 1280.0, 800.0, &[]);
    until_git(&mut headless, counts_ready);
    let output = headless.render();
    let row0 = headless
        .response(egui::Id::unique(("made-picker-row", 0)))
        .rect;
    assert!((row0.height() - 24.0).abs() < 0.5, "folder row {row0:?}");
    assert!(
        !headless.model.screen_rows()[0].expanded,
        "rows start collapsed: {:?}",
        headless.model.screen_rows()
    );

    let chevron_color = |output: &egui::FullOutput, row: egui::Rect| {
        path_shapes(output)
            .into_iter()
            .filter(|path| {
                path.points.len() == 3 && !path.closed && row.contains(path_center(path))
            })
            .map(|path| {
                assert_eq!(path.fill, egui::Color32::TRANSPARENT, "no filled shape");
                assert!((path.stroke.width - 1.25).abs() < 0.01, "1.25px stroke");
                let rect = egui::Rect::from_points(&path.points);
                let (long, deep) = (
                    rect.width().max(rect.height()),
                    rect.width().min(rect.height()),
                );
                assert!(
                    (long - 8.0).abs() < 0.01 && (deep - 4.0).abs() < 0.01,
                    "8px tall, 4px deep: {rect:?}"
                );
                path.stroke.color
            })
            .next()
            .expect("folder row chevron")
    };
    assert_eq!(
        chevron_color(&output, row0),
        egui::epaint::ColorMode::Solid(made_app::theme::TEXT_TERTIARY),
        "rest chevron is TEXT_TERTIARY"
    );
    let rest = path_shapes(&output)
        .into_iter()
        .find(|path| path.points.len() == 3 && !path.closed && row0.contains(path_center(path)))
        .unwrap();
    assert!(
        rest.points[1].x > rest.points[0].x,
        "a collapsed chevron points right"
    );
    let hovered = headless.hover(egui::Id::unique(("made-picker-row", 0)));
    assert_eq!(
        chevron_color(&hovered, row0),
        egui::epaint::ColorMode::Solid(made_app::theme::TEXT_SECONDARY),
        "hovered chevron is TEXT_SECONDARY"
    );
    assert!(
        rects_with_fill(&hovered, made_app::theme::BG_HOVER)
            .iter()
            .any(|rect| (rect.left() - row0.left() - 4.0).abs() < 0.5 && row0.contains_rect(*rect)),
        "hover fill is inset 4px"
    );

    // Worktrees rows: 24px, inset BG_SELECTED radius-6 fill on the root.
    let worktree = headless
        .response(egui::Id::unique(("made-worktree-row", 0)))
        .rect;
    assert!(
        (worktree.height() - 24.0).abs() < 0.5,
        "worktree row {worktree:?}"
    );
    let fill = rect_shapes(&output)
        .into_iter()
        .find(|shape| {
            shape.fill == made_app::theme::BG_SELECTED && worktree.contains_rect(shape.rect)
        })
        .expect("selected worktree fill");
    assert_eq!(fill.corner_radius, egui::CornerRadius::same(6));
    assert!(
        (fill.rect.left() - worktree.left() - 4.0).abs() < 0.5,
        "4px inset"
    );
    assert_eq!(fill.stroke, egui::Stroke::NONE, "no outline on rows");

    // A nested row indents 14px.
    headless.model.screen_toggle(0);
    let output = headless.render();
    let nested = headless
        .response(egui::Id::unique(("made-picker-row", 1)))
        .rect;
    let nested_chevron = path_shapes(&output)
        .into_iter()
        .find(|path| path.points.len() == 3 && !path.closed && nested.contains(path_center(path)));
    if let Some(chevron) = nested_chevron {
        assert!(
            (path_center(&chevron).x - (nested.left() + 12.0 + 14.0)).abs() < 1.5,
            "depth 1 indents 14px"
        );
    }
    let selected_color = chevron_color(&output, row0);
    assert_eq!(
        selected_color,
        egui::epaint::ColorMode::Solid(made_app::theme::TEXT_SECONDARY),
        "selected chevron is TEXT_SECONDARY"
    );
    let down = path_shapes(&output)
        .into_iter()
        .find(|path| path.points.len() == 3 && !path.closed && row0.contains(path_center(path)))
        .unwrap();
    assert!(
        down.points[1].y > down.points[0].y,
        "expanded chevron points down"
    );
}

/// Center of the launch bar: the card's in the compact layout, else that of
/// the folder side, which is its left half.
fn footer_center(width: f32) -> f32 {
    let compact = width < 900.0;
    let (margin, _) = made_app::ui::open_workspace_card_margins(compact);
    if compact {
        width / 2.0
    } else {
        margin + 1.0 + (width - 2.0 * margin - 2.0) / 4.0
    }
}

#[test]
fn launch_buttons_share_one_quiet_style() {
    if isolated("launch_buttons_share_one_quiet_style") {
        return;
    }
    for (width, height, button_height) in [(1280.0, 800.0, 26.0), (720.0, 480.0, 24.0)] {
        let temp = tempfile::tempdir().unwrap();
        let mut headless =
            screen_headless(temp.path(), width, height, &[OPENCODE, GROK, CLAUDE_CODE]);
        let output = headless.render();
        let kinds = [
            LaunchKind::Terminal,
            LaunchKind::Tui(CLAUDE_CODE),
            LaunchKind::Tui(GROK),
            LaunchKind::Tui(OPENCODE),
        ];
        let rects: Vec<egui::Rect> = kinds
            .iter()
            .map(|kind| headless.response(launch_id(*kind)).rect)
            .collect();
        assert!(
            rects
                .windows(2)
                .all(|pair| pair[0].right() < pair[1].left()),
            "Terminal first, then catalog order: {rects:?}"
        );
        assert!(
            ((rects[0].left() + rects[3].right()) / 2.0 - footer_center(width)).abs() <= 1.0,
            "{width}px: buttons are centered in the footer: {rects:?}"
        );
        for (kind, rect) in kinds.iter().zip(&rects) {
            assert!(
                (rect.height() - button_height).abs() < 0.5,
                "{kind:?} {rect:?}"
            );
            let shape = rect_shapes(&output)
                .into_iter()
                .find(|shape| shape.rect == *rect)
                .unwrap_or_else(|| panic!("{kind:?} fill"));
            assert_eq!(
                shape.fill,
                made_app::theme::BG_SELECTED,
                "{kind:?} rest fill"
            );
            assert_eq!(shape.corner_radius, egui::CornerRadius::same(6));
            assert_eq!(shape.stroke, egui::Stroke::NONE, "{kind:?} has no stroke");
            let label = kind.label();
            let colors = text_colors(&output, label, height);
            assert!(
                colors.contains(&made_app::theme::TEXT_SECONDARY),
                "{kind:?} rest label is TEXT_SECONDARY: {colors:?}"
            );
            let painted = painted_menu_label(&output, label, *rect);
            assert!(
                (letterform_center_y(&painted) - rect.center().y).abs() < 1.0,
                "{kind:?} label is centered: {:?}",
                painted.line
            );
        }
        assert!(
            !rects_with_fill(&output, made_app::theme::ACCENT)
                .iter()
                .any(|fill| rects.iter().any(|rect| rect.intersects(*fill))),
            "no launch button uses an ACCENT fill"
        );
        for kind in kinds {
            let id = launch_id(kind);
            let rect = headless.response(id).rect;
            let hovered = headless.hover(id);
            let fill = rect_shapes(&hovered)
                .into_iter()
                .find(|shape| shape.rect == rect)
                .unwrap();
            assert_eq!(
                fill.fill,
                made_app::theme::ACCENT_TINT,
                "{kind:?} hover fill"
            );
            assert!(
                text_colors(&hovered, kind.label(), height)
                    .contains(&made_app::theme::TEXT_PRIMARY),
                "{kind:?} hover label is TEXT_PRIMARY"
            );
            let pressed = headless.press_hold(id);
            let fill = rect_shapes(&pressed)
                .into_iter()
                .find(|shape| shape.rect == rect)
                .unwrap();
            assert_eq!(
                fill.fill,
                made_app::theme::BG_HOVER,
                "{kind:?} pressed fill"
            );
            assert!(
                text_colors(&pressed, kind.label(), height)
                    .contains(&made_app::theme::TEXT_PRIMARY),
                "{kind:?} pressed label is TEXT_PRIMARY"
            );
            assert!(
                !text_colors(&pressed, kind.label(), height).contains(&made_app::theme::ACCENT),
                "no accent text"
            );
            // Release away from the button so nothing launches.
            let away = egui::pos2(2.0, 2.0);
            headless.render_events(vec![egui::Event::PointerMoved(away)]);
            headless.render_events(vec![pointer_button(away, false)]);
        }
        // Keyboard focus: the 2px gap and 1.5px FOCUS ring.
        let terminal = headless.response(launch_id(LaunchKind::Terminal)).rect;
        headless.focus(launch_id(LaunchKind::Terminal));
        let focused = headless.render();
        let rings = rect_shapes(&focused)
            .into_iter()
            .filter(|shape| {
                shape.stroke.color == made_app::theme::FOCUS && shape.rect.contains_rect(terminal)
            })
            .collect::<Vec<_>>();
        assert!(
            rings
                .iter()
                .any(|ring| (ring.stroke.width - 1.5).abs() < 0.01
                    && (ring.rect.left() - (terminal.left() - 3.0)).abs() < 0.5),
            "2px gap and 1.5px FOCUS ring: {rings:?}"
        );
        // Left/Right move between launch buttons.
        headless.press_key(egui::Key::ArrowRight);
        headless.render();
        assert_eq!(
            headless.ctx.memory(|memory| memory.focused()),
            Some(launch_id(LaunchKind::Tui(CLAUDE_CODE)))
        );
        // Cmd/Ctrl+Enter activates Terminal for the effective launch path.
        headless.press_key_with_modifiers(egui::Key::Enter, egui::Modifiers::COMMAND);
        assert!(
            !headless.model.is_picker(),
            "Cmd/Ctrl+Enter launches Terminal"
        );
        assert_eq!(
            headless.model.terminal_target(),
            made_app::TerminalTarget::Shell
        );
        assert_eq!(
            headless.model.launch().explorer_root(),
            Some(temp.path().canonicalize().unwrap().as_path())
        );
    }
}

#[test]
fn launch_target_row_is_left_aligned_and_buttons_stay_centered() {
    if isolated("launch_target_row_is_left_aligned_and_buttons_stay_centered") {
        return;
    }
    for (width, height) in [(1280.0, 800.0), (720.0, 480.0)] {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
        let compact = width < 900.0;
        let (margin_x, _) = made_app::ui::open_workspace_card_margins(compact);
        let inset = margin_x + 1.0 + if compact { 10.0 } else { 12.0 };
        let temp = tempfile::tempdir().unwrap();
        // A plain short folder: the buttons' reference position.
        let short = temp.path().join("short");
        fs::create_dir_all(&short).unwrap();
        let mut reference = screen_headless(&short, width, height, &[OPENCODE, GROK, CLAUDE_CODE]);
        reference.render();
        reference.render();
        let reference_rects: Vec<egui::Rect> = reference
            .model
            .open_workspace()
            .unwrap()
            .launch_buttons()
            .iter()
            .map(|button| reference.response(launch_id(button.kind)).rect)
            .collect();
        // A 200-character path inside a repository with all four change
        // kinds: a subfolder, as a repository root lists its worktrees and
        // their pills in the Worktrees list instead.
        let mut long = temp.path().to_path_buf();
        while long.display().to_string().len() < 200 {
            long.push("a-rather-long-folder-name");
        }
        if !repo_with_four_kinds(&long) {
            return;
        }
        fs::create_dir_all(long.join("sub")).unwrap();
        let long = fs::canonicalize(long.join("sub")).unwrap();
        let mut headless = screen_headless(&long, width, height, &[OPENCODE, GROK, CLAUDE_CODE]);
        until_git(&mut headless, counts_ready);
        headless.render();
        let output = headless.render();
        let rects: Vec<egui::Rect> = headless
            .model
            .open_workspace()
            .unwrap()
            .launch_buttons()
            .iter()
            .map(|button| headless.response(launch_id(button.kind)).rect)
            .collect();
        assert_eq!(rects.len(), 4, "Terminal and three TUIs");
        assert_eq!(
            rects, reference_rects,
            "{width}px: the path and pills never move the buttons"
        );
        assert!(
            rects
                .windows(2)
                .all(|pair| pair[0].right() < pair[1].left()),
            "{width}px: Terminal first, then the TUIs, left to right"
        );
        assert!(
            rects
                .iter()
                .all(|rect| (rect.center().y - rects[0].center().y).abs() < 0.5),
            "{width}px: buttons never wrap"
        );
        assert!(
            ((rects[0].left() + rects[3].right()) / 2.0 - footer_center(width)).abs() <= 1.0,
            "{width}px: buttons are centered in the footer: {rects:?}"
        );
        let label = text_rects(&output, "Launch in", height)
            .into_iter()
            .next()
            .expect("Launch in label");
        assert!(
            (label.left() - inset).abs() < 0.5,
            "{width}px: the target row starts at the content inset: {label:?}"
        );
        let indicator = headless.response(picker_control_id("git-indicator")).rect;
        let path = headless.response(picker_control_id("launch-path")).rect;
        assert!(label.right() < indicator.left() && indicator.right() < path.left());
        assert!((label.center().y - path.center().y).abs() < 2.0);
        let top = rects.iter().map(|rect| rect.top()).fold(f32::MAX, f32::min);
        assert!(
            path.bottom() <= top,
            "{width}px: the target row sits above the buttons"
        );
        let full = long.display().to_string();
        let shown_path = text_in_rect(&output, path);
        assert!(
            !shown_path.contains(&full) && shown_path.contains('…'),
            "{width}px: the 200-character path is middle-ellipsized: {shown_path}"
        );
        let text = output_text(&output);
        let shown: Vec<&str> = ["1 conflicted", "1 staged", "1 modified", "1 untracked"]
            .into_iter()
            .filter(|pill| text.contains(pill))
            .collect();
        assert!(
            !shown.is_empty() || width < 900.0,
            "{width}px: pills beside the path: {text}"
        );
        let mut row = vec![label, indicator, path];
        if !shown.is_empty() {
            row.push(headless.response(picker_control_id("launch-pills")).rect);
        }
        for (index, item) in row.iter().enumerate() {
            assert!(screen.contains_rect(*item), "{width}px: {item:?} visible");
            assert!(
                item.right() <= width - inset + 0.5,
                "{width}px: {item:?} past the inset"
            );
            for other in &row[index + 1..] {
                assert!(!item.intersects(*other), "{width}px: target row overlap");
            }
            for rect in &rects {
                assert!(
                    !item.intersects(*rect),
                    "{width}px: {item:?} overlaps {rect:?}"
                );
            }
        }
        for rect in &rects {
            assert!(screen.contains_rect(*rect), "{width}px: {rect:?} visible");
        }
        if compact {
            let tree = headless.response(picker_list_id()).rect;
            assert!(tree.height() >= 4.0 * 24.0, "four tree rows: {tree:?}");
        }
        let hovered =
            output_text(&headless.hover_until_text(picker_control_id("launch-path"), &full));
        assert!(hovered.contains(&full), "full path tooltip: {hovered}");
        let tooltip = output_text(
            &headless.hover_until_text(picker_control_id("git-indicator"), "Git repository"),
        );
        assert!(tooltip.contains("Git repository"), "{tooltip}");
        if shown.len() < 4 {
            assert!(
                tooltip.contains("untracked"),
                "hidden pills are listed on the indicator: {tooltip}"
            );
        } else {
            let pills = output_text(
                &headless.hover_until_text(picker_control_id("launch-pills"), "Changes:"),
            );
            assert!(
                pills.contains("Changes: 1 conflicted · 1 staged · 1 modified · 1 untracked"),
                "{pills}"
            );
        }
    }
}

#[test]
fn open_workspace_card_grows_with_the_window_as_conditional_glass() {
    if isolated("open_workspace_card_grows_with_the_window_as_conditional_glass") {
        return;
    }
    for (width, height) in [(1280.0, 800.0), (1920.0, 1080.0), (720.0, 480.0)] {
        let (margin_x, margin_y) = made_app::ui::open_workspace_card_margins(width < 900.0);
        // The top edge is the larger of the margin and the title-bar band.
        let top = margin_y.max(made_app::theme::Layout::for_window(width, height).content_top());
        let expected = egui::Rect::from_min_max(
            egui::pos2(margin_x, top),
            egui::pos2(width - margin_x, height - margin_y),
        );
        // Backdrop only, then opened over a live workspace.
        for over_workspace in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = fixture_workspace(temp.path(), "ctx", "main.rs");
            let mut model =
                AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
            if over_workspace {
                open_workspace(&mut model, &root);
                model.begin_new_workspace();
            }
            let mut headless = Headless::new(model, width, height);
            headless.render();
            let output = headless.render();
            assert!(headless.model.is_picker());
            let card = largest_rect(&output, made_app::theme::BG_CARD_GLASS)
                .unwrap_or_else(|| panic!("{width}x{height}: fallback glass card"));
            assert!(
                (card.min - expected.min).length() < 0.5
                    && (card.max - expected.max).length() < 0.5,
                "{width}x{height} ({over_workspace}): card {card:?} expected {expected:?}"
            );
            assert!(
                rects_with_fill(&output, made_app::theme::GLASS_SHADOW)
                    .iter()
                    .any(|shadow| shadow.contains_rect(card.shrink(1.0))),
                "a soft shadow under the card"
            );
            assert!(
                rects_with_fill(&output, made_app::theme::GLASS_HIGHLIGHT).is_empty(),
                "glass card header must not paint a top inner highlight"
            );
            assert!(
                rects_with_fill(&output, made_app::theme::BG_HEADER_GLASS)
                    .iter()
                    .any(|header| (header.top() - card.top()).abs() < 0.5),
                "the brand row uses the header glass"
            );
            assert!(
                largest_rect(&output, made_app::theme::BG_CARD)
                    .is_none_or(|opaque| opaque.area() < card.area() / 4.0),
                "no opaque full card"
            );
            // Native backdrop applied: the native tint pair.
            headless.model.set_native_backdrop(NativeBackdropStatus {
                kind: NativeBackdropKind::MacosVibrancy,
                applied: true,
                reason: "test".to_owned(),
            });
            let output = headless.render();
            let native = largest_rect(&output, made_app::theme::BG_CARD_GLASS_NATIVE)
                .expect("native card tint");
            assert!((native.min - expected.min).length() < 0.5);
            assert!(
                !rects_with_fill(&output, made_app::theme::BG_HEADER_GLASS_NATIVE).is_empty(),
                "native header tint"
            );
            // Controls stay legible and inside the card.
            for id in [
                picker_path_id(),
                picker_control_id("close"),
                launch_item("terminal"),
            ] {
                let rect = headless.response(id).rect;
                assert!(card.contains_rect(rect), "{id:?} inside the card");
            }
        }
    }
}

#[test]
fn worktree_pills_and_compact_layout_keep_launch_bar_and_four_rows() {
    if isolated("worktree_pills_and_compact_layout_keep_launch_bar_and_four_rows") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_with_worktrees(temp.path()) else {
        return;
    };
    let work = repo.parent().unwrap().to_path_buf();
    for name in ["three", "four", "five"] {
        assert!(git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &format!("../made-wt/{name}")
            ]
        ));
    }
    let mut headless = screen_headless(&repo, 720.0, 480.0, &[OPENCODE, GROK, CLAUDE_CODE]);
    until_git(&mut headless, counts_ready);
    let output = headless.render();
    let open = headless.model.open_workspace().unwrap();
    assert!(open.worktrees_shown());
    assert_eq!(
        open.worktree_selection(),
        Some(0),
        "the root is preselected"
    );
    let paths: Vec<PathBuf> = open
        .worktrees()
        .iter()
        .map(|item| item.path.clone())
        .collect();
    assert_eq!(paths[0], repo);
    assert_eq!(
        paths[1],
        fs::canonicalize(work.join("made-wt/feature-a")).unwrap()
    );
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 480.0));
    let tree = headless.response(picker_list_id()).rect;
    assert!(tree.height() >= 4.0 * 24.0, "four tree rows: {tree:?}");
    let list = headless.response(made_app::ui::worktree_list_id()).rect;
    assert!(list.height() >= 2.0 * 24.0, "two worktree rows: {list:?}");
    assert!(tree.bottom() <= list.top() + 0.5, "tree above worktrees");
    for button in open.launch_buttons() {
        let rect = headless.response(launch_id(button.kind)).rect;
        assert!(screen.contains_rect(rect), "{button:?} visible at 720×480");
        assert!(
            rect.top() >= list.bottom(),
            "launch bar below the worktrees"
        );
    }
    let text = output_text(&output);
    for pill in ["2 staged", "1 modified", "1 untracked"] {
        assert!(text.contains(pill), "{pill}: {text}");
    }
    assert!(!text.contains("0 "), "no zero pill: {text}");
    assert!(text.contains("feature-a"), "branch label: {text}");
    let hovered = output_text(
        &headless.hover_until_text(egui::Id::unique(("made-worktree-row", 0)), "Changes:"),
    );
    assert!(
        hovered.contains("Changes: 2 staged · 1 modified"),
        "{hovered}"
    );

    // Selecting a worktree retargets the launch path; Up/Down move.
    headless.focus(made_app::ui::worktree_list_id());
    headless.press_key(egui::Key::ArrowDown);
    headless.render();
    assert_eq!(
        headless
            .model
            .open_workspace()
            .unwrap()
            .effective_launch_path(),
        Some(fs::canonicalize(work.join("made-wt/feature-a")).unwrap())
    );
    // No text below 10px and every control target at least 24×24.
    let output = headless.render();
    for (text, size) in all_text_sizes(&output) {
        assert!(size >= 10.0, "{text:?} is {size}px");
    }
    let mut targets = vec![
        picker_control_id("up"),
        picker_control_id("refresh"),
        picker_control_id("close"),
        made_app::ui::open_workspace_add_host_id(),
        made_app::ui::open_workspace_host_id(HostId::Local),
    ];
    targets.extend(open_ids(&headless));
    for id in targets {
        let rect = headless.response(id).rect;
        assert!(
            rect.width() >= 24.0 && rect.height() >= 24.0,
            "{id:?} {rect:?}"
        );
    }
}

fn open_ids(headless: &Headless) -> Vec<egui::Id> {
    headless
        .model
        .open_workspace()
        .unwrap()
        .launch_buttons()
        .iter()
        .map(|button| launch_id(button.kind))
        .collect()
}

#[test]
fn address_bar_navigates_on_enter_and_reports_invalid_paths_inline() {
    if isolated("address_bar_navigates_on_enter_and_reports_invalid_paths_inline") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    fs::create_dir_all(root.join("work/api")).unwrap();
    fs::write(root.join("file.txt"), "x").unwrap();
    let mut headless = screen_headless(&root, 1280.0, 800.0, &[]);
    headless.render();
    headless.model.picker_select(0).unwrap();
    let selected = headless.model.open_workspace().unwrap().launch_target();
    assert_eq!(selected, Some(root.join("work")));
    // An absolute path on every platform (a Windows path needs its drive).
    let missing = root.join("definitely-not-here").display().to_string();
    let attempts = [
        ("work/api", "Path must be absolute"),
        (missing.as_str(), "Folder not found"),
    ];
    let file = root.join("file.txt").display().to_string();
    for (text, reason) in attempts
        .iter()
        .copied()
        .chain([(file.as_str(), "Not a folder")])
    {
        headless.click(picker_path_id());
        let mut events = vec![egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }];
        events.extend(typed_events(text));
        headless.render_events(events);
        headless.press_key(egui::Key::Enter);
        let output = headless.render();
        assert!(
            output_text(&output).contains(reason),
            "{reason}: {}",
            output_text(&output)
        );
        assert!(
            headless.model.is_picker(),
            "an invalid path never closes the screen"
        );
        assert_eq!(
            headless.model.open_workspace().unwrap().launch_target(),
            selected
        );
        assert_eq!(
            headless.ctx.memory(|memory| memory.focused()),
            Some(picker_path_id()),
            "the typed text stays editable"
        );
        headless.press_key(egui::Key::Escape);
        headless.render();
        assert!(
            headless.model.is_picker(),
            "Escape while editing keeps the screen"
        );
        assert!(headless.model.screen_address_error().is_none());
    }
    // A valid absolute path with whitespace and a trailing separator.
    headless.click(picker_path_id());
    let mut events = vec![egui::Event::Key {
        key: egui::Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    }];
    events.extend(typed_events(&format!(
        " {}{} ",
        root.join("work").display(),
        std::path::MAIN_SEPARATOR
    )));
    headless.render_events(events);
    headless.press_key(egui::Key::Enter);
    headless.render();
    let open = headless.model.open_workspace().unwrap();
    assert_eq!(open.launch_target(), Some(root.join("work")));
    assert_eq!(headless.model.screen_selection(), None);
    assert_eq!(
        headless.model.launch().picker().unwrap().current_dir(),
        root.join("work"),
        "Enter re-roots at the pasted folder"
    );
}

// ── Update UI (add-release-auto-update task 6.1) ───────────────────────────

#[derive(Clone, Default)]
struct FakeUpdates {
    kept: Option<String>,
    offer: Option<String>,
    check_delay: Duration,
    calls: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl made_app::updates::UpdateCapability for FakeUpdates {
    fn kept(&mut self) -> Option<String> {
        self.kept.clone()
    }
    fn check(&mut self) -> Result<Option<String>, made_app::updates::UpdateFailure> {
        std::thread::sleep(self.check_delay);
        self.calls.lock().unwrap().push("check".into());
        Ok(self.offer.clone())
    }
    fn download(&mut self, version: &str) -> Result<String, made_app::updates::UpdateFailure> {
        Ok(version.to_owned())
    }
    fn restarter(&self) -> made_app::updates::Restarter {
        let calls = self.calls.clone();
        Box::new(move |version: &str| {
            calls.lock().unwrap().push(format!("restart {version}"));
            Ok(())
        })
    }
}

fn installed_updates(model: &mut AppModel, fake: &FakeUpdates) {
    let store = made_app::preferences::PreferenceStore::from_app_paths();
    model.set_updates(
        made_app::updates::UpdateScheduler::start(Box::new(fake.clone()), false, Instant::now()),
        store,
    );
}

fn accent_dots_in(output: &egui::FullOutput, rect: egui::Rect) -> usize {
    circle_shapes(output)
        .iter()
        .filter(|circle| {
            circle.fill == made_app::theme::ACCENT && rect.expand(1.0).contains(circle.center)
        })
        .count()
}

fn wordmark_rect(headless: &Headless) -> egui::Rect {
    headless.response(made_app::theme::wordmark_id()).rect
}

/// The wordmark target plus the part of the wordmark-to-icon gap the
/// superscript update dot may use.
fn wordmark_dot_area(headless: &Headless) -> egui::Rect {
    let rect = wordmark_rect(headless);
    egui::Rect::from_min_max(rect.min, egui::pos2(rect.right() + 12.0, rect.bottom()))
}

#[test]
fn update_indicator_appears_only_when_ready_on_the_active_header_wordmark() {
    if isolated("update_indicator_appears_only_when_ready_on_the_active_header_wordmark") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "update-dot", "main.rs");
    for (width, height) in [(1280.0, 800.0), (720.0, 480.0)] {
        // Non-installed and installed-without-ready builds show no indicator.
        let mut rects = Vec::new();
        for ready in [None, Some("0.3.0")] {
            let mut model =
                AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
            let fake = FakeUpdates {
                kept: ready.map(str::to_owned),
                ..FakeUpdates::default()
            };
            installed_updates(&mut model, &fake);
            let id = open_workspace(&mut model, &root);
            let mut headless = Headless::new(model, width, height);
            wait_explorer_ready(&mut headless, id);
            headless.pump_until(|model| model.update_ready() == ready.is_some());
            let output = headless.render();
            let rect = wordmark_rect(&headless);
            rects.push(rect);
            assert_eq!(
                accent_dots_in(&output, wordmark_dot_area(&headless)),
                usize::from(ready.is_some()),
                "{width}x{height} ready={ready:?}"
            );
            let name = if ready.is_some() {
                "About, update ready"
            } else {
                "About"
            };
            headless.ctx.enable_accesskit();
            let output = headless.render();
            let (role, label, _) = accesskit_row_state(&output, made_app::theme::wordmark_id());
            assert_eq!(role, egui::Role::Button);
            assert_eq!(
                label.as_deref(),
                Some(name),
                "accessibility name at {width}x{height}"
            );
        }
        assert_eq!(
            rects[0], rects[1],
            "the indicator never changes the wordmark target"
        );
    }

    // A non-installed build never shows it; the picker wordmark never does.
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    let output = headless.render();
    assert_eq!(accent_dots_in(&output, wordmark_dot_area(&headless)), 0);

    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    installed_updates(
        &mut model,
        &FakeUpdates {
            kept: Some("0.3.0".into()),
            ..FakeUpdates::default()
        },
    );
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.pump_until(AppModel::update_ready);
    let picker = headless.render();
    assert!(
        circle_shapes(&picker)
            .iter()
            .all(|circle| circle.fill != made_app::theme::ACCENT
                || circle.radius != made_app::theme::UPDATE_DOT_RADIUS),
        "the picker wordmark never shows the indicator"
    );
    // Opening a workspace shows the ready update again.
    let id = open_workspace(&mut headless.model, &root);
    wait_explorer_ready(&mut headless, id);
    headless.render();
    let output = headless.render();
    assert_eq!(
        accent_dots_in(&output, wordmark_dot_area(&headless)),
        1,
        "dots: {:?} wordmark: {:?}",
        circle_shapes(&output)
            .iter()
            .map(|c| (c.center, c.radius))
            .collect::<Vec<_>>(),
        wordmark_rect(&headless)
    );
}

#[test]
fn about_updates_section_shows_status_and_controls_for_the_build() {
    if isolated("about_updates_section_shows_status_and_controls_for_the_build") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "update-about", "main.rs");

    // Non-installed: the status line only, no controls, no error treatment.
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, id);
    headless.click(made_app::theme::wordmark_id());
    let text = output_text(&headless.render());
    assert!(
        text.contains("UPDATES") && text.contains("Updates are not available for this build."),
        "{text}"
    );
    for absent in ["Check for updates", "Restart to update"] {
        assert!(
            !text.contains(absent),
            "{absent} in a non-installed build: {text}"
        );
    }

    // Installed, nothing ready, automatic checks off.
    for (width, height) in [(1280.0, 800.0), (720.0, 480.0)] {
        let mut model =
            AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
        let fake = FakeUpdates {
            check_delay: Duration::from_millis(400),
            ..FakeUpdates::default()
        };
        installed_updates(&mut model, &fake);
        let id = open_workspace(&mut model, &root);
        let mut headless = Headless::new(model, width, height);
        wait_explorer_ready(&mut headless, id);
        headless.click(made_app::theme::wordmark_id());
        let text = output_text(&headless.render());
        for expected in [
            "UPDATES",
            "Not checked for updates yet.",
            "Check for updates",
            "Check for updates automatically",
        ] {
            assert!(
                text.contains(expected),
                "missing {expected:?} at {width}x{height}: {text}"
            );
        }
        assert!(!text.contains("Restart to update"));

        headless.click(made_app::ui::about_update_check_id());
        assert!(headless.model.updates().busy());
        assert!(output_text(&headless.render()).contains("Checking for updates"));
        headless.click(made_app::ui::about_update_check_id());
        headless.pump_until(|model| !model.updates().busy());
        assert_eq!(
            fake.calls.lock().unwrap().len(),
            1,
            "Check for updates is unavailable while a check runs"
        );
        assert!(output_text(&headless.render()).contains("Up to date. Last checked just now."));

        assert!(!headless.model.updates().automatic());
        headless.click(made_app::ui::about_update_automatic_id());
        headless.pump_until(|model| !model.updates().busy());
        assert!(
            headless.model.updates().automatic(),
            "the toggle changes the REL-10 choice"
        );
        assert!(
            made_app::preferences::PreferenceStore::from_app_paths()
                .unwrap()
                .load()
                .automatic_checks
        );
        headless.click(made_app::ui::about_update_automatic_id());
        assert!(
            !made_app::preferences::PreferenceStore::from_app_paths()
                .unwrap()
                .load()
                .automatic_checks
        );

        let window = headless
            .ctx
            .memory(|memory| {
                let pane = headless.model.workspace(id).unwrap().pane_id().to_owned();
                memory.area_rect(egui::Id::unique(("made-about-window", pane.as_str())))
            })
            .expect("About window rect");
        headless.pump_until(|model| !model.updates().busy());
        for control in [
            made_app::ui::about_update_check_id(),
            made_app::ui::about_update_automatic_id(),
        ] {
            assert!(
                window.contains_rect(headless.response(control).rect),
                "control clipped at {width}x{height}"
            );
            assert!(
                headless.response(control).rect.height() >= 24.0,
                "minimum target"
            );
            headless.focus(control);
            let focused = headless.render();
            assert!(
                !focus_ring_rects(&focused, headless.response(control).rect.expand(6.0)).is_empty(),
                "visible focus ring on {control:?} (focused: {:?})",
                headless.ctx.memory(|memory| memory.focused())
            );
        }
    }
}

#[test]
fn restart_confirmation_lives_inside_about_and_not_now_touches_nothing() {
    if isolated("restart_confirmation_lives_inside_about_and_not_now_touches_nothing") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let first = fixture_workspace(temp.path(), "update-one", "main.rs");
    let second = fixture_workspace(temp.path(), "update-two", "lib.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let fake = FakeUpdates {
        kept: Some("0.3.0".into()),
        ..FakeUpdates::default()
    };
    installed_updates(&mut model, &fake);
    let one = open_workspace(&mut model, &first);
    let two = open_workspace(&mut model, &second);
    let mut headless = Headless::new(model, 720.0, 480.0);
    wait_explorer_ready(&mut headless, two);
    headless.pump_until(AppModel::update_ready);
    let confirmation = made_app::ui::restart_confirmation_text("0.3.0");

    headless.click(made_app::theme::wordmark_id());
    let text = output_text(&headless.render());
    assert!(
        text.contains("Made 0.3.0 is ready to install.") && text.contains("Restart to update"),
        "{text}"
    );
    headless.click(made_app::ui::about_update_restart_id());
    let text = output_text(&headless.render());
    for expected in [
        "0.3.0",
        "running programs and SSH sessions",
        "will not be restored",
        "Restart now",
        "Not now",
    ] {
        assert!(text.contains(expected), "missing {expected:?}: {text}");
    }
    assert!(
        !confirmation.contains("OpenCode") && !confirmation.contains("Grok"),
        "{confirmation}"
    );
    let pane = headless.model.workspace(two).unwrap().pane_id().to_owned();
    let window = headless
        .ctx
        .memory(|memory| memory.area_rect(egui::Id::unique(("made-about-window", pane.as_str()))))
        .unwrap();
    assert!(
        window.contains_rect(
            headless
                .response(made_app::ui::about_update_not_now_id())
                .rect
        ),
        "the compact card fits the confirmation"
    );

    headless.click(made_app::ui::about_update_not_now_id());
    let text = output_text(&headless.render());
    assert!(
        !text.contains("Restart now"),
        "Not now dismisses the confirmation"
    );
    assert!(fake.calls.lock().unwrap().is_empty());
    for id in [one, two] {
        assert!(
            headless.model.workspace(id).is_some(),
            "workspaces untouched"
        );
    }

    // Closing About dismisses it; reopening shows the ready state only.
    headless.click(made_app::ui::about_update_restart_id());
    assert!(output_text(&headless.render()).contains("Restart now"));
    headless.click(made_app::theme::wordmark_id());
    headless.render();
    headless.click(made_app::theme::wordmark_id());
    let text = output_text(&headless.render());
    assert!(
        text.contains("Restart to update") && !text.contains("Restart now"),
        "{text}"
    );
    assert!(!text.contains(&confirmation[..20]));

    // Restart now closes every workspace, then hands 0.3.0 to the updater.
    headless.click(made_app::ui::about_update_restart_id());
    assert!(output_text(&headless.render()).contains("Restart now"));
    headless.click(made_app::ui::about_update_restart_now_id());
    assert_eq!(
        *fake.calls.lock().unwrap(),
        vec!["restart 0.3.0".to_owned()],
        "ready={:?} restarting={}",
        headless.model.updates().ready_version(),
        headless.model.update_restarting()
    );
    assert!(headless.model.update_restarting());
    for id in [one, two] {
        let running = headless
            .model
            .workspace(id)
            .and_then(Workbench::terminal)
            .is_some_and(|terminal| terminal.is_running());
        assert!(
            !running,
            "workspace {id:?} must be closed before the update applies"
        );
    }
}

// ---- Claude Code menu row and tab presentation ------------------------------

#[cfg(target_os = "linux")]
const CLAUDE_ESC_WORKING: &[u8] = b"\x1b]7501;state=working:app=claude-code\x07";
#[cfg(target_os = "linux")]
const CLAUDE_ESC_IDLE: &[u8] = b"\x1b]7501;state=idle:app=claude-code\x07";
#[cfg(target_os = "linux")]
const CLAUDE_ESC_CLEAR: &[u8] = b"\x1b]7501;state=clear:app=claude-code\x07";

/// Assert the 16px official Claude mark is painted inside `area`, left of
/// `left_of`, with its shipped colors.
fn assert_claude_mark(
    headless: &Headless,
    output: &egui::FullOutput,
    area: egui::Rect,
    left_of: f32,
    what: &str,
) {
    let image = painted_images(output)
        .into_iter()
        .find(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && area.contains_rect(image.rect)
                && image.rect.right() <= left_of - 1.0
        })
        .unwrap_or_else(|| panic!("{what}: no 16px image in the leading slot"));
    let px = (output.pixels_per_point * image.rect.size()).round();
    assert_eq!(
        image.texture,
        embedded_svg_texture(
            &headless.ctx,
            "bytes://claude-code.svg",
            include_bytes!("../assets/claude-code.svg"),
            px.x as u32,
            px.y as u32,
        ),
        "{what}: the 16px image must match claude-code.svg"
    );
    assert_eq!(
        image.tint,
        egui::Color32::WHITE,
        "{what}: the mark keeps its colors"
    );
}

/// Whether a 16px image is painted in `area` left of `left_of`.
#[cfg(target_os = "linux")]
fn has_leading_image(output: &egui::FullOutput, area: egui::Rect, left_of: f32) -> bool {
    painted_images(output).into_iter().any(|image| {
        (image.rect.width() - 16.0).abs() < 0.75
            && (image.rect.height() - 16.0).abs() < 0.75
            && area.contains_rect(image.rect)
            && image.rect.right() <= left_of - 1.0
    })
}

/// Stage the shipped Claude Code plugin beside the test executable: its
/// directory and an executable hook binary, which together count as present.
fn stage_claude_plugin() {
    let hook = made_platform::install_root_from_current_executable(
        made_platform::PlatformFamily::current(),
    )
    .expect("install root")
    .join("plugins")
    .join("claude-code-made")
    .join("bin")
    .join(format!(
        "made-claude-status{}",
        std::env::consts::EXE_SUFFIX
    ));
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[cfg(target_os = "linux")]
struct ClaudeFixture {
    headless: Headless,
    id: WorkspaceId,
    root: PathBuf,
    emit: PathBuf,
    spool: PathBuf,
    claude_pid: u32,
}

#[cfg(target_os = "linux")]
impl ClaudeFixture {
    fn new(temp: &Path) -> Self {
        stage_claude_plugin();
        let root = fixture_workspace(temp, "project-alpha", "main.rs");
        let mut model = AppModel::from_launch(
            WorkspaceLaunch::waiting_for_picker(),
            AppOptions::new().with_compatible_tuis([CLAUDE_CODE]),
        );
        let id = open_workspace(&mut model, &root);
        let mut headless = Headless::new(model, 1280.0, 800.0);
        headless.ctx.enable_accesskit();
        wait_explorer_ready(&mut headless, id);
        headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0
        });
        let emit = temp.join("emit.bin");
        std::fs::write(&emit, b"").unwrap();
        let workbench = headless.model.workspace_mut(id).unwrap();
        let spool = PathBuf::from(
            workbench
                .terminal()
                .unwrap()
                .options()
                .env
                .iter()
                .find(|(key, _)| key == "MADE_CLAUDE_SPOOL")
                .expect("the shell tab has a spool")
                .1
                .clone(),
        );
        let shell = workbench.terminal().and_then(made_app::TerminalPane::pid);
        // A foreground child of the shell stands in for Claude Code: it keeps
        // the shell off its prompt and relays whatever the test appends, also
        // what is there before it opens the file.
        type_terminal_command(workbench, &format!("tail -n +1 -f '{}'", emit.display()));
        let shell = shell.expect("shell pid");
        let deadline = Instant::now() + Duration::from_secs(10);
        let claude_pid = loop {
            headless.render();
            let found = std::process::Command::new("pgrep")
                .args(["-P", &shell.to_string(), "tail"])
                .output()
                .ok()
                .and_then(|out| {
                    String::from_utf8_lossy(&out.stdout)
                        .trim()
                        .parse::<u32>()
                        .ok()
                });
            if let Some(pid) = found {
                break pid;
            }
            assert!(Instant::now() < deadline, "tail did not start");
            std::thread::sleep(Duration::from_millis(20));
        };
        Self {
            headless,
            id,
            root,
            emit,
            spool,
            claude_pid,
        }
    }

    fn emit(&self, bytes: &[u8]) {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&self.emit)
            .unwrap();
        file.write_all(bytes).unwrap();
    }

    fn hook(&self, cwd: &Path, event: &str, status: &str, title: &str) {
        use std::io::Write;
        let line = json!({
            "at": "t", "sessionId": "s1", "cwd": cwd, "event": event, "notification": "",
            "status": status, "title": title, "pids": [4_000_000u32, self.claude_pid],
        });
        let shell = self
            .headless
            .model
            .workspace(self.id)
            .and_then(Workbench::terminal)
            .and_then(made_app::TerminalPane::pid)
            .unwrap();
        let mut line = line;
        line["pids"] = json!([4_000_000u32, self.claude_pid, shell]);
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&self.spool)
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }

    fn tab(&mut self) -> egui::Rect {
        self.headless.render();
        self.headless.response(workspace_tab_id(self.id)).rect
    }

    /// Render until `ready` accepts the tab's painted output.
    fn until(
        &mut self,
        mut ready: impl FnMut(&egui::FullOutput, egui::Rect) -> bool,
    ) -> egui::FullOutput {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let output = self.headless.render();
            let tab = self.headless.response(workspace_tab_id(self.id)).rect;
            if ready(&output, tab) || Instant::now() >= deadline {
                return output;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn labeled(&mut self, label: &str) -> egui::FullOutput {
        let label = label.to_owned();
        self.until(move |output, tab| {
            text_rects(output, &label, 55.0)
                .iter()
                .any(|rect| tab.contains_rect(*rect))
        })
    }

    fn hover_tab(&mut self, needle: &str) -> String {
        let id = workspace_tab_id(self.id);
        output_text(&self.headless.hover_until_text(id, needle))
    }
}

#[cfg(target_os = "linux")]
fn tab_has_label(fixture: &mut ClaudeFixture, output: &egui::FullOutput, label: &str) -> bool {
    let tab = fixture.tab();
    text_rects(output, label, 55.0)
        .iter()
        .any(|rect| tab.contains_rect(*rect))
}

#[cfg(target_os = "linux")]
#[test]
fn protocol_status_paints_one_busy_dot_with_the_window_title_tooltip() {
    if isolated("protocol_status_paints_one_busy_dot_with_the_window_title_tooltip") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = ClaudeFixture::new(temp.path());
    let output = fixture.headless.render();
    assert!(
        !tab_has_label(&mut fixture, &output, "Claude Code"),
        "a plain shell is not branded"
    );

    // Protocol only: no hook record, so no live owned session.
    fixture.emit(b"\x1b]0;Refactor parser\x07");
    fixture.emit(CLAUDE_ESC_WORKING);
    // The tab is labeled with the session title.
    let output = fixture.labeled("Refactor parser");
    let tab = fixture.tab();
    let dots = tab_session_dots(&output, tab);
    assert_eq!(
        dots.len(),
        1,
        "one protocol-only dot without a live session"
    );
    assert_session_dot_color(&dots[0], made_app::theme::ACCENT, "the busy dot");
    let label = text_rects(&output, "Refactor parser", 55.0)
        .into_iter()
        .find(|rect| tab.contains_rect(*rect))
        .unwrap();
    assert_claude_mark(&fixture.headless, &output, tab, label.left(), "the tab");
    assert!(
        text_rects(&output, "project-alpha", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "the folder label is replaced"
    );
    let hovered = fixture.hover_tab("Refactor parser");
    assert!(
        hovered.contains("Refactor parser\nRunning · Claude Code"),
        "tooltip is the window title and the summary: {hovered}"
    );
    assert!(
        hovered.contains(&fixture.root.display().to_string()),
        "the tooltip names the folder: {hovered}"
    );
    let output = fixture.headless.render();
    let (role, name, _) = accesskit_row_state(&output, workspace_tab_id(fixture.id));
    assert_eq!(role, egui::Role::Tab);
    assert_eq!(
        name.as_deref(),
        Some("Claude Code — Refactor parser — Running")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn the_window_title_never_reaches_the_copied_report_or_the_log() {
    if isolated("the_window_title_never_reaches_the_copied_report_or_the_log") {
        return;
    }
    const MARKER: &str = "TITLE-MARKER-7f3a9c";
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = ClaudeFixture::new(temp.path());
    let id = fixture.id;
    fixture.emit(format!("\u{1b}]0;{MARKER}\u{7}").as_bytes());
    fixture.emit(CLAUDE_ESC_WORKING);
    fixture.labeled(MARKER);
    // The title is read, for the tooltip only.
    let hovered = fixture.hover_tab(MARKER);
    assert!(hovered.contains(MARKER), "{hovered}");

    // Open the diagnostics with the title live so every report path runs.
    open_about_diagnostics(&mut fixture.headless, id);
    // The tab label may show the title; the About card never does.
    let output = fixture.headless.render();
    let pane = fixture
        .headless
        .model
        .workspace(id)
        .unwrap()
        .pane_id()
        .to_owned();
    let about = fixture
        .headless
        .ctx
        .memory(|memory| memory.area_rect(egui::Id::unique(("made-about-window", pane.as_str()))))
        .expect("about window");
    let shown = text_in_rect(&output, about);
    assert!(!shown.contains(MARKER), "the About panel: {shown}");
    let workbench = fixture.headless.model.workspace(id).unwrap();
    let report = workbench.sanitized_diagnostics_text();
    assert!(report.contains("claude status:"), "{report}");
    assert!(!report.contains(MARKER), "the copied report: {report}");
    let log = std::fs::read_to_string(isolated_log_path()).unwrap_or_default();
    assert!(!log.contains(MARKER), "the log: {log}");
}

#[cfg(target_os = "linux")]
#[test]
fn hook_only_dots_go_busy_then_attention_and_ignore_the_glyph_title() {
    if isolated("hook_only_dots_go_busy_then_attention_and_ignore_the_glyph_title") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = ClaudeFixture::new(temp.path());
    let cwd = fixture.root.clone();
    // No protocol status: the glyph title must not be read.
    fixture.emit("\u{1b}]0;◐ Refactor parser\u{7}".as_bytes());
    fixture.hook(&cwd, "SessionStart", "idle", "");
    let output = fixture.labeled("Claude Code");
    let tab = fixture.tab();
    let dots = tab_session_dots(&output, tab);
    assert_eq!(dots.len(), 1);
    assert_session_dot_color(&dots[0], made_app::theme::TEXT_TERTIARY, "the idle dot");

    fixture.hook(&cwd, "UserPromptSubmit", "working", "");
    let output = fixture.until(|output, tab| {
        tab_session_dots(output, tab)
            .first()
            .is_some_and(|dot| dot.fill == made_app::theme::ACCENT)
    });
    let tab = fixture.tab();
    assert_session_dot_color(
        &tab_session_dots(&output, tab)[0],
        made_app::theme::ACCENT,
        "busy",
    );
    fixture.hook(&cwd, "PermissionRequest", "attention", "");
    let output = fixture.until(|output, tab| {
        tab_session_dots(output, tab)
            .first()
            .is_some_and(|dot| dot.fill == made_app::theme::WARNING)
    });
    let tab = fixture.tab();
    assert_session_dot_color(
        &tab_session_dots(&output, tab)[0],
        made_app::theme::WARNING,
        "attention",
    );
    let hovered = fixture.hover_tab("Claude Code");
    assert!(
        hovered.contains("Claude Code\nNeeds attention"),
        "the window title is ignored without a protocol status: {hovered}"
    );
    assert!(!hovered.contains("Refactor parser"), "{hovered}");

    // A renamed session title arrives with the next prompt.
    fixture.hook(&cwd, "UserPromptSubmit", "working", "foo");
    let hovered = fixture.hover_tab("foo\nRunning");
    assert!(hovered.contains("foo\nRunning"), "{hovered}");
}

#[cfg(target_os = "linux")]
#[test]
fn empty_and_hostile_window_titles_fall_back_or_are_sanitized() {
    if isolated("empty_and_hostile_window_titles_fall_back_or_are_sanitized") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = ClaudeFixture::new(temp.path());
    fixture.emit(b"\x1b]0;\x07");
    fixture.emit(CLAUDE_ESC_WORKING);
    fixture.labeled("Claude Code");
    let hovered = fixture.hover_tab("Running");
    assert!(
        hovered.contains("Claude Code\nRunning"),
        "an empty window title falls back: {hovered}"
    );

    let hostile = format!("a\u{202e}b\tc{}", "x".repeat(300));
    fixture.emit(format!("\u{1b}]0;{hostile}\u{7}").as_bytes());
    let hovered = fixture.hover_tab("abc");
    assert!(!hovered.contains('\u{202e}'), "{hovered:?}");
    assert!(
        hovered.contains("abc"),
        "bidi controls are removed: {hovered:?}"
    );
    assert!(
        !hovered.contains(&"x".repeat(130)),
        "capped at 120: {hovered:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn clearing_returns_the_folder_label_path_tooltip_and_terminal_glyph() {
    if isolated("clearing_returns_the_folder_label_path_tooltip_and_terminal_glyph") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = ClaudeFixture::new(temp.path());
    fixture.emit(CLAUDE_ESC_IDLE);
    fixture.labeled("Claude Code");
    fixture.emit(CLAUDE_ESC_CLEAR);
    let output = fixture.labeled("project-alpha");
    let tab = fixture.tab();
    assert!(
        text_rects(&output, "Claude Code", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "the Claude Code label is gone"
    );
    assert!(tab_session_dots(&output, tab).is_empty());
    assert!(
        !has_leading_image(&output, tab, tab.right()),
        "the terminal glyph returns instead of an image"
    );
    let hovered = fixture.hover_tab(&fixture.root.display().to_string());
    assert!(
        hovered.contains(&fixture.root.display().to_string()),
        "the full-path tooltip returns: {hovered}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn claude_code_takes_over_a_grok_tab_and_hands_it_back() {
    if isolated("claude_code_takes_over_a_grok_tab_and_hands_it_back") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = ClaudeFixture::new(temp.path());
    let shell = fixture
        .headless
        .model
        .workspace(fixture.id)
        .and_then(Workbench::terminal)
        .and_then(made_app::TerminalPane::pid)
        .unwrap();
    write_grok_inventory(&[
        json!({"pid": shell, "session_id": "g1", "cwd": "/tmp/made-grok-missing", "opened_at": "2024-01-01T00:00:01Z"}),
        json!({"pid": shell, "session_id": "g2", "cwd": "/tmp/made-grok-missing", "opened_at": "2024-01-01T00:00:02Z"}),
    ]);
    let output = fixture.labeled("Grok Build");
    let tab = fixture.tab();
    assert_status_dot(
        &output,
        tab,
        made_app::theme::TEXT_TERTIARY,
        "two idle Grok sessions",
    );

    fixture.emit(CLAUDE_ESC_WORKING);
    let output = fixture.labeled("Claude Code");
    let tab = fixture.tab();
    assert_eq!(
        tab_session_dots(&output, tab).len(),
        1,
        "only the Claude Code dot while it is present"
    );
    assert!(
        text_rects(&output, "Grok Build", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "Grok Build yields to Claude Code"
    );

    fixture.emit(CLAUDE_ESC_CLEAR);
    let output = fixture.labeled("Grok Build");
    let tab = fixture.tab();
    assert_eq!(
        tab_session_dots(&output, tab).len(),
        1,
        "the Grok dot returns after Claude Code ends"
    );
}

#[cfg(unix)]
#[test]
fn a_direct_claude_code_tab_is_branded_before_any_status() {
    if isolated("a_direct_claude_code_tab_is_branded_before_any_status") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;

    let bin = std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .next()
        .expect("isolated bin");
    let claude = bin.join("claude");
    std::fs::write(
        &claude,
        "#!/bin/sh\n[ \"$1\" = agents ] && exit 0\nsleep 30\n",
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "current", "main.rs");
    let (mut headless, first) = menu_model(&root, &[CLAUDE_CODE]);
    headless.ctx.enable_accesskit();
    headless.click(top_action_id("open-folder"));
    headless.click(launch_item("claude"));
    let mut direct = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while direct.is_none() && Instant::now() < deadline {
        headless.render();
        direct = headless.model.workspace_ids().find(|id| *id != first);
        std::thread::sleep(Duration::from_millis(20));
    }
    let direct = direct.expect("the Claude Code tab opened");
    headless.pump_until(|model| {
        model
            .workspace(direct)
            .and_then(Workbench::terminal)
            .is_some_and(made_app::TerminalPane::is_running)
    });
    assert!(
        headless
            .model
            .workspace(first)
            .and_then(Workbench::terminal)
            .is_some_and(made_app::TerminalPane::is_running),
        "the current tab keeps running"
    );
    headless.render();
    let output = headless.render();
    let tab = headless.response(workspace_tab_id(direct)).rect;
    let label = text_rects(&output, "Claude Code", 55.0)
        .into_iter()
        .find(|rect| tab.contains_rect(*rect))
        .expect("a direct launch is labeled Claude Code before any status");
    assert_claude_mark(&headless, &output, tab, label.left(), "the direct tab");
    assert!(
        tab_session_dots(&output, tab).is_empty(),
        "no dot before any status or record"
    );
    let id = workspace_tab_id(direct);
    let folder = headless.model.workspace(direct).unwrap().explorer_root();
    let folder = folder.expect("a folder").display().to_string();
    let hovered = output_text(&headless.hover_until_text(id, &folder));
    assert!(
        hovered.contains(&format!("Claude Code\n{folder}")),
        "the tooltip names the program and its folder: {hovered}"
    );
    let output = headless.render();
    let (_, name, _) = accesskit_row_state(&output, id);
    assert_eq!(name.as_deref(), Some("Claude Code"));

    // No OpenCode session action or strip is rendered for any program.
    headless.render();
    let text = output_text(&headless.render());
    assert!(
        headless
            .ctx
            .read_response(top_workspace_action_id(direct, "sessions"))
            .is_none(),
        "no Sessions action while Claude Code runs"
    );
    assert!(!text.contains("No OpenCode sessions"), "{text}");
    assert!(!text.contains("Open OpenCode in the terminal."), "{text}");
    // The About headline never falls back to OpenCode's inactive sentence:
    // it is Claude Code's row unless another row is actionable.
    let headline = made_app::ui::about_headline(headless.model.workspace(direct).unwrap());
    assert_ne!(headline, "OpenCode is not running.");
}

#[test]
fn claude_code_diagnostics_row_stays_hidden_until_revealed() {
    if isolated("claude_code_diagnostics_row_stays_hidden_until_revealed") {
        return;
    }
    stage_claude_plugin();
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "hidden-row", "main.rs");
    let (mut headless, id) = menu_model(&root, &[CLAUDE_CODE]);
    headless.click(made_app::theme::wordmark_id());
    let before = output_text(&headless.render());
    assert!(
        !before.contains("Claude Code is not running.")
            && !before.contains("Claude Code is not on PATH."),
        "the row is hidden until Show diagnostics is activated: {before}"
    );
    let pane_id = headless.model.workspace(id).unwrap().pane_id().to_owned();
    headless.click(about_diagnostics_toggle_id(&pane_id));
    settle_about_animation(&mut headless);
    let after = output_text(&headless.render());
    assert!(
        after.contains("Claude Code is not running."),
        "an explicit catalog without detection uses the running state: {after}"
    );
    let grok = after.find("Grok Build is not on PATH.").expect("grok row");
    let claude = after.find("Claude Code is not running.").unwrap();
    assert!(
        claude < grok,
        "the Claude Code row precedes the Grok Build row in alphabetical order"
    );
}

#[test]
fn claude_code_row_is_not_on_path_without_a_catalog_entry() {
    if isolated("claude_code_row_is_not_on_path_without_a_catalog_entry") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "no-claude", "main.rs");
    let (mut headless, id) = menu_model(&root, &[OPENCODE]);
    open_about_diagnostics(&mut headless, id);
    let text = output_text(&headless.render());
    assert!(text.contains("Claude Code is not on PATH."), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn claude_code_row_walks_not_running_starting_and_ready() {
    if isolated("claude_code_row_walks_not_running_starting_and_ready") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = ClaudeFixture::new(temp.path());
    let id = fixture.id;
    open_about_diagnostics(&mut fixture.headless, id);
    let text = output_text(&fixture.headless.render());
    assert!(text.contains("Claude Code is not running."), "{text}");

    // The capability probe alone is not presence.
    fixture.emit(b"\x1b]7501;?\x07");
    std::thread::sleep(Duration::from_millis(200));
    let text = output_text(&fixture.headless.render());
    assert!(text.contains("Claude Code is not running."), "{text}");

    // A status emission with no hook record: present, still starting.
    fixture.emit(CLAUDE_ESC_WORKING);
    let starting = |text: &str| text.contains("Claude Code is starting.");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut text = String::new();
    while !starting(&text) && Instant::now() < deadline {
        text = output_text(&fixture.headless.render());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(starting(&text), "{text}");

    // A live owned session plus the observed protocol is ready, with no wait.
    let cwd = fixture.root.clone();
    fixture.hook(&cwd, "SessionStart", "idle", "");
    let ready = |text: &str| text.contains("Claude Code session follow is ready.");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready(&text) && Instant::now() < deadline {
        text = output_text(&fixture.headless.render());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(ready(&text), "{text}");

    // The copied report carries the same sentence and no title or message.
    let report = fixture
        .headless
        .model
        .workspace(id)
        .unwrap()
        .sanitized_diagnostics_text();
    assert!(
        report.contains("claude: Claude Code session follow is ready."),
        "{report}"
    );
    assert!(report.contains("claude status: ready"), "{report}");
}

/// Assert the fixture tab is the connected OpenCode tab: label, 16px
/// `opencode.svg`, one busy and one idle dot, no Claude Code branding.
#[cfg(target_os = "linux")]
fn assert_connected_opencode_tab(fixture: &mut ClaudeFixture, phase: &str) {
    // The OpenCode tab is labeled with its active session's title.
    let output = fixture.labeled("Session 0");
    let tab = fixture.tab();
    assert!(
        text_rects(&output, "Session 0", 55.0)
            .iter()
            .any(|rect| tab.contains_rect(*rect)),
        "{phase}: the tab stays labeled with the OpenCode session title"
    );
    assert!(
        text_rects(&output, "Claude Code", 55.0)
            .iter()
            .all(|rect| !tab.contains_rect(*rect)),
        "{phase}: the tab is not labeled Claude Code"
    );
    assert_status_dot(&output, tab, made_app::theme::ACCENT, "the OpenCode dot");
    let icon = painted_images(&output)
        .into_iter()
        .find(|image| {
            (image.rect.width() - 16.0).abs() < 0.75
                && (image.rect.height() - 16.0).abs() < 0.75
                && tab.contains_rect(image.rect)
        })
        .unwrap_or_else(|| panic!("{phase}: the tab keeps a 16px icon"));
    assert_eq!(
        icon.texture,
        icon_texture(&fixture.headless.ctx, icon_named("opencode.svg")),
        "{phase}: the icon is opencode.svg, not the Claude mark"
    );
}

/// Spec `OpenCode tab unchanged` and the Claude Code precedence scenario: a
/// connected OpenCode view keeps the tab's label, icon, dots and explorer root
/// while Claude Code is present in the same shell tab.
#[cfg(target_os = "linux")]
#[test]
fn opencode_keeps_label_icon_dots_and_root_while_claude_code_is_present() {
    if isolated("opencode_keeps_label_icon_dots_and_root_while_claude_code_is_present") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = ClaudeFixture::new(temp.path());
    let id = fixture.id;
    let root = fixture.root.clone();
    let claude_dir = temp.path().join("claude-dir");
    fs::create_dir(&claude_dir).unwrap();
    let claude_dir = claude_dir.canonicalize().unwrap();

    // A shell-typed `opencode` finds the OpenCode plugin configuration in the
    // shell tab's environment.
    let options = bridge_options(fixture.headless.model.workspace(id).unwrap())
        .expect("the shell tab carries the OpenCode plugin configuration");
    let mut socket = connect(&options);
    fixture
        .headless
        .pump_until(|model| model.workspace(id).unwrap().is_connected());
    send_sessions_state(
        &mut socket,
        1,
        &root,
        &[
            ("busy-session", true, false),
            ("idle-session", false, false),
        ],
    );
    fixture
        .headless
        .pump_until(|model| model.workspace(id).unwrap().session_map().rows().len() == 2);
    service_bridge_heartbeat(socket);

    // Phase 1: no Claude Code present.
    assert!(
        !fixture
            .headless
            .model
            .workspace(id)
            .and_then(claude_code::tab)
            .is_some_and(|tab| tab.present()),
        "Claude Code is not present before any source"
    );
    assert_connected_opencode_tab(&mut fixture, "without Claude Code");
    assert_eq!(
        fixture
            .headless
            .model
            .workspace(id)
            .unwrap()
            .explorer_root(),
        Some(root.as_path())
    );

    // Phase 2: Claude Code becomes present through both channels, with a
    // working directory elsewhere. OpenCode keeps everything.
    fixture.emit(CLAUDE_ESC_WORKING);
    fixture.hook(&claude_dir, "SessionStart", "idle", "Claude title");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        fixture.headless.render();
        let present = fixture
            .headless
            .model
            .workspace(id)
            .and_then(claude_code::tab)
            .is_some_and(|tab| tab.present());
        if present {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Claude Code never became present"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    for _ in 0..30 {
        fixture.headless.render();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_connected_opencode_tab(&mut fixture, "with Claude Code present");
    let workbench = fixture.headless.model.workspace(id).unwrap();
    assert_eq!(
        workbench.explorer_root(),
        Some(root.as_path()),
        "Claude Code does not take the explorer root from OpenCode"
    );
    assert_eq!(
        workbench.session_map().rows().len(),
        2,
        "the OpenCode session map is untouched"
    );
}

/// Spec `OpenCode tab unchanged` (menu launch): the OpenCode child keeps its
/// launch injection and receives no Claude Code plugin entry or spool.
#[cfg(unix)]
#[test]
fn a_menu_launched_opencode_tab_keeps_its_injection_and_gets_no_claude_entry() {
    if isolated("a_menu_launched_opencode_tab_keeps_its_injection_and_gets_no_claude_entry") {
        return;
    }
    // The OpenCode child must stay alive: a TUI that exits cleanly is
    // replaced by a shell before its launch could be inspected.
    {
        use std::os::unix::fs::PermissionsExt;
        let bin = PathBuf::from(std::env::var_os("HOME").expect("isolated home")).join("bin");
        let executable = bin.join("opencode");
        fs::write(&executable, "#!/bin/sh\nexec sleep 60\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "current", "main.rs");
    let (mut headless, first) = menu_model(&root, &[OPENCODE, CLAUDE_CODE]);
    headless
        .model
        .begin_tui_workspace_in(
            OPENCODE,
            &PathBuf::from(std::env::var_os("HOME").expect("isolated home")),
        )
        .expect("OpenCode tab");
    let mut opened = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while opened.is_none() && Instant::now() < deadline {
        headless.render();
        opened = headless.model.workspace_ids().find(|id| *id != first);
        std::thread::sleep(Duration::from_millis(20));
    }
    let opened = opened.expect("the OpenCode tab opened");
    let workbench = headless.model.workspace(opened).unwrap();
    let terminal = workbench.terminal().expect("the OpenCode child spawned");
    let options = terminal.options();
    assert!(
        Path::new(options.shell.as_deref().expect("explicit program")).ends_with("opencode"),
        "{:?}",
        options.shell
    );
    assert!(options.args.is_empty(), "no argument is added to opencode");
    assert!(
        bridge_options(workbench).is_some(),
        "the OpenCode plugin configuration is still injected"
    );
    for key in [
        claude_code::launch::CLAUDE_CODE_PLUGIN_DIRS_ENV,
        "MADE_CLAUDE_SPOOL",
    ] {
        assert!(
            options.env.iter().all(|(name, _)| name != key),
            "{key} must not reach the OpenCode launch"
        );
    }
    assert!(
        options
            .env_remove
            .iter()
            .any(|key| key == "MADE_CLAUDE_SPOOL"),
        "an inherited spool binding is stripped"
    );
    assert!(
        claude_code::tab(workbench).is_none(),
        "an OpenCode tab carries no Claude Code state"
    );
    let report = workbench.sanitized_diagnostics_text();
    assert!(
        !report.contains("Claude Code session"),
        "no Claude Code session wording in an OpenCode tab: {report}"
    );
}

/// Narrowed `Shell Directory Follow` regression: OSC 0/2 window-title changes
/// in a shell tab, with and without a live Claude Code protocol status, never
/// change the shell cwd or the explorer root.
#[cfg(target_os = "linux")]
#[test]
fn osc_title_changes_never_change_the_shell_cwd_or_explorer_root() {
    if isolated("osc_title_changes_never_change_the_shell_cwd_or_explorer_root") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = ClaudeFixture::new(temp.path());
    let id = fixture.id;
    let root = fixture.root.clone();
    let mut elsewhere = Vec::new();
    for name in ["title-a", "title-b", "title-c"] {
        let path = temp.path().join(name);
        fs::create_dir(&path).unwrap();
        elsewhere.push(path.canonicalize().unwrap());
    }
    let shell_cwd = fixture
        .headless
        .model
        .workspace(id)
        .unwrap()
        .shell_cwd()
        .to_path_buf();
    let settle = |fixture: &mut ClaudeFixture| {
        for _ in 0..30 {
            fixture.headless.render();
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let assert_unmoved = |fixture: &ClaudeFixture, phase: &str| {
        let workbench = fixture.headless.model.workspace(id).unwrap();
        assert_eq!(
            workbench.explorer_root(),
            Some(root.as_path()),
            "{phase}: a title never moves the explorer"
        );
        assert_eq!(
            workbench.shell_cwd(),
            shell_cwd.as_path(),
            "{phase}: a title never changes the shell cwd"
        );
        assert!(
            workbench.shell_cwd_error().is_none(),
            "{phase}: a title is not a cwd report"
        );
    };

    // Without any Claude Code status.
    for dir in &elsewhere[..2] {
        fixture.emit(format!("\x1b]0;{}\x07", dir.display()).as_bytes());
        fixture.emit(format!("\x1b]2;cd {}\x07", dir.display()).as_bytes());
    }
    settle(&mut fixture);
    assert_unmoved(&fixture, "without Claude Code status");

    // With a live Claude Code protocol status the title may be shown, but it
    // still never drives a directory.
    fixture.emit(CLAUDE_ESC_WORKING);
    fixture.labeled("Claude Code");
    fixture.emit(format!("\x1b]0;{}\x07", elsewhere[2].display()).as_bytes());
    fixture.emit(format!("\x1b]2;{}\x07", elsewhere[1].display()).as_bytes());
    settle(&mut fixture);
    assert_unmoved(&fixture, "with live Claude Code status");

    fixture.emit(CLAUDE_ESC_CLEAR);
    fixture.emit(format!("\x1b]0;{}\x07", elsewhere[0].display()).as_bytes());
    settle(&mut fixture);
    assert_unmoved(&fixture, "after Claude Code status clears");
}

/// Spec `No prompt or message content anywhere`, `Window titles and screen are
/// not used` and `Permission message never shown`, at the rendering level:
/// content markers carried by spool records never appear in the tooltip, the
/// About diagnostics, the copied report or the log, and a window-title marker
/// reaches the tooltip only while a protocol status is live.
#[cfg(target_os = "linux")]
#[test]
fn claude_content_markers_never_reach_the_tooltip_diagnostics_report_or_log() {
    if isolated("claude_content_markers_never_reach_the_tooltip_diagnostics_report_or_log") {
        return;
    }
    use std::io::Write;

    const CONTENT: [&str; 4] = [
        "MARKER-PROMPT-5e2b",
        "MARKER-TOOL-INPUT-5e2b",
        "MARKER-MESSAGE-5e2b",
        "MARKER-MSG-5e2b",
    ];
    const TITLE_MARKER: &str = "TITLE-MARKER-5e2b";
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = ClaudeFixture::new(temp.path());
    let id = fixture.id;
    let shell = fixture
        .headless
        .model
        .workspace(id)
        .and_then(Workbench::terminal)
        .and_then(made_app::TerminalPane::pid)
        .unwrap();
    let append = |fixture: &ClaudeFixture, event: &str, status: &str| {
        let line = json!({
            "at": "t", "sessionId": "s1", "cwd": fixture.root, "event": event,
            "notification": "", "status": status, "title": "",
            "pids": [4_000_000u32, fixture.claude_pid, shell],
            "prompt": CONTENT[0], "tool_input": {"command": CONTENT[1]},
            "message": CONTENT[2], "msg": CONTENT[3],
        });
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&fixture.spool)
            .unwrap();
        writeln!(file, "{line}").unwrap();
    };
    let assert_clean = |text: &str, what: &str| {
        for marker in CONTENT {
            assert!(!text.contains(marker), "{marker} leaked into {what}");
        }
    };

    // Hook-only presence with a window-title marker: no live protocol status,
    // so the title is not read and the tooltip is the plain name.
    fixture.emit(format!("\x1b]0;{TITLE_MARKER} title\x07").as_bytes());
    append(&fixture, "SessionStart", "idle");
    append(&fixture, "UserPromptSubmit", "working");
    append(&fixture, "Notification", "attention");
    fixture.labeled("Claude Code");
    let hovered = fixture.hover_tab("Claude Code");
    assert_clean(&hovered, "the hook-only tooltip");
    assert!(
        !hovered.contains(TITLE_MARKER),
        "the window title is not shown without a live protocol status: {hovered}"
    );

    // With a live protocol status the sanitized title is the tooltip, and
    // still no content marker appears.
    fixture.emit(CLAUDE_ESC_WORKING);
    fixture.emit(format!("\x1b]0;{TITLE_MARKER} title\x07").as_bytes());
    fixture.labeled(TITLE_MARKER);
    let hovered = fixture.hover_tab(TITLE_MARKER);
    assert!(hovered.contains(TITLE_MARKER), "{hovered}");
    assert_clean(&hovered, "the protocol tooltip");

    // About diagnostics, the copied report and the log.
    open_about_diagnostics(&mut fixture.headless, id);
    let output = fixture.headless.render();
    let about = output_text(&output);
    assert_clean(&about, "the About diagnostics");
    // The tab label may show the title; the About card never does.
    let pane = fixture
        .headless
        .model
        .workspace(id)
        .unwrap()
        .pane_id()
        .to_owned();
    let window = fixture
        .headless
        .ctx
        .memory(|memory| memory.area_rect(egui::Id::unique(("made-about-window", pane.as_str()))))
        .expect("about window");
    let card = text_in_rect(&output, window);
    assert!(!card.contains(TITLE_MARKER), "{card}");
    let report = fixture
        .headless
        .model
        .workspace(id)
        .unwrap()
        .sanitized_diagnostics_text();
    assert_clean(&report, "the copied report");
    assert!(!report.contains(TITLE_MARKER), "{report}");
    let log = fixture
        .headless
        .model
        .workspace(id)
        .unwrap()
        .diagnostics()
        .log()
        .entries()
        .map(|entry| entry.message.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert_clean(&log, "the workspace log");
    assert!(!log.contains(TITLE_MARKER));
    if let Ok(file) = fs::read_to_string(isolated_log_path()) {
        assert_clean(&file, "the integration log");
        assert!(!file.contains(TITLE_MARKER));
    }
}

// ---- Terminal child exit ----

/// Replace the isolated fake `opencode` with one that runs `body`.
#[cfg(unix)]
fn fake_opencode(body: &str) {
    use std::os::unix::fs::PermissionsExt;
    let bin = PathBuf::from(std::env::var_os("HOME").expect("isolated home")).join("bin");
    let executable = bin.join("opencode");
    fs::write(&executable, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Open a home tab whose PTY child is the fake `opencode`, beside a shell tab.
#[cfg(unix)]
fn opencode_tab(root: &Path) -> (Headless, WorkspaceId) {
    let mut model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tuis([OPENCODE]),
    );
    let shell_id = open_workspace(&mut model, root);
    model
        .begin_tui_workspace_in(
            OPENCODE,
            &PathBuf::from(std::env::var_os("HOME").expect("isolated home")),
        )
        .expect("OpenCode tab");
    model.ensure_workbench();
    let id = model.active_workspace_id().expect("OpenCode tab");
    assert_ne!(id, shell_id);
    (Headless::new(model, 1280.0, 800.0), id)
}

/// Spec `TUI exits cleanly`: a TUI that exits cleanly leaves its tab on a
/// live shell with no exit banner and no TUI branding.
#[cfg(unix)]
#[test]
fn a_tui_that_exits_cleanly_leaves_a_live_shell_without_a_banner() {
    if isolated("a_tui_that_exits_cleanly_leaves_a_live_shell_without_a_banner") {
        return;
    }
    fake_opencode("exit 0");
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "project", "main.rs");
    let (mut headless, id) = opencode_tab(&root);
    headless.pump_until(|model| {
        model.workspace(id).is_some_and(|workbench| {
            workbench.terminal_target() == TerminalTarget::Shell
                && workbench
                    .terminal()
                    .is_some_and(made_app::TerminalPane::is_running)
        })
    });
    let terminal = headless.model.workspace(id).unwrap().terminal().unwrap();
    assert!(terminal.exit_status().is_none());
    assert_eq!(terminal.options().shell, None, "the plain terminal shell");
    let explorer_root = headless
        .model
        .workspace(id)
        .unwrap()
        .explorer_root()
        .map(Path::to_path_buf);
    assert_eq!(
        Some(terminal.options().cwd.clone()),
        explorer_root,
        "the shell starts in the explorer root"
    );
    headless.render();
    let output = headless.render();
    let text = output_text(&output);
    assert!(!text.contains("exited"), "{text}");
    assert!(!text.contains("Restart"), "{text}");
    let tab = headless.response(workspace_tab_id(id)).rect;
    assert!(
        text_rects(&output, "OpenCode", 55.0)
            .into_iter()
            .all(|rect| !tab.contains_rect(rect)),
        "the tab no longer carries the OpenCode label"
    );
    assert_eq!(headless.model.workspace_count(), 2);
}

/// Spec `Unclean exit keeps the banner`: a TUI that exits non-zero keeps the exit
/// banner with Restart.
#[cfg(unix)]
#[test]
fn a_tui_that_exits_non_zero_keeps_the_restart_banner() {
    if isolated("a_tui_that_exits_non_zero_keeps_the_restart_banner") {
        return;
    }
    fake_opencode("exit 3");
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "project", "main.rs");
    let (mut headless, id) = opencode_tab(&root);
    headless.pump_until(|model| {
        model
            .workspace(id)
            .and_then(Workbench::terminal)
            .is_some_and(|terminal| terminal.exit_status().is_some())
    });
    headless.render();
    let text = output_text(&headless.render());
    assert!(text.contains("OpenCode exited (exit code 3)."), "{text}");
    assert!(text.contains("Restart OpenCode"), "{text}");
    assert_eq!(
        headless.model.workspace(id).unwrap().terminal_target(),
        TerminalTarget::Tui(OPENCODE)
    );
    assert_eq!(headless.model.workspace_count(), 2);
}

/// Spec `Shell exits cleanly`: `exit` in a shell tab closes it as its close
/// action does, and closing the last tab returns to the picker.
#[cfg(unix)]
#[test]
fn a_shell_that_exits_cleanly_closes_its_tab() {
    if isolated("a_shell_that_exits_cleanly_closes_its_tab") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let first_root = fixture_workspace(temp.path(), "first", "main.rs");
    let second_root = fixture_workspace(temp.path(), "second", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let first = open_workspace(&mut model, &first_root);
    let second = open_workspace(&mut model, &second_root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    for id in [first, second] {
        headless.pump_until(|model| {
            model
                .workspace(id)
                .and_then(Workbench::terminal)
                .is_some_and(made_app::TerminalPane::is_running)
        });
    }
    type_terminal_command(headless.model.workspace_mut(second).unwrap(), "exit");
    headless.pump_until(|model| model.workspace(second).is_none());
    assert_eq!(headless.model.workspace_count(), 1);
    assert_eq!(headless.model.active_workspace_id(), Some(first));
    assert!(headless
        .model
        .workspace(first)
        .and_then(Workbench::terminal)
        .is_some_and(made_app::TerminalPane::is_running));

    type_terminal_command(headless.model.workspace_mut(first).unwrap(), "exit");
    headless.pump_until(|model| model.workspace_count() == 0);
    assert!(
        headless.model.is_picker(),
        "the last tab closes to the picker"
    );
}

/// Spec `Unclean exit keeps the banner`: a shell that exits non-zero keeps its tab and
/// the exit banner with Restart.
#[cfg(unix)]
#[test]
fn a_shell_that_exits_non_zero_keeps_the_restart_banner() {
    if isolated("a_shell_that_exits_non_zero_keeps_the_restart_banner") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "project", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.pump_until(|model| {
        model
            .workspace(id)
            .and_then(Workbench::terminal)
            .is_some_and(made_app::TerminalPane::is_running)
    });
    type_terminal_command(headless.model.workspace_mut(id).unwrap(), "exit 3");
    headless.pump_until(|model| {
        model
            .workspace(id)
            .and_then(Workbench::terminal)
            .is_some_and(|terminal| terminal.exit_status().is_some())
    });
    headless.render();
    let text = output_text(&headless.render());
    assert!(text.contains("Shell exited (exit code 3)."), "{text}");
    assert!(text.contains("Restart shell"), "{text}");
    assert_eq!(headless.model.workspace_count(), 1);
}

#[test]
fn about_diagnostics_names_the_opencode_only_sections() {
    if isolated("about_diagnostics_names_the_opencode_only_sections") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "sections", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = open_workspace(&mut model, &root);
    // Tall enough for every diagnostics section to render unscrolled.
    let mut headless = Headless::new(model, 1280.0, 2400.0);
    wait_explorer_ready(&mut headless, id);
    headless.render();
    open_about_diagnostics(&mut headless, id);
    let text = output_text(&headless.render());
    for expected in ["OPENCODE CONNECTION", "OPENCODE SESSION", "OpenCode plugin"] {
        assert!(text.contains(expected), "missing {expected:?}: {text}");
    }
    // OpenCode is an ordinary row: its sentence is listed in the card.
    assert!(text.contains("OpenCode is"), "{text}");
}

#[test]
fn empty_session_map_reserves_no_chrome() {
    if isolated("empty_session_map_reserves_no_chrome") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "empty-map", "main.rs");
    let (mut headless, id) = menu_model(&root, &[OPENCODE]);
    let output = headless.render();
    let text = output_text(&output);
    for forbidden in [
        "No OpenCode sessions",
        "No open sessions",
        "Open OpenCode in the terminal.",
    ] {
        assert!(
            !text.contains(forbidden),
            "unexpected {forbidden:?}: {text}"
        );
    }
    assert!(
        headless
            .ctx
            .read_response(top_workspace_action_id(id, "sessions"))
            .is_none(),
        "no Sessions control is rendered for an empty session map"
    );
}

#[test]
fn long_tab_labels_clamp_to_the_new_maxima_and_overflow() {
    if isolated("long_tab_labels_clamp_to_the_new_maxima_and_overflow") {
        return;
    }
    for (width, height, max) in [(1280.0, 800.0, 280.0), (720.0, 480.0, 230.0)] {
        let temp = tempfile::tempdir().unwrap();
        let mut model =
            AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
        let mut ids = Vec::new();
        for index in 0..6 {
            let root = fixture_workspace(
                temp.path(),
                &format!("{index}-a-very-long-folder-name-that-exceeds-every-tab-maximum"),
                "main.rs",
            );
            ids.push(open_workspace(&mut model, &root));
        }
        let mut headless = Headless::new(model, width, height);
        for id in &ids {
            wait_explorer_ready(&mut headless, *id);
        }
        headless.render();
        let output = headless.render();
        let shown: Vec<egui::Rect> = ids
            .iter()
            .filter_map(|id| headless.ctx.read_response(workspace_tab_id(*id)))
            .map(|response| response.rect)
            .collect();
        assert!(!shown.is_empty());
        assert!(shown.len() < ids.len(), "{width}px: some tabs overflow");
        for rect in &shown {
            assert!(
                (rect.width() - max).abs() < 0.75,
                "{width}px: a long label clamps at {max}: {rect:?}"
            );
        }
        let elided = output.shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Text(text) => {
                text.galley.elided && text.galley.job.text.contains("a-very-long-folder-name")
            }
            _ => false,
        });
        assert!(elided, "{width}px: the label ellipsizes");
        assert!(
            headless
                .ctx
                .read_response(top_action_id("workspace-overflow"))
                .is_some(),
            "{width}px: the overflow stays reachable"
        );
    }
}

/// Painted SSH badge discs inside a tab's leading icon slot.
fn ssh_badge_discs(output: &egui::FullOutput, tab: egui::Rect) -> Vec<egui::epaint::CircleShape> {
    let center = made_app::ui::ssh_tab_badge_center(egui::Rect::from_center_size(
        egui::pos2(tab.left() + 10.0 + 8.0, tab.center().y),
        egui::Vec2::splat(16.0),
    ));
    circle_shapes(output)
        .into_iter()
        .filter(|circle| {
            (circle.radius - made_app::theme::SSH_TAB_BADGE_RADIUS).abs() < 0.01
                && (circle.center - center).length() < 0.5
        })
        .collect()
}

#[test]
fn ssh_tabs_show_a_host_badge_that_changes_shape_when_disconnected() {
    if isolated("ssh_tabs_show_a_host_badge_that_changes_shape_when_disconnected") {
        return;
    }
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::ServerMetadata;
    use made_app::theme::HostStatusGlyph;
    use made_remote::protocol::{Identity, RemotePath, TabCapability};

    let temp = tempfile::tempdir().unwrap();
    let root = fixture_workspace(temp.path(), "local-alpha", "main.rs");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let local = open_workspace(&mut model, &root);
    let authority = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "prod".into(),
            host: "prod.example.org".into(),
            user: Some("deploy".into()),
            port: Some(2222),
            key_file: None,
            initial_directory: None,
        })
        .expect("server metadata saves");
    model
        .attach_remote_model(
            authority,
            RemoteWorkspace::new(
                Identity {
                    authority,
                    tab: TabCapability::random().unwrap(),
                    epoch: 1,
                    generation: 1,
                },
                RemotePath::new(b"/srv/app".to_vec()).unwrap(),
            )
            .unwrap(),
            false,
        )
        .expect("remote model attaches");
    let remote = model.active_workspace_id().unwrap();
    let mut headless = Headless::new(model, 1280.0, 800.0);
    wait_explorer_ready(&mut headless, local);
    headless.render();
    let output = headless.render();
    let summaries = made_app::ui::workspace_tab_summaries(&headless.model);
    let summary = |id| summaries.iter().find(|tab| tab.id == id).unwrap().clone();
    // The SSH shell tab: badge, tooltip line and accessible name.
    let ssh = summary(remote);
    assert_eq!(
        ssh.ssh_badge,
        Some(None),
        "a connected SSH tab paints the server glyph"
    );
    assert_eq!(
        ssh.tooltip,
        "app\n/srv/app\nSSH: prod (deploy@prod.example.org:2222)"
    );
    assert!(
        ssh.accessible_name.contains("on SSH host prod"),
        "{}",
        ssh.accessible_name
    );
    let remote_tab = headless.response(workspace_tab_id(remote)).rect;
    assert_eq!(
        ssh_badge_discs(&output, remote_tab).len(),
        1,
        "one badge disc"
    );
    // The local tab: none of it.
    let plain = summary(local);
    assert_eq!(plain.ssh_badge, None);
    assert!(!plain.tooltip.contains("SSH:"));
    assert!(!plain.accessible_name.contains("SSH host"));
    let local_tab = headless.response(workspace_tab_id(local)).rect;
    assert!(ssh_badge_discs(&output, local_tab).is_empty());
    // The badge sits inside the icon slot: the label still starts after it.
    let label = text_rects(&output, "app", 55.0)
        .into_iter()
        .find(|rect| remote_tab.contains_rect(*rect))
        .expect("the remote cwd label");
    assert!(
        (label.left() - (remote_tab.left() + 10.0 + 22.0)).abs() < 1.0,
        "the label area is unchanged: {label:?} in {remote_tab:?}"
    );
    let width_before = remote_tab.width();
    // Disconnected: the hollow ring replaces the server glyph.
    headless
        .model
        .workspace_mut(remote)
        .unwrap()
        .remote_workspace_mut()
        .unwrap()
        .disconnect();
    headless.render();
    let output = headless.render();
    let summaries = made_app::ui::workspace_tab_summaries(&headless.model);
    let ssh = summaries.iter().find(|tab| tab.id == remote).unwrap();
    assert_eq!(ssh.ssh_badge, Some(Some(HostStatusGlyph::NotConnected)));
    let remote_tab = headless.response(workspace_tab_id(remote)).rect;
    assert_eq!(ssh_badge_discs(&output, remote_tab).len(), 1);
    assert!(
        circle_shapes(&output).iter().any(|circle| {
            circle.fill == egui::Color32::TRANSPARENT
                && circle.stroke.width > 0.0
                && remote_tab.contains(circle.center)
                && (circle.center
                    - made_app::ui::ssh_tab_badge_center(egui::Rect::from_center_size(
                        egui::pos2(remote_tab.left() + 18.0, remote_tab.center().y),
                        egui::Vec2::splat(16.0),
                    )))
                .length()
                    < 0.5
        }),
        "the disconnected badge is a hollow ring"
    );
    assert!(
        (remote_tab.width() - width_before).abs() < 0.01,
        "no width change"
    );
}

// ── Tab groups: model behavior (tab_groups_*) ───────────────────────────────

/// `count` shell workspaces in separate folders, opened in order with the
/// last one selected, each shell running.
fn running_workspaces(
    width: f32,
    height: f32,
    count: usize,
) -> (tempfile::TempDir, Headless, Vec<WorkspaceId>) {
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let mut ids = Vec::new();
    for index in 0..count {
        let root = fixture_workspace(temp.path(), &format!("tab-{index}"), "main.rs");
        ids.push(open_workspace(&mut model, &root));
    }
    let mut headless = Headless::new(model, width, height);
    for id in &ids {
        headless.pump_until(|model| {
            model
                .workspace(*id)
                .and_then(Workbench::terminal)
                .is_some_and(made_app::TerminalPane::is_running)
        });
    }
    (temp, headless, ids)
}

/// The workspaces of every member of every slot in strip order; a plain tab
/// has one. A file member contributes its backing workspace.
fn slot_members(model: &AppModel) -> Vec<Vec<WorkspaceId>> {
    model
        .tab_slots()
        .iter()
        .map(|slot| {
            slot.members()
                .iter()
                .map(|member| member.workspace())
                .collect()
        })
        .collect()
}

/// The focused member of the group at `index`.
fn group_focus(model: &AppModel, index: usize) -> WorkspaceId {
    match &model.tab_slots()[index] {
        Slot::Group { focused, .. } => focused.workspace(),
        other => panic!("slot {index} is not a group: {other:?}"),
    }
}

/// Make the tabs at `ids` one group, selecting `ids[0]` first so it is the
/// focused member.
fn group_all(model: &mut AppModel, ids: &[WorkspaceId]) {
    let slot_of = |model: &AppModel, id: WorkspaceId| {
        model
            .tab_slots()
            .iter()
            .position(|slot| slot.contains(TabMember::Workspace(id)))
            .unwrap()
    };
    assert!(model.switch_workspace(ids[0]));
    for id in &ids[1..] {
        let (from, at) = (slot_of(model, *id), slot_of(model, ids[0]));
        assert!(model.group_tabs(from, at));
    }
}

/// Spec `Selection after closing follows strip order`.
#[cfg(unix)]
#[test]
fn tab_groups_selection_after_closing_follows_strip_order() {
    if isolated("tab_groups_selection_after_closing_follows_strip_order") {
        return;
    }
    // Opened A, B, C, then B dragged to the front: B, A, C with A selected.
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    let (a, b, c) = (ids[0], ids[1], ids[2]);
    assert!(headless.model.reorder_tab(1, 0));
    assert_eq!(slot_members(&headless.model), [[b], [a], [c]]);
    assert!(headless.model.switch_workspace(a));
    assert!(headless.model.close_workspace(a));
    assert_eq!(
        headless.model.active_workspace_id(),
        Some(c),
        "the tab that follows A's slot"
    );
    assert!(headless.model.close_workspace(c));
    assert_eq!(
        headless.model.active_workspace_id(),
        Some(b),
        "the last slot selects the one that precedes it"
    );
    drop(headless);

    // Second run: B, (A focused and selected, D), C.
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 4);
    let (a, b, c, d) = (ids[0], ids[1], ids[2], ids[3]);
    group_all(&mut headless.model, &[a, d]);
    assert!(headless.model.reorder_tab(0, 2));
    assert_eq!(
        slot_members(&headless.model),
        [vec![b], vec![a, d], vec![c]]
    );
    assert_eq!(headless.model.active_workspace_id(), Some(a));
    assert!(headless.model.close_workspace(a));
    assert_eq!(headless.model.active_workspace_id(), Some(d));
    assert_eq!(slot_members(&headless.model), [[b], [d], [c]]);
}

/// Spec `Closing and exiting inside a group`.
#[cfg(unix)]
#[test]
fn tab_groups_closing_and_exiting_inside_a_group() {
    if isolated("tab_groups_closing_and_exiting_inside_a_group") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    let (a, b, c) = (ids[0], ids[1], ids[2]);
    group_all(&mut headless.model, &[a, b, c]);
    assert_eq!(slot_members(&headless.model), [vec![a, b, c]]);
    assert_eq!(group_focus(&headless.model, 0), a);

    assert!(headless.model.close_workspace(a));
    assert_eq!(slot_members(&headless.model), [vec![b, c]]);
    assert_eq!(group_focus(&headless.model, 0), b);
    assert_eq!(headless.model.active_workspace_id(), Some(b));
    assert!(
        headless
            .model
            .workspace(c)
            .and_then(Workbench::terminal)
            .is_some_and(made_app::TerminalPane::is_running),
        "closing A releases only A"
    );

    // B exits cleanly through the same path as an automatic close.
    type_terminal_command(headless.model.workspace_mut(b).unwrap(), "exit");
    headless.pump_until(|model| model.workspace(b).is_none());
    assert_eq!(slot_members(&headless.model), [[c]]);
    assert!(matches!(headless.model.tab_slots()[0], Slot::Single(_)));
    assert_eq!(headless.model.active_workspace_id(), Some(c));

    type_terminal_command(headless.model.workspace_mut(c).unwrap(), "exit");
    headless.pump_until(|model| model.workspace_count() == 0);
    assert!(
        headless.model.is_picker(),
        "the last member's exit returns to the picker"
    );
}

/// Spec `Closing the focused member rotates focus`, with a plain tab beside
/// the group and a focused member last in member order.
#[cfg(unix)]
#[test]
fn tab_groups_closing_the_focused_member_rotates_focus() {
    if isolated("tab_groups_closing_the_focused_member_rotates_focus") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 4);
    let (a, b, c, d) = (ids[0], ids[1], ids[2], ids[3]);
    group_all(&mut headless.model, &[a, b, c]);
    assert_eq!(slot_members(&headless.model), [vec![a, b, c], vec![d]]);

    assert!(headless.model.close_workspace(a));
    assert_eq!(slot_members(&headless.model), [vec![b, c], vec![d]]);
    assert_eq!(group_focus(&headless.model, 0), b);
    assert_eq!(headless.model.active_workspace_id(), Some(b));

    type_terminal_command(headless.model.workspace_mut(b).unwrap(), "exit");
    headless.pump_until(|model| model.workspace(b).is_none());
    assert_eq!(slot_members(&headless.model), [[c], [d]]);
    assert_eq!(headless.model.active_workspace_id(), Some(c));
    drop(headless);

    // A focused member that is last in member order hands focus to the first.
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    group_all(&mut headless.model, &ids);
    // Focusing the last member swaps it to the front: closing it hands focus
    // to the member now next in order.
    assert!(headless.model.switch_workspace(ids[2]));
    assert_eq!(
        slot_members(&headless.model),
        [vec![ids[2], ids[1], ids[0]]]
    );
    assert!(headless.model.close_workspace(ids[2]));
    assert_eq!(group_focus(&headless.model, 0), ids[1]);
    assert_eq!(headless.model.active_workspace_id(), Some(ids[1]));
}

/// Spec `Closing a non-focused member changes only icons`.
#[cfg(unix)]
#[test]
fn tab_groups_closing_a_non_focused_member_changes_only_icons() {
    if isolated("tab_groups_closing_a_non_focused_member_changes_only_icons") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    let (a, b, c) = (ids[0], ids[1], ids[2]);
    group_all(&mut headless.model, &[a, b, c]);
    let pid = |model: &AppModel, id| {
        model
            .workspace(id)
            .and_then(Workbench::terminal)
            .and_then(made_app::TerminalPane::pid)
    };
    let a_pid = pid(&headless.model, a);

    type_terminal_command(headless.model.workspace_mut(b).unwrap(), "exit");
    headless.pump_until(|model| model.workspace(b).is_none());
    assert_eq!(slot_members(&headless.model), [vec![a, c]]);
    assert_eq!(group_focus(&headless.model, 0), a);
    assert_eq!(headless.model.active_workspace_id(), Some(a));

    assert!(headless.model.close_workspace(c));
    assert_eq!(slot_members(&headless.model), [[a]]);
    assert!(matches!(headless.model.tab_slots()[0], Slot::Single(_)));
    assert_eq!(headless.model.active_workspace_id(), Some(a));
    assert_eq!(pid(&headless.model, a), a_pid, "A was never restarted");
}

/// An automatic close of the focused member of a group that is not selected
/// rotates that group's focus and leaves the selected workspace alone.
#[cfg(unix)]
#[test]
fn tab_groups_auto_close_of_a_non_selected_groups_focused_member_keeps_selection() {
    if isolated("tab_groups_auto_close_of_a_non_selected_groups_focused_member_keeps_selection") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    let (a, b, c) = (ids[0], ids[1], ids[2]);
    group_all(&mut headless.model, &[a, b]);
    assert!(headless.model.switch_workspace(c));
    assert_eq!(group_focus(&headless.model, 0), a);

    type_terminal_command(headless.model.workspace_mut(a).unwrap(), "exit");
    headless.pump_until(|model| model.workspace(a).is_none());
    assert_eq!(headless.model.active_workspace_id(), Some(c));
    assert_eq!(slot_members(&headless.model), [[b], [c]]);
    assert!(matches!(headless.model.tab_slots()[0], Slot::Single(_)));
}

/// Spec `Closing the last workspace returns to the picker`, for a plain tab
/// and for the only remaining member of a group.
#[cfg(unix)]
#[test]
fn tab_groups_closing_the_last_workspace_returns_to_the_picker() {
    if isolated("tab_groups_closing_the_last_workspace_returns_to_the_picker") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 2);
    group_all(&mut headless.model, &ids);
    assert!(headless.model.close_workspace(ids[0]));
    assert!(!headless.model.is_picker());
    assert!(headless.model.close_workspace(ids[1]));
    assert!(headless.model.is_picker());
    assert_eq!(headless.model.workspace_count(), 0);
    assert!(headless.model.tab_slots().is_empty());
    assert!(headless.model.workbench().is_none());
}

/// Spec `Reordering and grouping leave workspaces untouched`.
#[cfg(unix)]
#[test]
fn tab_groups_reordering_and_grouping_leave_workspaces_untouched() {
    if isolated("tab_groups_reordering_and_grouping_leave_workspaces_untouched") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    let snapshot = |model: &AppModel| -> Vec<(Option<u32>, PathBuf, bool, Option<WorkspaceId>)> {
        let mut rows: Vec<_> = ids
            .iter()
            .map(|id| {
                let workbench = model.workspace(*id).unwrap();
                let terminal = workbench.terminal().unwrap();
                (
                    terminal.pid(),
                    workbench.shell_cwd().to_path_buf(),
                    terminal.is_running(),
                    model.active_workspace_id(),
                )
            })
            .collect();
        rows.sort_by_key(|row| row.0);
        rows
    };
    let before = snapshot(&headless.model);
    let (a, b, c) = (ids[0], ids[1], ids[2]);
    assert_eq!(headless.model.active_workspace_id(), Some(c));

    let step = |headless: &mut Headless, name: &str, done: bool| {
        assert!(done, "{name} changed the strip");
        assert_eq!(snapshot(&headless.model), before, "{name}");
        assert_eq!(headless.model.active_workspace_id(), Some(c), "{name}");
    };
    let done = headless.model.reorder_tab(0, 3);
    step(&mut headless, "reorder", done);
    assert_eq!(slot_members(&headless.model), [[b], [c], [a]]);
    let done = headless.model.group_tabs(0, 1);
    step(&mut headless, "group", done);
    assert_eq!(slot_members(&headless.model), [vec![c, b], vec![a]]);
    let done = headless
        .model
        .extract_tab_member(TabMember::Workspace(b), 2);
    step(&mut headless, "extract", done);
    assert_eq!(slot_members(&headless.model), [[c], [a], [b]]);
    let done = headless.model.group_tabs(2, 0);
    step(&mut headless, "group again", done);
    let done = headless.model.join_tab_group(TabMember::Workspace(b), 1);
    step(&mut headless, "join", done);
    assert_eq!(slot_members(&headless.model), [vec![c], vec![a, b]]);
    let done = headless.model.remove_from_group(TabMember::Workspace(b));
    step(&mut headless, "remove from group", done);
    let done = headless.model.group_tabs(0, 1);
    step(&mut headless, "group a third time", done);
    let done = headless.model.ungroup_tab(0);
    step(&mut headless, "ungroup", done);
    assert_eq!(slot_members(&headless.model), [[a], [c], [b]]);
    for id in &ids {
        assert!(headless.model.workspace(*id).is_some(), "none closed");
    }
}

// ── Tab groups: strip interaction (tab_groups_*) ────────────────────────────

fn tab_rect(headless: &Headless, id: WorkspaceId) -> egui::Rect {
    headless.response(workspace_tab_id(id)).rect
}

/// The whole rectangle of the slot at `index`: a group tab's body and its
/// member icons.
fn slot_rect(headless: &Headless, index: usize) -> egui::Rect {
    let slot = &headless.model.tab_slots()[index];
    let mut rect = headless.response(tab_slot_id(slot)).rect;
    if let Slot::Group {
        members, focused, ..
    } = slot
    {
        for member in members.iter().filter(|member| *member != focused) {
            if let Some(icon) = headless.ctx.read_response(tab_member_icon_id(*member)) {
                rect = rect.union(icon.rect);
            }
        }
    }
    rect
}

/// The painted rectangle of the tab around `inside`: the smallest rounded
/// tab fill containing it (a group tab's own rectangle reaches past its last
/// icon by the trailing pad).
fn painted_tab_rect(output: &egui::FullOutput, inside: egui::Rect) -> egui::Rect {
    rect_shapes(output)
        .into_iter()
        .filter(|shape| {
            shape.corner_radius == egui::CornerRadius::same(6)
                && shape.rect.contains_rect(inside)
                && shape.rect.height() < 30.0
        })
        .map(|shape| shape.rect)
        .min_by(|left, right| left.area().total_cmp(&right.area()))
        .expect("the tab's own fill")
}

/// The 2px `ACCENT` insertion bars of a frame.
fn insertion_bars(output: &egui::FullOutput) -> Vec<egui::Rect> {
    rects_with_fill(output, made_app::theme::ACCENT)
        .into_iter()
        .filter(|rect| (rect.width() - 2.0).abs() < 0.01 && rect.height() > 20.0)
        .collect()
}

/// The `ACCENT_TINT` fills inside the header band.
fn group_tints(output: &egui::FullOutput) -> Vec<egui::Rect> {
    rects_with_fill(output, made_app::theme::ACCENT_TINT)
        .into_iter()
        .filter(|rect| rect.bottom() < 40.0)
        .collect()
}

/// The strongest vertex alpha of each header text containing `needle`, in
/// paint order: the painter's opacity multiplies the glyph colors.
fn text_alphas(output: &egui::FullOutput, needle: &str, max_y: f32) -> Vec<u8> {
    fn visit(shape: &egui::Shape, needle: &str, max_y: f32, found: &mut Vec<u8>) {
        match shape {
            egui::Shape::Text(text)
                if text.pos.y <= max_y && text.galley.job.text.contains(needle) =>
            {
                let mut alpha = 0;
                for row in &text.galley.rows {
                    for vertex in &row.row.visuals.mesh.vertices {
                        alpha = alpha.max(vertex.color.a());
                    }
                }
                found.push(alpha);
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, needle, max_y, found);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, needle, max_y, &mut found);
    }
    found
}

fn tab_widths(headless: &Headless, ids: &[WorkspaceId]) -> Vec<f32> {
    ids.iter()
        .map(|id| tab_rect(headless, *id).width())
        .collect()
}

fn same_widths(left: &[f32], right: &[f32]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| (left - right).abs() < 0.01)
}

/// A point inside `rect` at `share` of its width and the vertical center.
fn at_share(rect: egui::Rect, share: f32) -> egui::Pos2 {
    egui::pos2(rect.left() + rect.width() * share, rect.center().y)
}

/// Spec `Reorder by drag shows an insertion bar and commits`.
#[cfg(unix)]
#[test]
fn tab_groups_reorder_by_drag_shows_an_insertion_bar_and_commits() {
    if isolated("tab_groups_reorder_by_drag_shows_an_insertion_bar_and_commits") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 4);
    let [a, b, c, d] = [ids[0], ids[1], ids[2], ids[3]];
    assert!(headless.model.switch_workspace(c));
    headless.render();
    headless.render();
    let widths = tab_widths(&headless, &ids);
    let (a_rect, c_rect, d_rect) = (
        tab_rect(&headless, a),
        tab_rect(&headless, c),
        tab_rect(&headless, d),
    );
    let start = a_rect.center();
    let target = at_share(c_rect, 0.9);
    headless.press_at(start);
    let output = headless.pointer_to(start, target);
    // The placeholder keeps the pressed tab's label at half its opaque
    // primary alpha; the ghost paints the same label at full alpha above it.
    let dragged = text_alphas(&output, "tab-0", 40.0);
    assert_eq!(dragged.len(), 2, "placeholder and ghost: {dragged:?}");
    assert!(
        (i32::from(dragged[0]) - 128).abs() <= 2,
        "the dragged slot paints at 50% opacity: {dragged:?}"
    );
    assert_eq!(dragged[1], 255, "the ghost is opaque");
    assert!(
        text_alphas(&output, "tab-1", 40.0)[0] > 150,
        "other tabs keep their own opacity"
    );
    assert_eq!(
        output.platform_output.cursor_icon,
        egui::CursorIcon::Grabbing
    );
    let bars = insertion_bars(&output);
    assert_eq!(bars.len(), 1, "one insertion bar: {bars:?}");
    let boundary = (c_rect.right() + d_rect.left()) / 2.0;
    assert!(
        (bars[0].center().x - boundary).abs() < 0.6,
        "the bar sits between C and D: {:?} vs {boundary}",
        bars[0]
    );
    assert!(group_tints(&output).is_empty(), "no tint while reordering");
    assert!(same_widths(&widths, &tab_widths(&headless, &ids)));
    assert!(
        headless.model.active_workspace_id() == Some(c),
        "a drag selects nothing"
    );

    headless.release_at(target);
    headless.render();
    let after = headless.render();
    assert_eq!(slot_members(&headless.model), [[b], [c], [a], [d]]);
    assert_eq!(headless.model.active_workspace_id(), Some(c));
    assert!(
        insertion_bars(&after).is_empty(),
        "no feedback after the drop"
    );
    assert!(same_widths(
        &[widths[1], widths[2], widths[0], widths[3]],
        &tab_widths(&headless, &[b, c, a, d]),
    ));
}

/// Spec `A plain click still selects`.
#[cfg(unix)]
#[test]
fn tab_groups_a_plain_click_still_selects() {
    if isolated("tab_groups_a_plain_click_still_selects") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 2);
    let (a, b) = (ids[0], ids[1]);
    assert!(headless.model.switch_workspace(a));
    headless.render();
    headless.render();
    // Press and release within 6px: a click, as before.
    let start = at_share(tab_rect(&headless, b), 0.3);
    headless.press_at(start);
    headless.pointer_to(start, start + egui::vec2(3.0, 0.0));
    headless.release_at(start + egui::vec2(3.0, 0.0));
    assert_eq!(headless.model.active_workspace_id(), Some(b));

    // Press, move 20px and release over B: no selection and no reorder.
    assert!(headless.model.switch_workspace(a));
    headless.render();
    headless.render();
    let start = at_share(tab_rect(&headless, b), 0.3);
    let end = start + egui::vec2(20.0, 0.0);
    headless.press_at(start);
    headless.pointer_to(start, end);
    headless.release_at(end);
    headless.render();
    assert_eq!(headless.model.active_workspace_id(), Some(a));
    assert_eq!(slot_members(&headless.model), [[a], [b]]);
}

/// Spec `Escape and release outside the strip cancel`.
#[cfg(unix)]
#[test]
fn tab_groups_escape_and_release_outside_the_strip_cancel() {
    if isolated("tab_groups_escape_and_release_outside_the_strip_cancel") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    let (a, b, c) = (ids[0], ids[1], ids[2]);
    assert!(headless.model.switch_workspace(b));
    // An open About card must survive the Escape.
    headless.click(made_app::theme::wordmark_id());
    assert!(output_text(&headless.render()).contains("Show diagnostics"));
    let order = [[a], [b], [c]];

    // Escape during the drag.
    headless.render();
    let start = tab_rect(&headless, a).center();
    let over = at_share(tab_rect(&headless, c), 0.9);
    headless.press_at(start);
    let during = headless.pointer_to(start, over);
    assert_eq!(insertion_bars(&during).len(), 1, "the drag is live");
    let escaped = headless.escape_down();
    assert!(
        !headless
            .ctx
            .input(|input| input.key_pressed(egui::Key::Escape)),
        "Escape is consumed by the drag, so the terminal never sees it"
    );
    assert!(insertion_bars(&escaped).is_empty() && group_tints(&escaped).is_empty());
    let moved = headless.pointer_to(over, over + egui::vec2(-8.0, 0.0));
    assert!(
        insertion_bars(&moved).is_empty(),
        "no feedback after Escape"
    );
    headless.release_at(over);
    let after = headless.render();
    assert_eq!(slot_members(&headless.model), order);
    assert_eq!(headless.model.active_workspace_id(), Some(b));
    assert!(
        output_text(&after).contains("Show diagnostics"),
        "Escape during a drag leaves the About card open"
    );
    // A plain Escape is not consumed: the control for the check above.
    headless.render();
    headless.escape_down();
    assert!(headless
        .ctx
        .input(|input| input.key_pressed(egui::Key::Escape)));

    // Release with the pointer over the terminal card.
    headless.click(made_app::theme::wordmark_id());
    headless.render();
    let start = tab_rect(&headless, a).center();
    headless.press_at(start);
    headless.pointer_to(start, over);
    let card = egui::pos2(500.0, 400.0);
    let outside = headless.pointer_to(over, card);
    assert!(
        insertion_bars(&outside).is_empty(),
        "no outcome outside the strip"
    );
    headless.release_at(card);
    headless.render();
    assert_eq!(slot_members(&headless.model), order);
    assert_eq!(headless.model.active_workspace_id(), Some(b));
}

/// Spec `Reorder and group feedback are distinct`.
#[cfg(unix)]
#[test]
fn tab_groups_reorder_and_group_feedback_are_distinct() {
    if isolated("tab_groups_reorder_and_group_feedback_are_distinct") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    let [a, b, c] = [ids[0], ids[1], ids[2]];
    headless.render();
    headless.render();
    let (a_rect, b_rect, c_rect) = (
        tab_rect(&headless, a),
        tab_rect(&headless, b),
        tab_rect(&headless, c),
    );
    let start = a_rect.center();
    headless.press_at(start);
    let mut pointer = start;
    let mut go = |headless: &mut Headless, to: egui::Pos2| {
        let output = headless.pointer_to(pointer, to);
        pointer = to;
        output
    };
    let left = go(&mut headless, at_share(b_rect, 0.1));
    assert_eq!(insertion_bars(&left).len(), 1);
    assert!(group_tints(&left).is_empty());
    assert!(
        (insertion_bars(&left)[0].center().x - (a_rect.right() + b_rect.left()) / 2.0).abs() < 0.6,
        "the left quarter of B inserts before B"
    );
    let center = go(&mut headless, at_share(b_rect, 0.5));
    assert!(
        insertion_bars(&center).is_empty(),
        "the center draws no bar"
    );
    // The whole target tab is tinted, once. The preview's patch beside the
    // icons is a tint too, so count only the tab-sized one.
    let tints = group_tints(&center);
    assert_eq!(
        tints
            .iter()
            .filter(|tint| (tint.min - b_rect.min).length() < 0.6
                && (tint.max - b_rect.max).length() < 0.6)
            .count(),
        1,
        "the whole target tab is tinted: {tints:?} vs {b_rect:?}"
    );
    let right = go(&mut headless, at_share(b_rect, 0.9));
    assert_eq!(insertion_bars(&right).len(), 1);
    assert!(group_tints(&right).is_empty());
    let gap = go(
        &mut headless,
        egui::pos2((b_rect.right() + c_rect.left()) / 2.0, b_rect.center().y),
    );
    assert_eq!(insertion_bars(&gap).len(), 1, "the gap reorders");
    assert!(group_tints(&gap).is_empty());
    // Over its own slot: no outcome and no feedback.
    let own = go(&mut headless, at_share(a_rect, 0.5));
    assert!(insertion_bars(&own).is_empty() && group_tints(&own).is_empty());
    headless.release_at(pointer);
}

/// Spec `Releasing in empty strip space appends after the last visible tab`.
#[cfg(unix)]
#[test]
fn tab_groups_releasing_in_empty_strip_space_appends_after_the_last_visible_tab() {
    if isolated("tab_groups_releasing_in_empty_strip_space_appends_after_the_last_visible_tab") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    let [a, b, c] = [ids[0], ids[1], ids[2]];
    headless.render();
    headless.render();
    let plus = headless.response(top_action_id("open-folder")).rect;
    let free = egui::pos2(plus.right() + 60.0, plus.center().y);
    headless.drag_to(workspace_tab_id(a), free);
    assert_eq!(slot_members(&headless.model), [[b], [c], [a]]);

    // A second run releases over the terminal card: nothing changes.
    headless.drag_to(workspace_tab_id(b), egui::pos2(500.0, 400.0));
    assert_eq!(slot_members(&headless.model), [[b], [c], [a]]);
    // The `+` control itself is part of the empty strip space.
    headless.drag_to(workspace_tab_id(b), plus.center());
    assert_eq!(slot_members(&headless.model), [[c], [a], [b]]);
}

/// Spec `Pressing the close affordance and moving does not drag`.
#[cfg(unix)]
#[test]
fn tab_groups_pressing_the_close_affordance_and_moving_does_not_drag() {
    if isolated("tab_groups_pressing_the_close_affordance_and_moving_does_not_drag") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 2);
    let (a, b) = (ids[0], ids[1]);
    headless.render();
    headless.render();
    let close = headless.response(workspace_tab_close_id(a)).rect.center();
    let end = close + egui::vec2(20.0, 0.0);
    assert!(
        tab_rect(&headless, b).contains(end),
        "20px right of A's close lands over B"
    );
    headless.press_at(close);
    let during = headless.pointer_to(close, end);
    assert!(insertion_bars(&during).is_empty() && group_tints(&during).is_empty());
    assert_ne!(
        during.platform_output.cursor_icon,
        egui::CursorIcon::Grabbing
    );
    headless.release_at(end);
    headless.render();
    assert_eq!(slot_members(&headless.model), [[a], [b]]);
    assert_eq!(headless.model.workspace_count(), 2, "nothing closed");
    assert_eq!(headless.model.active_workspace_id(), Some(b));
}

/// Spec `Dragging never touches processes or selection` (egui half).
#[cfg(unix)]
#[test]
fn tab_groups_dragging_never_touches_processes_or_selection() {
    if isolated("tab_groups_dragging_never_touches_processes_or_selection") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    let [a, b, c] = [ids[0], ids[1], ids[2]];
    let snapshot = |headless: &Headless| -> Vec<(Option<u32>, PathBuf, bool)> {
        ids.iter()
            .map(|id| {
                let workbench = headless.model.workspace(*id).unwrap();
                let terminal = workbench.terminal().unwrap();
                (
                    terminal.pid(),
                    workbench.shell_cwd().to_path_buf(),
                    terminal.is_running(),
                )
            })
            .collect()
    };
    let before = snapshot(&headless);
    headless.render();
    headless.render();
    // Across each other, cancelled by Escape, and dropped after the last tab.
    headless.drag_to(workspace_tab_id(a), at_share(tab_rect(&headless, c), 0.9));
    let start = tab_rect(&headless, b).center();
    let over = at_share(tab_rect(&headless, a), 0.5);
    headless.press_at(start);
    headless.pointer_to(start, over);
    headless.escape_down();
    headless.release_at(over);
    headless.render();
    let plus = headless.response(top_action_id("open-folder")).rect;
    headless.drag_to(
        workspace_tab_id(c),
        egui::pos2(plus.right() + 60.0, plus.center().y),
    );
    assert_eq!(snapshot(&headless), before);
    assert_eq!(headless.model.active_workspace_id(), Some(c));
    assert_eq!(headless.model.workspace_count(), 3);
}

/// Spec `Order is not persisted`.
#[cfg(unix)]
#[test]
fn tab_groups_order_is_not_persisted() {
    if isolated("tab_groups_order_is_not_persisted") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    assert!(headless.model.reorder_tab(0, 3));
    assert!(headless.model.group_tabs(0, 1));
    assert_ne!(
        slot_members(&headless.model),
        [[ids[0]], [ids[1]], [ids[2]]]
    );
    // A restart is a new model over the same folders: opening order, plain.
    let temp = tempfile::tempdir().unwrap();
    let mut restarted =
        AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let reopened: Vec<WorkspaceId> = (0..3)
        .map(|index| {
            let root = fixture_workspace(temp.path(), &format!("tab-{index}"), "main.rs");
            open_workspace(&mut restarted, &root)
        })
        .collect();
    assert_eq!(
        slot_members(&restarted),
        reopened.iter().map(|id| vec![*id]).collect::<Vec<_>>()
    );
    assert!(restarted
        .tab_slots()
        .iter()
        .all(|slot| matches!(slot, Slot::Single(_))));
    restarted.shutdown();
}

/// Spec `Dropping on the body groups, dropping at an edge reorders`.
#[cfg(unix)]
#[test]
fn tab_groups_dropping_on_the_body_groups_dropping_at_an_edge_reorders() {
    if isolated("tab_groups_dropping_on_the_body_groups_dropping_at_an_edge_reorders") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    let [a, b, c] = [ids[0], ids[1], ids[2]];
    assert!(headless.model.switch_workspace(a));
    headless.render();
    headless.render();
    headless.drag_to(workspace_tab_id(c), tab_rect(&headless, b).center());
    assert_eq!(slot_members(&headless.model), [vec![a], vec![b, c]]);
    assert_eq!(group_focus(&headless.model, 1), b, "the target's focus");
    headless.render();
    let group = tab_slot_id(&headless.model.tab_slots()[1]);
    let body = headless.response(group).rect;
    let icon = headless.response(group_member_icon_id(c)).rect;
    assert_eq!(body.size(), tab_rect(&headless, a).size().max(body.size()));
    assert!(
        (icon.left() - body.right()).abs() < 0.01 && icon.size() == egui::vec2(24.0, 24.0),
        "C's icon follows B's tab portion: {icon:?} vs {body:?}"
    );

    // The group moves by its body to the left quarter of A.
    let a_rect = tab_rect(&headless, a);
    headless.drag_to(group, at_share(a_rect, 0.1));
    assert_eq!(slot_members(&headless.model), [vec![b, c], vec![a]]);
    assert_eq!(headless.model.active_workspace_id(), Some(a));
}

/// Spec `Hidden tabs are reached through visible neighbors`.
#[cfg(unix)]
#[test]
fn tab_groups_hidden_tabs_are_reached_through_visible_neighbors() {
    if isolated("tab_groups_hidden_tabs_are_reached_through_visible_neighbors") {
        return;
    }
    let overflowing = |selected: usize| {
        let temp = tempfile::tempdir().unwrap();
        let mut model =
            AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
        // Enough tabs to overflow in every family: the caption buttons and the
        // macOS traffic lights take different widths from the strip.
        let ids: Vec<WorkspaceId> = (0..10)
            .map(|index| {
                let root = fixture_workspace(
                    temp.path(),
                    &format!("workspace-with-a-long-name-{index}"),
                    "main.rs",
                );
                open_workspace(&mut model, &root)
            })
            .collect();
        assert!(model.switch_workspace(ids[selected]));
        let mut headless = Headless::new(model, 1280.0, 800.0);
        headless.render();
        headless.render();
        (temp, headless, ids)
    };
    let visible = |headless: &Headless, ids: &[WorkspaceId]| -> Vec<usize> {
        (0..ids.len())
            .filter(|index| {
                headless
                    .ctx
                    .read_response(workspace_tab_id(ids[*index]))
                    .is_some()
            })
            .collect()
    };
    let overflow_order = |headless: &mut Headless, ids: &[WorkspaceId]| -> Vec<usize> {
        let shown = visible(headless, ids);
        headless.focus(top_action_id("workspace-overflow"));
        headless.press_key(egui::Key::Enter);
        headless.render();
        headless.render();
        let mut rows: Vec<(f32, usize)> = visible(headless, ids)
            .into_iter()
            .filter(|index| !shown.contains(index))
            .map(|index| (tab_rect(headless, ids[index]).top(), index))
            .collect();
        rows.sort_by(|left, right| left.0.total_cmp(&right.0));
        rows.into_iter().map(|(_, index)| index).collect()
    };
    let hidden_of = |order: &[usize], shown: &[usize]| -> Vec<usize> {
        order
            .iter()
            .copied()
            .filter(|index| !shown.contains(index))
            .collect()
    };

    // The active tab is last: tabs hidden between two visible ones, and a
    // drop in the gap lands before the right-hand visible tab.
    let (_temp, mut headless, ids) = overflowing(9);
    let shown = visible(&headless, &ids);
    assert!(shown.contains(&9) && shown.len() < ids.len(), "{shown:?}");
    let right = *shown.last().unwrap();
    let left = shown[shown.len() - 2];
    assert!(right - left > 1, "a hidden tab sits between: {shown:?}");
    let gap = egui::pos2(
        (tab_rect(&headless, ids[left]).right() + tab_rect(&headless, ids[right]).left()) / 2.0,
        tab_rect(&headless, ids[left]).center().y,
    );
    let dragged = shown[0];
    headless.drag_to(workspace_tab_id(ids[dragged]), gap);
    let mut expected: Vec<usize> = (0..ids.len()).filter(|index| *index != dragged).collect();
    let at = expected.iter().position(|index| *index == right).unwrap();
    expected.insert(at, dragged);
    let order: Vec<usize> = headless
        .model
        .tab_slots()
        .iter()
        .map(|slot| {
            ids.iter()
                .position(|id| *id == slot.focused_workspace())
                .unwrap()
        })
        .collect();
    assert_eq!(order, expected, "before the right-hand visible tab");
    let shown = visible(&headless, &ids);
    assert_eq!(
        overflow_order(&mut headless, &ids),
        hidden_of(&expected, &shown),
        "the list shows the hidden tabs in the new order"
    );
    drop(headless);

    // The active tab is second: hidden tabs follow the last visible one, and
    // a drop over `+` lands right after it, before every hidden tab.
    let (_temp, mut headless, ids) = overflowing(1);
    let shown = visible(&headless, &ids);
    let last = *shown.last().unwrap();
    assert!(last < ids.len() - 1, "hidden tabs follow: {shown:?}");
    let dragged = shown[0];
    let plus = headless.response(top_action_id("open-folder")).rect;
    headless.drag_to(workspace_tab_id(ids[dragged]), plus.center());
    let mut expected: Vec<usize> = (0..ids.len()).filter(|index| *index != dragged).collect();
    let at = expected.iter().position(|index| *index == last).unwrap();
    expected.insert(at + 1, dragged);
    let order: Vec<usize> = headless
        .model
        .tab_slots()
        .iter()
        .map(|slot| {
            ids.iter()
                .position(|id| *id == slot.focused_workspace())
                .unwrap()
        })
        .collect();
    assert_eq!(order, expected, "after the last visible tab");
    let shown = visible(&headless, &ids);
    assert_eq!(
        overflow_order(&mut headless, &ids),
        hidden_of(&expected, &shown),
        "the list shows the hidden tabs in the new order"
    );
}

// ── Tab groups: group tabs (tab_groups_*) ───────────────────────────────────

/// A remote (SSH) workspace tab bound to a new saved server.
fn attach_remote_tab(
    model: &mut AppModel,
    name: &str,
    host: &str,
    user: Option<&str>,
    port: Option<u16>,
) -> WorkspaceId {
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{Identity, RemotePath, TabCapability};
    // Saving a server writes the registry: never into a real home.
    assert_ssh_fixture_is_isolated("attach_remote_tab");
    let authority = model
        .add_ssh_metadata(ServerMetadata {
            display_name: name.into(),
            host: host.into(),
            user: user.map(str::to_owned),
            port,
            key_file: None,
            initial_directory: None,
        })
        .expect("server metadata saves");
    model
        .attach_remote_model(
            authority,
            RemoteWorkspace::new(
                Identity {
                    authority,
                    tab: TabCapability::random().unwrap(),
                    epoch: 1,
                    generation: 1,
                },
                RemotePath::new(b"/project".to_vec()).unwrap(),
            )
            .unwrap(),
            false,
        )
        .expect("remote model attaches");
    model.active_workspace_id().unwrap()
}

/// Connect a remote tab's OpenCode with one busy, one attention and one idle
/// session.
fn give_remote_sessions(headless: &mut Headless, id: WorkspaceId) {
    use made_bridge::state::SessionSnapshot;
    use made_remote::protocol::{Operation, WireEnvelope};
    let snapshot: SessionSnapshot = serde_json::from_value(json!({
        "revision": 1,
        "activeSessionID": "busy-1",
        "tabsEnabled": true,
        "sessions": [
            {"sessionID": "busy-1", "title": "Busy", "active": true, "busy": true, "directory": "/project"},
            {"sessionID": "atten-1", "title": "Attention", "active": false, "attention": true, "directory": "/project"},
            {"sessionID": "idle-1", "title": "Idle", "active": false, "directory": "/project"}
        ]
    }))
    .unwrap();
    let workbench = headless.model.workspace_mut(id).unwrap();
    let remote = workbench.remote_workspace_mut().unwrap();
    let identity = remote.identity().clone();
    remote
        .accept_session_event(WireEnvelope::new(
            identity,
            1,
            Operation::SessionSnapshot { snapshot },
        ))
        .expect("the session snapshot applies");
    headless.pump_until(|model| model.workspace(id).unwrap().session_map().rows().len() == 3);
    headless.render();
    headless.render();
}

/// The SSH badge discs painted on the leading icon of a 24×24 member cell.
fn cell_badge_discs(output: &egui::FullOutput, cell: egui::Rect) -> Vec<egui::epaint::CircleShape> {
    let center = made_app::ui::ssh_tab_badge_center(egui::Rect::from_center_size(
        cell.center(),
        egui::Vec2::splat(16.0),
    ));
    circle_shapes(output)
        .into_iter()
        .filter(|circle| {
            (circle.radius - made_app::theme::SSH_TAB_BADGE_RADIUS).abs() < 0.01
                && (circle.center - center).length() < 0.5
        })
        .collect()
}

/// The group (OpenCode-branded remote tab with three sessions focused and
/// selected, a local shell, a plain remote shell on `prod`) at `width`×`height`.
fn mixed_group(width: f32, height: f32) -> (tempfile::TempDir, Headless, [WorkspaceId; 3]) {
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let shell_root = fixture_workspace(temp.path(), "shell", "main.rs");
    let shell = open_workspace(&mut model, &shell_root);
    let branded = attach_remote_tab(&mut model, "work", "work.example.org", None, None);
    let prod = attach_remote_tab(
        &mut model,
        "prod",
        "prod.example.org",
        Some("deploy"),
        Some(2222),
    );
    let mut headless = Headless::new(model, width, height);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 0.0
    });
    give_remote_sessions(&mut headless, branded);
    group_all(&mut headless.model, &[branded, shell, prod]);
    headless.render();
    headless.render();
    (temp, headless, [branded, shell, prod])
}

/// Spec `A group tab shows the focused member and the others as icons`.
#[cfg(unix)]
#[test]
fn tab_groups_a_group_tab_shows_the_focused_member_and_the_others_as_icons() {
    if isolated("tab_groups_a_group_tab_shows_the_focused_member_and_the_others_as_icons") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let shell_root = fixture_workspace(temp.path(), "shell", "main.rs");
    let shell = open_workspace(&mut model, &shell_root);
    let branded = attach_remote_tab(&mut model, "work", "work.example.org", None, None);
    let prod = attach_remote_tab(
        &mut model,
        "prod",
        "prod.example.org",
        Some("deploy"),
        Some(2222),
    );
    let mut headless = Headless::new(model, 1280.0, 800.0);
    give_remote_sessions(&mut headless, branded);
    // The branded member's plain tab, before grouping.
    let plain = tab_rect(&headless, branded);
    let plain_output = headless.render();
    assert_status_dot(
        &plain_output,
        plain,
        made_app::theme::WARNING,
        "the plain tab",
    );

    group_all(&mut headless.model, &[branded, shell, prod]);
    headless.render();
    let output = headless.render();
    assert_eq!(headless.model.tab_slots().len(), 1, "one tab for the group");
    let body = headless
        .response(tab_slot_id(&headless.model.tab_slots()[0]))
        .rect;
    assert!(
        body.width() >= plain.width() - 0.01 && body.height() == plain.height(),
        "the focused member's portion is at least its plain width: {body:?} vs {plain:?}"
    );
    assert_status_dot(
        &output,
        body,
        made_app::theme::WARNING,
        "the focused portion",
    );
    assert!(
        text_rects(&output, "Busy", 55.0)
            .iter()
            .any(|rect| body.contains_rect(*rect)),
        "the focused member's label"
    );
    let mark = painted_images(&output)
        .into_iter()
        .find(|image| (image.rect.width() - 16.0).abs() < 0.75 && body.contains_rect(image.rect))
        .expect("the OpenCode mark");
    assert_eq!(
        mark.texture,
        icon_texture(&headless.ctx, icon_named("opencode.svg"))
    );

    // The shell's terminal glyph and the SSH badge, 24×24 targets in member
    // order directly after the plain portion.
    let shell_icon = headless.response(group_member_icon_id(shell)).rect;
    let prod_icon = headless.response(group_member_icon_id(prod)).rect;
    for (icon, left) in [(shell_icon, body.right()), (prod_icon, body.right() + 24.0)] {
        assert_eq!(icon.size(), egui::vec2(24.0, 24.0));
        assert!((icon.left() - left).abs() < 0.01, "{icon:?}");
        assert!(
            text_in_rect(&output, icon).is_empty(),
            "a member icon adds no label"
        );
    }
    assert!(cell_badge_discs(&output, shell_icon).is_empty(), "local");
    assert_eq!(cell_badge_discs(&output, prod_icon).len(), 1, "SSH badge");
    // One short hairline, between the portion and the first icon.
    let hairlines: Vec<_> = rect_shapes(&output)
        .iter()
        .map(|shape| shape.rect)
        .filter(|rect| rect.width() == 1.0 && rect.height() == 12.0 && rect.top() < 20.0)
        .collect();
    assert_eq!(hairlines.len(), 1, "{hairlines:?}");
    assert!((hairlines[0].right() - body.right()).abs() < 0.01);
    assert!((hairlines[0].center().y - body.center().y).abs() < 0.01);
    assert_eq!(slot_rect(&headless, 0).width(), body.width() + 48.0);
    assert_eq!(
        rect_shapes(&output)
            .iter()
            .filter(|shape| shape.fill == made_app::theme::BG_TAB_SELECTED
                && shape.rect.width() > 100.0
                && shape.rect.top() < 20.0)
            .count(),
        1,
        "one selected treatment around the union"
    );
    assert_eq!(
        rect_shapes(&output)
            .iter()
            .filter(
                |shape| shape.fill == made_app::theme::BG_TAB_SELECTED && shape.rect.top() < 20.0
            )
            .map(|shape| shape.rect)
            .next(),
        Some(painted_tab_rect(&output, slot_rect(&headless, 0)))
    );
}

/// Spec `Hovering a member icon shows the full tooltip` and the accessible
/// names of the icons.
#[cfg(unix)]
#[test]
fn tab_groups_hovering_a_member_icon_shows_the_full_tooltip() {
    if isolated("tab_groups_hovering_a_member_icon_shows_the_full_tooltip") {
        return;
    }
    let (_temp, mut headless, [branded, shell, prod]) = mixed_group(1280.0, 800.0);
    assert!(headless.model.switch_workspace(shell));
    headless.render();
    headless.render();
    let summaries = made_app::ui::workspace_tab_summaries(&headless.model);
    let summary = |id: WorkspaceId| summaries.iter().find(|tab| tab.id == id).unwrap().clone();
    // The branded member is now an icon: its full tooltip.
    let output = headless.hover_until_text(group_member_icon_id(branded), "SSH:");
    let text = output_text(&output);
    let first = text.find("Busy").expect("the label");
    let sessions = text.find("Needs attention").expect("the status");
    let host = text
        .find("SSH: work (work.example.org)")
        .expect("the host line");
    assert!(first < sessions && sessions < host, "line order: {text}");
    assert_eq!(
        text.matches("Needs attention").count(),
        1,
        "the status is not repeated: {text}"
    );
    let prod_text =
        output_text(&headless.hover_until_text(group_member_icon_id(prod), "SSH: prod"));
    assert!(
        prod_text.contains("SSH: prod (deploy@prod.example.org:2222)"),
        "{prod_text}"
    );
    assert!(prod_text.contains("/project"), "{prod_text}");

    headless.ctx.enable_accesskit();
    let output = headless.render();
    for id in [branded, prod] {
        let (role, name, _) = accesskit_row_state(&output, group_member_icon_id(id));
        assert_eq!(role, egui::Role::Button);
        assert_eq!(name.as_deref(), Some(summary(id).accessible_name.as_str()));
    }
}

/// Spec `Only what applies`, and the branch once the tab knows it.
#[cfg(unix)]
#[test]
fn a_shell_tab_tooltip_names_its_folder_and_the_branch_when_there_is_one() {
    if isolated("a_shell_tab_tooltip_names_its_folder_and_the_branch_when_there_is_one") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    for (name, repository) in [("plain", false), ("repository", true)] {
        let root = fixture_workspace(temp.path(), name, "main.rs");
        if repository && !git(&root, &["init", "-q", "-b", "feat/tip"]) {
            return;
        }
        let (mut headless, id) = menu_model(&root, &[]);
        let mut expected = format!("{name}\n{}", root.display());
        if repository {
            expected.push_str("\nfeat/tip");
        }
        let tooltip = |model: &made_app::AppModel| {
            let tabs = made_app::ui::workspace_tab_summaries(model);
            tabs.into_iter().find(|tab| tab.id == id).unwrap().tooltip
        };
        headless.pump_until(|model| tooltip(model) == expected);
        let shown = output_text(&headless.hover_until_text(workspace_tab_id(id), &expected));
        assert!(shown.contains(&expected), "{shown}");
    }
}

/// Spec `Clicking an icon swaps the focused member` and `A group tab keeps its
/// state across a focus swap`.
#[cfg(unix)]
#[test]
fn tab_groups_clicking_an_icon_swaps_the_focused_member_and_keeps_group_state() {
    if isolated("tab_groups_clicking_an_icon_swaps_the_focused_member_and_keeps_group_state") {
        return;
    }
    let (_temp, mut headless, [branded, shell, prod]) = mixed_group(1280.0, 800.0);
    let pids = |headless: &Headless| -> Vec<Option<u32>> {
        [shell]
            .iter()
            .map(|id| {
                headless
                    .model
                    .workspace(*id)
                    .and_then(Workbench::terminal)
                    .and_then(made_app::TerminalPane::pid)
            })
            .collect()
    };
    let before_pids = pids(&headless);
    let group = tab_slot_id(&headless.model.tab_slots()[0]);
    let group_close = tab_slot_close_id(&headless.model.tab_slots()[0]);

    // The close affordance is revealed by hover, and the tab keeps keyboard
    // focus: both survive the focus swap.
    headless.focus(group);
    headless.hover(group_close);
    headless.advance(0.3);
    let revealed = headless.render();
    assert!(
        !text_colors(&revealed, "×", 55.0).is_empty(),
        "close revealed"
    );

    headless.click(group_member_icon_id(shell));
    assert_eq!(headless.model.active_workspace_id(), Some(shell));
    assert_eq!(
        slot_members(&headless.model),
        [vec![shell, branded, prod]],
        "the focused member and the clicked one swap places"
    );
    assert_eq!(group_focus(&headless.model, 0), shell);
    assert_eq!(pids(&headless), before_pids, "no process restarted");
    headless.render();
    headless.advance(0.3);
    let output = headless.render();
    let body = headless.response(group).rect;
    assert!(
        text_rects(&output, "shell", 55.0)
            .iter()
            .any(|rect| body.contains_rect(*rect)),
        "the group tab now presents the shell as a plain tab"
    );
    assert!(
        headless
            .ctx
            .read_response(group_member_icon_id(branded))
            .is_some_and(|icon| icon.rect.left() >= body.right()),
        "the previous focus became an icon"
    );
    // The old focus took the clicked icon's place, before the SSH icon.
    assert!(
        headless.response(group_member_icon_id(branded)).rect.left()
            < headless.response(group_member_icon_id(prod)).rect.left()
    );

    // The close affordance now closes the new focused member.
    headless.click(group_close);
    assert!(headless.model.workspace(shell).is_none());
    assert!(headless.model.workspace(branded).is_some());
    assert_eq!(slot_members(&headless.model), [vec![branded, prod]]);
}

/// Spec `A group tab keeps its state across a focus swap`: a pointer click on
/// a member icon leaves the focus where a plain tab click does (the terminal),
/// so Backspace goes to the shell and closes nothing; Enter on an icon keeps
/// the keyboard on the group tab. The close reveal survives either.
#[cfg(unix)]
#[test]
fn tab_groups_a_group_tab_keeps_keyboard_focus_across_a_focus_swap() {
    if isolated("tab_groups_a_group_tab_keeps_keyboard_focus_across_a_focus_swap") {
        return;
    }
    let (_temp, mut headless, [branded, shell, _prod]) = mixed_group(1280.0, 800.0);
    let group = tab_slot_id(&headless.model.tab_slots()[0]);
    let terminal_focus = |headless: &Headless, id: WorkspaceId| {
        headless
            .model
            .workspace(id)
            .and_then(Workbench::terminal)
            .and_then(made_app::TerminalPane::focus_id)
    };
    headless.focus(group);
    assert!(headless.ctx.memory(|memory| memory.has_focus(group)));
    let workspaces = headless.model.workspace_count();
    headless.click(group_member_icon_id(shell));
    headless.render();
    headless.render();
    assert_eq!(group_focus(&headless.model, 0), shell);
    assert_eq!(tab_slot_id(&headless.model.tab_slots()[0]), group);
    assert!(
        !headless.ctx.memory(|memory| memory.has_focus(group)),
        "a pointer click does not hand the keyboard back to the tab"
    );
    assert_eq!(
        headless.ctx.memory(|memory| memory.focused()),
        terminal_focus(&headless, shell),
        "the terminal has the focus, as after a plain tab click"
    );
    headless.press_key(egui::Key::Backspace);
    headless.render();
    assert_eq!(
        headless.model.workspace_count(),
        workspaces,
        "nothing closed"
    );
    assert_eq!(group_focus(&headless.model, 0), shell);

    // Enter on an icon keeps the keyboard on the group tab.
    headless.focus(group_member_icon_id(branded));
    headless.press_key(egui::Key::Enter);
    headless.render();
    headless.render();
    assert_eq!(group_focus(&headless.model, 0), branded);
    assert!(
        headless.ctx.memory(|memory| memory.has_focus(group)),
        "the keyboard stays on the group tab"
    );

    // The close reveal is keyed by the group, so a swap does not restart it:
    // the glyph is still painted on the first frames after the click.
    let close = headless
        .response(tab_slot_close_id(&headless.model.tab_slots()[0]))
        .rect;
    let mut time = headless.last_time;
    let mut step = |headless: &mut Headless, events: Vec<egui::Event>| {
        time += 1.0 / 60.0;
        headless.render_events_at(events, time)
    };
    step(
        &mut headless,
        vec![egui::Event::PointerMoved(close.center())],
    );
    for _ in 0..30 {
        step(&mut headless, Vec::new());
    }
    let revealed = step(&mut headless, Vec::new());
    assert!(!text_colors(&revealed, "×", 55.0).is_empty(), "revealed");
    let icon = headless.response(group_member_icon_id(shell)).rect.center();
    step(&mut headless, vec![egui::Event::PointerMoved(icon)]);
    step(&mut headless, vec![pointer_button(icon, true)]);
    let swapped = step(&mut headless, vec![pointer_button(icon, false)]);
    assert_eq!(group_focus(&headless.model, 0), shell);
    let after = step(&mut headless, Vec::new());
    assert!(
        !text_colors(&swapped, "×", 55.0).is_empty() || !text_colors(&after, "×", 55.0).is_empty(),
        "the reveal state survives the swap"
    );
}

/// Spec `A member icon drags by the same zones`.
#[cfg(unix)]
#[test]
fn tab_groups_a_member_icon_drags_by_the_same_zones() {
    if isolated("tab_groups_a_member_icon_drags_by_the_same_zones") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 4);
    let [a, b, c, d] = [ids[0], ids[1], ids[2], ids[3]];
    group_all(&mut headless.model, &[a, b, c]);
    headless.render();
    headless.render();
    assert_eq!(slot_members(&headless.model), [vec![a, b, c], vec![d]]);
    let group_rect = slot_rect(&headless, 0);

    // The center of its own group's tab: no outcome.
    headless.drag_to(group_member_icon_id(b), group_rect.center());
    assert_eq!(slot_members(&headless.model), [vec![a, b, c], vec![d]]);

    // The right 25% of its own group's tab: a plain tab right after the group.
    headless.drag_to(
        group_member_icon_id(b),
        at_share(slot_rect(&headless, 0), 0.9),
    );
    assert_eq!(
        slot_members(&headless.model),
        [vec![a, c], vec![b], vec![d]]
    );

    // Free strip space after D: a plain tab after D, the group left as A alone
    // presenting as A's plain tab.
    headless.render();
    let plus = headless.response(top_action_id("open-folder")).rect;
    headless.drag_to(
        group_member_icon_id(c),
        egui::pos2(plus.right() + 60.0, plus.center().y),
    );
    assert_eq!(slot_members(&headless.model), [[a], [b], [d], [c]]);
    assert!(matches!(headless.model.tab_slots()[0], Slot::Single(_)));
    assert_eq!(headless.model.active_workspace_id(), Some(a));
}

/// Spec `Merging groups and extracting a member by drag`.
#[cfg(unix)]
#[test]
fn tab_groups_merging_groups_and_extracting_a_member_by_drag() {
    if isolated("tab_groups_merging_groups_and_extracting_a_member_by_drag") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 5);
    let [a, b, c, d, e] = [ids[0], ids[1], ids[2], ids[3], ids[4]];
    group_all(&mut headless.model, &[c, d]);
    group_all(&mut headless.model, &[a, b]);
    assert_eq!(
        slot_members(&headless.model),
        [vec![a, b], vec![c, d], vec![e]]
    );
    assert!(headless.model.switch_workspace(a));
    headless.render();
    headless.render();

    // Group (A, B) onto the center of (C, D): C, D, A, B with A (selected).
    let target = slot_rect(&headless, 1).center();
    headless.drag_to(tab_slot_id(&headless.model.tab_slots()[0]), target);
    assert_eq!(slot_members(&headless.model), [vec![c, d, a, b], vec![e]]);
    assert_eq!(group_focus(&headless.model, 0), a, "the selected member");

    // B's icon to the right 25% of E: a plain tab after E.
    headless.render();
    headless.drag_to(
        group_member_icon_id(b),
        at_share(tab_rect(&headless, e), 0.9),
    );
    assert_eq!(
        slot_members(&headless.model),
        [vec![c, d, a], vec![e], vec![b]]
    );

    // D's icon released over the terminal card stays in its group.
    headless.render();
    headless.drag_to(group_member_icon_id(d), egui::pos2(500.0, 400.0));
    assert_eq!(
        slot_members(&headless.model),
        [vec![c, d, a], vec![e], vec![b]]
    );

    // An icon dropped on the center of another tab joins it.
    headless.render();
    headless.drag_to(group_member_icon_id(d), tab_rect(&headless, e).center());
    assert_eq!(
        slot_members(&headless.model),
        [vec![c, a], vec![e, d], vec![b]]
    );
}

/// Spec `Remove from group and Ungroup`: secondary click, Menu key, Shift+F10.
#[cfg(unix)]
#[test]
fn tab_groups_remove_from_group_and_ungroup() {
    if isolated("tab_groups_remove_from_group_and_ungroup") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    let [a, b, c] = [ids[0], ids[1], ids[2]];
    group_all(&mut headless.model, &[a, b, c]);
    headless.render();
    headless.render();
    let secondary = |headless: &mut Headless, id: egui::Id| {
        let position = headless.response(id).rect.center();
        headless.render_events(vec![egui::Event::PointerMoved(position)]);
        for pressed in [true, false] {
            headless.render_events(vec![egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        headless.render();
    };

    // A primary click on the icon selects and opens no menu.
    headless.click(group_member_icon_id(b));
    assert_eq!(headless.model.active_workspace_id(), Some(b));
    assert!(headless.ctx.read_response(tab_menu_remove_id()).is_none());
    assert!(headless.model.switch_workspace(a));
    headless.render();

    // Secondary click on B's icon: Remove from group.
    secondary(&mut headless, group_member_icon_id(b));
    assert!(headless.ctx.read_response(tab_menu_ungroup_id()).is_some());
    headless.click(tab_menu_remove_id());
    assert_eq!(slot_members(&headless.model), [vec![a, c], vec![b]]);
    assert_eq!(headless.model.active_workspace_id(), Some(a));

    // Shift+F10 on the focused group tab: Ungroup.
    headless.render();
    headless.focus(tab_slot_id(&headless.model.tab_slots()[0]));
    headless.press_key_with_modifiers(egui::Key::F10, egui::Modifiers::SHIFT);
    headless.render();
    assert!(headless.ctx.read_response(tab_menu_remove_id()).is_some());
    headless.click(tab_menu_ungroup_id());
    assert_eq!(slot_members(&headless.model), [[a], [c], [b]]);
    assert_eq!(headless.model.active_workspace_id(), Some(a));
}

/// A plain tab's context menu opens a Terminal in the folder the tab shows,
/// as a new tab grouped with it; a TUI that is not detected is not offered.
#[cfg(unix)]
#[test]
fn tab_menu_opens_a_terminal_in_the_tab_folder_grouped_with_the_tab() {
    if isolated("tab_menu_opens_a_terminal_in_the_tab_folder_grouped_with_the_tab") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 2);
    let [a, b] = [ids[0], ids[1]];
    assert_eq!(
        headless.model.tab_launch_kinds(a),
        [made_app::open_workspace::LaunchKind::Terminal],
        "no TUI was detected"
    );
    headless.render();
    let position = headless.response(workspace_tab_id(a)).rect.center();
    headless.render_events(vec![egui::Event::PointerMoved(position)]);
    for pressed in [true, false] {
        headless.render_events(vec![egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }]);
    }
    headless.render();
    assert!(
        headless.ctx.read_response(tab_menu_remove_id()).is_none(),
        "not a group"
    );
    headless.click(tab_menu_launch_id(
        made_app::open_workspace::LaunchKind::Terminal,
    ));
    headless.pump_until(|model| model.workspace_count() == 3);
    let c = headless.model.active_workspace_id().unwrap();
    assert!(c != a && c != b);
    assert_eq!(slot_members(&headless.model), [vec![a, c], vec![b]]);
    assert_eq!(group_focus(&headless.model, 0), c);
    let root = headless
        .model
        .workspace(a)
        .unwrap()
        .explorer_root()
        .unwrap()
        .to_path_buf();
    assert_eq!(
        headless.model.workspace(c).unwrap().explorer_root(),
        Some(root.as_path())
    );
    headless.pump_until(|model| {
        model
            .workspace(c)
            .and_then(Workbench::terminal)
            .is_some_and(made_app::TerminalPane::is_running)
    });
    assert_eq!(
        headless.model.workspace(c).unwrap().terminal_target(),
        TerminalTarget::Shell
    );

    // From a member of the group: the new tab joins that group.
    assert!(headless
        .model
        .launch_from_tab(a, made_app::open_workspace::LaunchKind::Terminal)
        .is_ok());
    headless.pump_until(|model| model.workspace_count() == 4);
    let d = headless.model.active_workspace_id().unwrap();
    assert_eq!(slot_members(&headless.model), [vec![a, c, d], vec![b]]);

    // In a group the group items come first, then the open items below them.
    headless.render();
    let position = headless.response(group_member_icon_id(a)).rect.center();
    headless.render_events(vec![egui::Event::PointerMoved(position)]);
    for pressed in [true, false] {
        headless.render_events(vec![egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }]);
    }
    let text = output_text(&headless.render());
    assert!(text.contains("Open in current path"), "{text}");
    assert!(
        !text.contains("Open Terminal"),
        "the caption says Open: {text}"
    );
    let remove = headless.response(tab_menu_remove_id()).rect;
    let ungroup = headless.response(tab_menu_ungroup_id()).rect;
    let terminal = headless
        .response(tab_menu_launch_id(
            made_app::open_workspace::LaunchKind::Terminal,
        ))
        .rect;
    assert!(remove.bottom() <= ungroup.top(), "{remove:?} {ungroup:?}");
    let menu = headless
        .ctx
        .memory(|memory| memory.area_rect(group_member_icon_id(a).with("made-tab-menu")))
        .expect("the menu is shown");
    assert!(
        menu.width() < 240.0,
        "the divider must not widen the menu: {menu:?}"
    );
    assert!(
        ungroup.bottom() + 4.0 < terminal.top(),
        "a divider between: {ungroup:?} {terminal:?}"
    );
}

/// `Set as terminal folder` runs `cd` at the shell prompt: the shell, and so
/// the tab's folder, moves there. A tab whose terminal is not a shell at its
/// prompt is not offered it.
#[cfg(unix)]
#[test]
fn set_as_terminal_folder_moves_the_shell() {
    if isolated("set_as_terminal_folder_moves_the_shell") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 1);
    let a = ids[0];
    let root = headless
        .model
        .workspace(a)
        .unwrap()
        .explorer_root()
        .unwrap()
        .to_path_buf();
    let folder = root.join("it's a dir");
    fs::create_dir(&folder).unwrap();
    let folder = folder.canonicalize().unwrap();
    // The shell reports its folder once its prompt is up.
    headless.pump_until(|model| model.workspace(a).unwrap().shell_cwd() == root);
    assert!(headless
        .model
        .workspace(a)
        .unwrap()
        .terminal_folder_offered());
    assert!(headless
        .model
        .workspace_mut(a)
        .unwrap()
        .set_terminal_folder(&folder));
    headless.pump_until(|model| model.workspace(a).unwrap().shell_cwd() == folder);
    assert_eq!(
        headless.model.workspace(a).unwrap().explorer_root(),
        Some(folder.as_path())
    );
}

/// Spec `Take the terminal to the viewed worktree`: the strip offers it in a
/// shell's tab, and the viewed worktree becomes the session's.
#[cfg(unix)]
#[test]
fn the_peek_strip_takes_the_shell_to_the_viewed_worktree() {
    if isolated("the_peek_strip_takes_the_shell_to_the_viewed_worktree") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 1);
    let a = ids[0];
    let tab = |model: &AppModel| model.workspace(a).unwrap().shell_cwd().to_path_buf();
    let root = headless.model.workspace(a).unwrap().explorer_root();
    let root = root.unwrap().to_path_buf();
    assert!(git(&root, &["init", "-q"]));
    assert!(git(&root, &["add", "."]));
    assert!(git(&root, &["commit", "-qm", "first"]));
    let other = root.with_file_name("other tree");
    let place = other.to_str().unwrap();
    assert!(git(&root, &["worktree", "add", "-q", "--detach", place]));
    let other = other.canonicalize().unwrap();
    // The shell reports its folder once its prompt is up.
    headless.pump_until(|model| tab(model) == root);

    let workspace = headless.model.workspace_mut(a).unwrap();
    workspace.peek_worktree(other.clone());
    let output = headless.render();
    assert!(output_text(&output).contains("Outside terminal session (tab-0)"));
    let scope = headless.model.workspace(a).unwrap().explorer();
    let scope = scope.unwrap().ui_scope();
    let strip = made_app::worktree_section::WorktreeSectionIds::new(scope);
    headless.click(strip.peek_terminal_folder());
    headless.pump_until(|model| tab(model) == other);
    let workspace = headless.model.workspace(a).unwrap();
    assert!(workspace.peek_root().is_none());
    assert_eq!(workspace.explorer_root(), Some(other.as_path()));
    let output = headless.render();
    assert!(!output_text(&output).contains("Outside"));
}

/// Spec `Members of a group are keyboard reachable`, the Menu key and the
/// accessible names of the icons.
#[cfg(unix)]
#[test]
fn tab_groups_members_of_a_group_are_keyboard_reachable() {
    if isolated("tab_groups_members_of_a_group_are_keyboard_reachable") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 7);
    group_all(&mut headless.model, &ids);
    headless.ctx.enable_accesskit();
    headless.render();
    headless.render();
    let group = tab_slot_id(&headless.model.tab_slots()[0]);
    // Tab order: the group, its close affordance, then every icon.
    let mut chain = vec![group, tab_slot_close_id(&headless.model.tab_slots()[0])];
    chain.extend(ids[1..].iter().map(|id| group_member_icon_id(*id)));
    headless.focus(chain[0]);
    for expected in &chain[1..] {
        headless.press_key(egui::Key::Tab);
        headless.render();
        assert_eq!(
            headless.ctx.memory(|memory| memory.focused()),
            Some(*expected),
            "Tab visits every icon after the close affordance"
        );
        let output = headless.render();
        assert!(
            has_stroke_color(&output, made_app::theme::FOCUS),
            "a visible focus ring"
        );
    }
    let output = headless.render();
    for id in &chain[2..] {
        let (role, name, _) = accesskit_row_state(&output, *id);
        assert_eq!(role, egui::Role::Button);
        assert!(name.is_some_and(|name| !name.is_empty()));
        let rect = headless.response(*id).rect;
        assert!(rect.width() >= 24.0 && rect.height() >= 24.0);
    }

    // Enter on an icon selects that member.
    headless.focus(chain[3]);
    headless.press_key(egui::Key::Enter);
    headless.render();
    assert_eq!(headless.model.active_workspace_id(), Some(ids[2]));

    // The Menu key on a focused icon opens the context menu.
    headless.render();
    headless.focus(group_member_icon_id(ids[1]));
    headless.press_key(egui::Key::Menu);
    headless.render();
    assert!(headless.ctx.read_response(tab_menu_remove_id()).is_some());
    assert!(headless.ctx.read_response(tab_menu_ungroup_id()).is_some());
}

/// Every member of a group has an icon: there is no cap, and no chip.
#[cfg(unix)]
#[test]
fn tab_groups_every_member_icon_is_shown_without_a_cap() {
    if isolated("tab_groups_every_member_icon_is_shown_without_a_cap") {
        return;
    }
    for (width, height, count) in [(1280.0, 800.0, 9), (720.0, 480.0, 9), (720.0, 480.0, 20)] {
        let (_temp, mut headless, ids) = running_workspaces(width, height, count);
        group_all(&mut headless.model, &ids);
        headless.render();
        headless.render();
        let icons: Vec<egui::Rect> = ids[1..]
            .iter()
            .map(|id| {
                headless
                    .ctx
                    .read_response(group_member_icon_id(*id))
                    .unwrap_or_else(|| panic!("{width}x{height}: every member has an icon"))
                    .rect
            })
            .collect();
        let plus = headless.response(top_action_id("open-folder")).rect;
        let wordmark = headless.response(made_app::theme::wordmark_id()).rect;
        let union = slot_rect(&headless, 0);
        assert!(union.right() <= plus.left() + 0.5, "{union:?} vs {plus:?}");
        assert!(plus.right() <= wordmark.left());
        assert!(
            icons
                .windows(2)
                .all(|pair| (pair[0].right() - pair[1].left()).abs() < 0.01),
            "icons are adjacent: {icons:?}"
        );
        assert!(
            icons.iter().all(|icon| icon.width() >= 18.0
                && icon.width() <= 24.0
                && (icon.height() - 24.0).abs() < 0.01),
            "icon targets stay between 18 and 24 wide: {icons:?}"
        );
        assert!(
            headless
                .ctx
                .read_response(top_action_id("workspace-overflow"))
                .is_none(),
            "no overflow trigger while every icon fits"
        );
        assert!(
            !output_text(&headless.render()).contains("more workspaces"),
            "there is no chip"
        );
        drop(headless);
    }
}

/// Spec `Many members and narrow windows stay bounded`: under space pressure
/// the focused portion shrinks first, then the icon targets, and only then do
/// trailing icons drop out, with the overflow trigger showing every workspace.
#[cfg(unix)]
#[test]
fn tab_groups_space_pressure_shrinks_portion_then_icons_then_drops_icons() {
    if isolated("tab_groups_space_pressure_shrinks_portion_then_icons_then_drops_icons") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(720.0, 480.0, 9);
    group_all(&mut headless.model, &ids);
    headless.render();
    headless.render();
    let full = tab_slot_width(&headless);
    let mut phases = Vec::new();
    for width in (200..=720).rev().step_by(8) {
        headless.width = width as f32;
        headless.render();
        headless.render();
        let body = headless
            .response(tab_slot_id(&headless.model.tab_slots()[0]))
            .rect;
        let icons: Vec<egui::Rect> = ids[1..]
            .iter()
            .filter_map(|id| headless.ctx.read_response(group_member_icon_id(*id)))
            .map(|response| response.rect)
            .collect();
        let plus = headless.response(top_action_id("open-folder")).rect;
        let union = slot_rect(&headless, 0);
        let overflow = headless
            .ctx
            .read_response(top_action_id("workspace-overflow"))
            .map(|response| response.rect);
        // Nothing overlaps the `+` or the overflow trigger.
        assert!(
            union.right() <= plus.left() + 0.5,
            "{width}: {union:?} vs {plus:?}"
        );
        if let Some(overflow) = overflow {
            assert!(
                union.right() <= overflow.left() + 0.5 && overflow.right() <= plus.left() + 0.5,
                "{width}"
            );
        }
        let slot = icons.first().map_or(24.0, |icon| icon.width());
        let phase = if icons.len() < 8 {
            3
        } else if slot < 24.0 - 0.01 {
            2
        } else if body.width() < full - 0.01 {
            1
        } else {
            0
        };
        match phase {
            1 => assert!(icons.iter().all(|icon| (icon.width() - 24.0).abs() < 0.01)),
            2 => assert!((body.width() - 84.0).abs() < 0.5, "{width}: {body:?}"),
            3 => {
                assert!((body.width() - 84.0).abs() < 0.5, "{width}: {body:?}");
                assert!(icons.iter().all(|icon| (icon.width() - 18.0).abs() < 0.01));
                assert!(overflow.is_some(), "{width}: hidden icons show the trigger");
            }
            _ => {}
        }
        phases.push(phase);
    }
    assert!(
        phases.windows(2).all(|pair| pair[0] <= pair[1]),
        "narrower windows only move on to the next phase: {phases:?}"
    );
    for phase in 0..=3 {
        assert!(
            phases.contains(&phase),
            "phase {phase} is reached: {phases:?}"
        );
    }
}

/// The group tab's width including its icons at the current layout.
fn tab_slot_width(headless: &Headless) -> f32 {
    headless
        .response(tab_slot_id(&headless.model.tab_slots()[0]))
        .rect
        .width()
}

/// Workspaces `workspace-with-a-long-name-N` at 1280×800, the first selected,
/// with the overflow list open.
#[cfg(unix)]
fn overflow_list_open(
    count: usize,
    group: std::ops::Range<usize>,
) -> (tempfile::TempDir, Headless, Vec<WorkspaceId>) {
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ids: Vec<WorkspaceId> = (0..count)
        .map(|index| {
            let root = fixture_workspace(
                temp.path(),
                &format!("workspace-with-a-long-name-{index}"),
                "main.rs",
            );
            open_workspace(&mut model, &root)
        })
        .collect();
    if !group.is_empty() {
        group_all(&mut model, &ids[group]);
    }
    assert!(model.switch_workspace(ids[0]));
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.render();
    headless.render();
    open_overflow_list(&mut headless);
    (temp, headless, ids)
}

#[cfg(unix)]
fn open_overflow_list(headless: &mut Headless) {
    headless.focus(top_action_id("workspace-overflow"));
    headless.press_key(egui::Key::Enter);
    headless.render();
    // Past the list's fade-in.
    headless.frame_after(1.0, Vec::new());
    headless.render();
}

/// The model slots shown in the strip and in the open overflow list, each in
/// screen order.
#[cfg(unix)]
fn shown_and_listed(headless: &Headless) -> (Vec<usize>, Vec<usize>) {
    let mut shown = Vec::new();
    let mut listed = Vec::new();
    for (index, slot) in headless.model.tab_slots().iter().enumerate() {
        if let Some(response) = headless.ctx.read_response(tab_slot_id(slot)) {
            let rect = response.rect;
            if rect.bottom() < 38.0 {
                shown.push((rect.left(), index));
            } else {
                listed.push((rect.top(), index));
            }
        }
    }
    let sorted = |mut slots: Vec<(f32, usize)>| {
        slots.sort_by(|left, right| left.0.total_cmp(&right.0));
        slots.into_iter().map(|(_, index)| index).collect()
    };
    (sorted(shown), sorted(listed))
}

/// Spec `The overflow list shows the hidden tabs as tabs`.
#[cfg(unix)]
#[test]
fn tab_groups_the_overflow_list_shows_the_hidden_tabs_as_tabs() {
    if isolated("tab_groups_the_overflow_list_shows_the_hidden_tabs_as_tabs") {
        return;
    }
    let (_temp, mut headless, ids) = overflow_list_open(7, 4..7);
    let (shown, listed) = shown_and_listed(&headless);
    assert!(!shown.is_empty() && !listed.is_empty());
    assert_eq!(
        [shown.clone(), listed.clone()].concat(),
        [0, 1, 2, 3, 4],
        "every tab once: the strip's, then the hidden ones in strip order"
    );
    // Rows are tabs: same height and idle fill, one width, group icons in it.
    let height = tab_rect(&headless, ids[0]).height();
    let output = headless.render();
    let rows: Vec<egui::Rect> = listed
        .iter()
        .map(|index| {
            let body = headless
                .response(tab_slot_id(&headless.model.tab_slots()[*index]))
                .rect;
            let painted = painted_tab_rect(&output, body);
            assert!((painted.height() - height).abs() < 0.01);
            painted
        })
        .collect();
    assert!(rows
        .iter()
        .all(|row| (row.width() - rows[0].width()).abs() < 0.01));
    let idle = rects_with_fill(&output, made_app::theme::BG_TAB_IDLE);
    let group = *rows.last().unwrap();
    assert!(idle.contains(&group), "{group:?} in {idle:?}");
    for id in &ids[5..7] {
        assert!(group.contains_rect(headless.response(group_member_icon_id(*id)).rect));
    }

    // Closing a row closes its workspace only and leaves the list open.
    let close = headless.response(workspace_tab_close_id(ids[3])).rect;
    headless.press_at(close.center());
    headless.release_at(close.center());
    headless.render();
    headless.render();
    assert!(headless.model.workspace(ids[3]).is_none());
    assert_eq!(headless.model.active_workspace_id(), Some(ids[0]));
    let (_, listed) = shown_and_listed(&headless);
    assert!(!listed.is_empty(), "the list stays open");

    // A secondary click opens the row's context menu over the open list.
    let icon = headless
        .response(group_member_icon_id(ids[6]))
        .rect
        .center();
    headless.render_events(vec![egui::Event::PointerMoved(icon)]);
    for pressed in [true, false] {
        headless.render_events(vec![egui::Event::PointerButton {
            pos: icon,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }]);
    }
    headless.render();
    headless.click(made_app::ui::tab_menu_remove_id());
    assert_eq!(
        slot_members(&headless.model).last().unwrap(),
        &vec![ids[6]],
        "removed from its group"
    );
}

/// Spec `Selecting a hidden tab exchanges it with the last visible tab`.
#[cfg(unix)]
#[test]
fn tab_groups_selecting_a_hidden_tab_exchanges_it_with_the_last_visible_tab() {
    if isolated("tab_groups_selecting_a_hidden_tab_exchanges_it_with_the_last_visible_tab") {
        return;
    }
    let (_temp, mut headless, ids) = overflow_list_open(7, 4..7);
    let (shown, listed) = shown_and_listed(&headless);
    let (last, picked) = (*shown.last().unwrap(), *listed.last().unwrap());
    let mut expected = slot_members(&headless.model);
    expected.swap(last, picked);
    // Focusing the group's second member exchanges it with the first one.
    expected[last].swap(0, 1);
    headless.click(group_member_icon_id(ids[5]));
    headless.render();
    headless.render();
    assert_eq!(headless.model.active_workspace_id(), Some(ids[5]));
    assert_eq!(slot_members(&headless.model), expected);
    let (now, listed) = shown_and_listed(&headless);
    assert!(listed.is_empty(), "selecting closes the list");
    assert_eq!(now, shown, "the other visible tabs stay");
    // Selecting another visible tab does not send the picked one back.
    assert!(shown.len() > 1, "{shown:?}");
    headless.click(workspace_tab_id(ids[0]));
    headless.render();
    headless.render();
    assert_eq!(headless.model.active_workspace_id(), Some(ids[0]));
    assert_eq!(shown_and_listed(&headless).0, now);
}

/// The selected tab shows in the strip even when its workspace also has a file
/// tab there: the picked terminal tab, not the file tab, is the active one.
#[cfg(unix)]
#[test]
fn tab_groups_a_picked_terminal_tab_shows_beside_its_file_tab() {
    if isolated("tab_groups_a_picked_terminal_tab_shows_beside_its_file_tab") {
        return;
    }
    let (_temp, mut headless, ids) = overflow_list_open(7, 0..0);
    // The list may lie over the explorer.
    headless.escape_down();
    wait_explorer_ready(&mut headless, ids[0]);
    let row = headless
        .model
        .workspace(ids[0])
        .unwrap()
        .explorer()
        .unwrap()
        .row_widget_id(0);
    headless.click(row);
    headless.render();
    headless.render();
    let (file, terminal) = (TabMember::File(ids[0]), TabMember::Workspace(ids[0]));
    // The file tab first and the last tab shown, then the terminal tab dragged
    // to the end of the list.
    assert!(headless.model.extract_tab_member(file, 0));
    assert!(headless.model.switch_workspace(ids[6]));
    headless.render();
    headless.render();
    assert!(headless.model.switch_tab_member(file));
    headless.render();
    headless.render();
    open_overflow_list(&mut headless);
    let end = tab_rect(&headless, ids[5]);
    let end = egui::pos2(end.center().x, end.top() + end.height() * 0.9);
    headless.drag_to(workspace_tab_id(ids[0]), end);
    headless.render();
    let (shown, listed) = shown_and_listed(&headless);
    assert!(
        shown.starts_with(&[0]) && shown.ends_with(&[7]),
        "{shown:?}"
    );
    assert!(listed.contains(&6), "{listed:?}");
    headless.click(workspace_tab_id(ids[0]));
    headless.render();
    headless.render();
    assert_eq!(headless.model.active_member(), Some(terminal));
    assert_eq!(headless.model.tab_slots()[7], Slot::Single(terminal));
    assert_eq!(shown_and_listed(&headless).0.last(), Some(&7));
}

/// Spec `Workspace Tab Overflow List`: closing, keyboard and scrolling.
#[cfg(unix)]
#[test]
fn tab_groups_the_overflow_list_closes_scrolls_and_takes_the_keyboard() {
    if isolated("tab_groups_the_overflow_list_closes_scrolls_and_takes_the_keyboard") {
        return;
    }
    let (_temp, mut headless, ids) = overflow_list_open(8, 0..0);
    let listed = |headless: &Headless| shown_and_listed(headless).1;
    assert!(!listed(&headless).is_empty());
    headless.escape_down();
    headless.render();
    headless.render();
    assert!(listed(&headless).is_empty(), "Escape closes the list");

    open_overflow_list(&mut headless);
    assert!(!listed(&headless).is_empty());
    let outside = egui::pos2(300.0, 600.0);
    headless.press_at(outside);
    headless.release_at(outside);
    headless.render();
    headless.render();
    assert!(listed(&headless).is_empty(), "a click outside closes it");

    open_overflow_list(&mut headless);
    headless.focus(workspace_tab_id(ids[7]));
    headless.press_key(egui::Key::Enter);
    headless.render();
    headless.render();
    assert_eq!(headless.model.active_workspace_id(), Some(ids[7]));
    assert!(listed(&headless).is_empty(), "Enter on a row selects it");

    // Shorter than its rows, the list scrolls to the last one.
    headless.height = 180.0;
    headless.render();
    open_overflow_list(&mut headless);
    let last = *listed(&headless).last().unwrap();
    let id = tab_slot_id(&headless.model.tab_slots()[last]);
    assert!(headless.response(id).rect.bottom() > 180.0);
    let first = listed(&headless)[0];
    let over = headless
        .response(tab_slot_id(&headless.model.tab_slots()[first]))
        .rect
        .center();
    headless.render_events(vec![egui::Event::PointerMoved(over)]);
    headless.render_events(vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -1000.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    }]);
    for _ in 0..30 {
        headless.frame_after(1.0 / 60.0, Vec::new());
    }
    assert!(headless.response(id).rect.bottom() <= 180.0);
}

/// Spec `Dragging between the strip and the overflow list`.
#[cfg(unix)]
#[test]
fn tab_groups_drags_between_the_strip_and_the_overflow_list() {
    if isolated("tab_groups_drags_between_the_strip_and_the_overflow_list") {
        return;
    }
    let (_temp, mut headless, ids) = overflow_list_open(8, 0..0);
    let order = |headless: &Headless| -> Vec<usize> {
        slot_members(&headless.model)
            .iter()
            .map(|members| ids.iter().position(|id| *id == members[0]).unwrap())
            .collect()
    };
    let height_share = |rect: egui::Rect, share: f32| {
        egui::pos2(rect.center().x, rect.top() + rect.height() * share)
    };
    // From the list to right after the first tab: shown there, unselected.
    let to = at_share(tab_rect(&headless, ids[0]), 0.9);
    headless.drag_to(workspace_tab_id(ids[7]), to);
    headless.render();
    assert_eq!(order(&headless), [0, 7, 1, 2, 3, 4, 5, 6]);
    assert_eq!(headless.model.active_workspace_id(), Some(ids[0]));
    let (shown, listed) = shown_and_listed(&headless);
    assert!(shown.contains(&1), "the dropped tab shows: {shown:?}");
    assert!(!listed.is_empty(), "the list stays open");

    // Over the center of a row: the whole row is tinted as a group target.
    let start = tab_rect(&headless, ids[6]).center();
    let over = tab_rect(&headless, ids[4]);
    headless.press_at(start);
    let during = headless.pointer_to(start, over.center());
    assert!(
        rects_with_fill(&during, made_app::theme::ACCENT_TINT).contains(&over),
        "the row under the pointer is the group target"
    );
    headless.escape_down();
    headless.release_at(over.center());
    headless.render();
    headless.render();

    // Within the list, with a bar across the rows.
    let start = tab_rect(&headless, ids[6]).center();
    let to = height_share(tab_rect(&headless, ids[4]), 0.1);
    headless.press_at(start);
    let during = headless.pointer_to(start, to);
    assert!(
        rects_with_fill(&during, made_app::theme::ACCENT)
            .iter()
            .any(|rect| (rect.height() - 2.0).abs() < 0.01 && rect.width() > 80.0),
        "a horizontal insertion bar"
    );
    headless.release_at(to);
    headless.render();
    headless.render();
    assert_eq!(order(&headless), [0, 7, 1, 2, 3, 6, 4, 5]);

    // From the strip into the list.
    let to = height_share(tab_rect(&headless, ids[5]), 0.9);
    headless.drag_to(workspace_tab_id(ids[7]), to);
    headless.render();
    assert_eq!(order(&headless), [0, 1, 2, 3, 6, 4, 5, 7]);
    let (_, listed) = shown_and_listed(&headless);
    assert_eq!(listed.last(), Some(&7), "hidden at the end of the list");

    // Onto the center of a row: grouped, still hidden.
    let to = tab_rect(&headless, ids[5]).center();
    headless.drag_to(workspace_tab_id(ids[7]), to);
    headless.render();
    assert_eq!(slot_members(&headless.model)[6], [ids[5], ids[7]]);
    assert_eq!(shown_and_listed(&headless).1.last(), Some(&6));

    // Escape cancels the drag and keeps the list open.
    let before = slot_members(&headless.model);
    let start = tab_rect(&headless, ids[4]).center();
    let to = at_share(tab_rect(&headless, ids[0]), 0.9);
    headless.press_at(start);
    headless.pointer_to(start, to);
    headless.escape_down();
    headless.release_at(to);
    headless.render();
    assert_eq!(slot_members(&headless.model), before);
    assert!(!shown_and_listed(&headless).1.is_empty());
}

/// Spec `A group too wide for its icons lists the members without one`.
#[cfg(unix)]
#[test]
fn tab_groups_members_without_an_icon_are_rows_of_the_overflow_list() {
    if isolated("tab_groups_members_without_an_icon_are_rows_of_the_overflow_list") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(720.0, 480.0, 9);
    group_all(&mut headless.model, &ids);
    headless.width = 420.0;
    headless.render();
    headless.render();
    let missing: Vec<WorkspaceId> = ids[1..]
        .iter()
        .copied()
        .filter(|id| {
            headless
                .ctx
                .read_response(group_member_icon_id(*id))
                .is_none()
        })
        .collect();
    assert!(!missing.is_empty());
    headless.click(top_action_id("workspace-overflow"));
    headless.render();
    headless.render();
    for id in &ids {
        assert_eq!(
            headless.ctx.read_response(workspace_tab_id(*id)).is_some(),
            missing.contains(id),
            "only the members without an icon have a row"
        );
    }
    headless.click(workspace_tab_id(missing[0]));
    headless.render();
    assert_eq!(headless.model.active_workspace_id(), Some(missing[0]));
    assert_eq!(group_focus(&headless.model, 0), missing[0]);
}

/// Spec `New tabs open ungrouped and groups are not persisted`.
#[cfg(unix)]
#[test]
fn tab_groups_new_tabs_open_ungrouped_and_groups_are_not_persisted() {
    if isolated("tab_groups_new_tabs_open_ungrouped_and_groups_are_not_persisted") {
        return;
    }
    let (temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 2);
    group_all(&mut headless.model, &ids);
    let root = fixture_workspace(temp.path(), "fresh", "main.rs");
    let fresh = open_workspace(&mut headless.model, &root);
    assert_eq!(slot_members(&headless.model), [ids.to_vec(), vec![fresh]]);
    assert!(matches!(headless.model.tab_slots()[1], Slot::Single(_)));
    assert_eq!(headless.model.active_workspace_id(), Some(fresh));
    // A restart is a new model over the same workspaces: all plain, in order.
    let mut restarted =
        AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    for index in 0..2 {
        open_workspace(&mut restarted, &temp.path().join(format!("tab-{index}")));
    }
    assert!(restarted
        .tab_slots()
        .iter()
        .all(|slot| matches!(slot, Slot::Single(_))));
    restarted.shutdown();
}

/// A drag is cancelled when the dragged or the target workspace closes
/// mid-drag: no feedback remains and the release applies nothing.
#[cfg(unix)]
#[test]
fn tab_groups_a_drag_is_cancelled_when_its_source_or_target_closes() {
    if isolated("tab_groups_a_drag_is_cancelled_when_its_source_or_target_closes") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 4);
    let [a, b, c, d] = [ids[0], ids[1], ids[2], ids[3]];
    assert!(headless.model.switch_workspace(d));
    headless.render();
    headless.render();

    // The target closes while A is dragged over its center.
    let start = tab_rect(&headless, a).center();
    let over = tab_rect(&headless, c).center();
    headless.press_at(start);
    let during = headless.pointer_to(start, over);
    // The target tab's own fill: the preview's patch beside the icons is a
    // fainter or smaller tint and does not count.
    let target_fill = tab_rect(&headless, c);
    assert_eq!(
        group_tints(&during)
            .iter()
            .filter(|tint| **tint == target_fill)
            .count(),
        1,
        "the drag is live"
    );
    assert!(headless.model.close_workspace(c));
    let after_close = headless.render_events(vec![egui::Event::PointerMoved(over)]);
    assert!(group_tints(&after_close).is_empty() && insertion_bars(&after_close).is_empty());
    let moved = headless.pointer_to(over, tab_rect(&headless, d).center());
    assert!(group_tints(&moved).is_empty() && insertion_bars(&moved).is_empty());
    headless.release_at(tab_rect(&headless, d).center());
    headless.render();
    assert_eq!(slot_members(&headless.model), [[a], [b], [d]]);
    assert_eq!(headless.model.active_workspace_id(), Some(d));

    // The dragged workspace closes: nothing is applied and nothing panics.
    headless.render();
    let start = tab_rect(&headless, a).center();
    let over = at_share(tab_rect(&headless, d), 0.9);
    headless.press_at(start);
    let during = headless.pointer_to(start, over);
    assert_eq!(insertion_bars(&during).len(), 1, "the drag is live");
    assert!(headless.model.close_workspace(a));
    let after_close = headless.render_events(vec![egui::Event::PointerMoved(over)]);
    assert!(insertion_bars(&after_close).is_empty());
    headless.release_at(over);
    headless.render();
    assert_eq!(slot_members(&headless.model), [[b], [d]]);
    assert_eq!(headless.model.active_workspace_id(), Some(d));
    // A new press-and-drag works afterwards.
    headless.render();
    headless.drag_to(workspace_tab_id(b), at_share(tab_rect(&headless, d), 0.9));
    assert_eq!(slot_members(&headless.model), [[d], [b]]);
}

/// Delete or Backspace on a group tab closes only its focused member; the
/// presentation seam lists the strip in order with each tab's group.
#[cfg(unix)]
#[test]
fn tab_groups_delete_on_a_group_tab_closes_only_its_focused_member() {
    if isolated("tab_groups_delete_on_a_group_tab_closes_only_its_focused_member") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 4);
    let [a, b, c, d] = [ids[0], ids[1], ids[2], ids[3]];
    group_all(&mut headless.model, &[b, c]);
    headless.render();
    headless.render();
    assert_eq!(
        slot_members(&headless.model),
        [vec![a], vec![b, c], vec![d]]
    );
    let summaries = made_app::ui::workspace_tab_summaries(&headless.model);
    assert_eq!(
        summaries.iter().map(|tab| tab.id).collect::<Vec<_>>(),
        [a, b, c, d],
        "strip order, group members consecutively"
    );
    assert_eq!(
        summaries
            .iter()
            .map(|tab| (tab.group.is_some(), tab.focused))
            .collect::<Vec<_>>(),
        [(false, false), (true, true), (true, false), (false, false)]
    );
    let group = tab_slot_id(&headless.model.tab_slots()[1]);
    headless.focus(group);
    headless.press_key(egui::Key::Delete);
    headless.render();
    assert!(headless.model.workspace(b).is_none());
    assert!(headless.model.workspace(c).is_some());
    assert_eq!(slot_members(&headless.model), [[a], [c], [d]]);
}

// ── Integrated title bar (`title_bar_*`) ────────────────────────────────────

use made_app::window_chrome::{band_handle_id, caption_button_id, CaptionAction, WindowRequest};
use made_platform::PlatformFamily;

/// Every family's chrome is exercised on any host: the model takes the family
/// as a parameter, so Windows and Linux paths run on this macOS machine too.
const CHROME_FAMILIES: [PlatformFamily; 3] = [
    PlatformFamily::MacOs,
    PlatformFamily::Windows,
    PlatformFamily::Linux,
];
const CHROME_SIZES: [(f32, f32); 2] = [(1280.0, 800.0), (720.0, 480.0)];

/// `count` workspaces with their explorers ready, the last selected, drawn
/// with `family`'s chrome. No shell is awaited, so this runs on every CI OS.
fn chrome_workspaces(
    family: PlatformFamily,
    size: (f32, f32),
    count: usize,
) -> (tempfile::TempDir, Headless, Vec<WorkspaceId>) {
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    model.set_chrome_family(family);
    let mut ids = Vec::new();
    for index in 0..count {
        let root = fixture_workspace(temp.path(), &format!("chrome-{index}"), "main.rs");
        ids.push(open_workspace(&mut model, &root));
    }
    let mut headless = Headless::new(model, size.0, size.1);
    for id in &ids {
        wait_explorer_ready(&mut headless, *id);
    }
    headless.render();
    headless.render();
    (temp, headless, ids)
}

fn chrome_picker(family: PlatformFamily, size: (f32, f32)) -> Headless {
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    model.set_chrome_family(family);
    let mut headless = Headless::new(model, size.0, size.1);
    headless.render();
    headless.render();
    assert!(headless.model.is_picker());
    headless
}

fn band_of(headless: &Headless) -> egui::Rect {
    headless.model.chrome_layout(&headless.ctx).band()
}

fn started_window_drag(commands: &[egui::ViewportCommand]) -> bool {
    commands.contains(&egui::ViewportCommand::StartDrag)
}

fn began_resize(commands: &[egui::ViewportCommand]) -> Vec<egui::viewport::ResizeDirection> {
    commands
        .iter()
        .filter_map(|command| match command {
            egui::ViewportCommand::BeginResize(direction) => Some(*direction),
            _ => None,
        })
        .collect()
}

/// Press at `from`, move to `to` in steps, release, and return what the
/// window was asked to do meanwhile.
fn press_drag_release(
    headless: &mut Headless,
    from: egui::Pos2,
    to: egui::Pos2,
) -> Vec<egui::ViewportCommand> {
    headless.take_commands();
    headless.press_at(from);
    headless.pointer_to(from, to);
    headless.release_at(to);
    headless.render();
    headless.take_commands()
}

fn double_click_at(headless: &mut Headless, position: egui::Pos2) -> Vec<egui::ViewportCommand> {
    // Let an earlier press at the same place age out, or egui counts these
    // clicks as the third and fourth of one sequence.
    headless.advance(0.5);
    headless.take_commands();
    headless.render_events(vec![egui::Event::PointerMoved(position)]);
    for pressed in [true, false, true, false] {
        headless.render_events(vec![pointer_button(position, pressed)]);
    }
    headless.render();
    headless.take_commands()
}

/// Empty places of the band: below the strip, left of the tabs on macOS, the
/// flexible space before the wordmark and the gap between the wordmark and the
/// icon group.
fn empty_band_points(headless: &Headless, with_strip: bool) -> Vec<(&'static str, egui::Pos2)> {
    let band = band_of(headless);
    let center = band.center().y;
    let mut points = vec![(
        "below the strip",
        egui::pos2(band.center().x, band.bottom() - 2.5),
    )];
    if headless.model.chrome_layout(&headless.ctx).family() == PlatformFamily::MacOs {
        points.push(("left of the tabs", egui::pos2(30.0, center)));
    }
    if with_strip {
        let plus = headless.response(top_action_id("open-folder")).rect;
        let wordmark = headless.response(made_app::theme::wordmark_id()).rect;
        points.push((
            "between the tabs and the wordmark",
            egui::pos2((plus.right() + wordmark.left()) / 2.0, center),
        ));
        let explorer = headless
            .response(top_workspace_action_id(
                headless.model.active_workspace_id().unwrap(),
                "explorer",
            ))
            .rect;
        points.push((
            "between the wordmark and the icons",
            egui::pos2((wordmark.right() + explorer.left()) / 2.0, center),
        ));
    }
    points
}

/// Spec `Empty band drags and double-click zooms`.
#[test]
fn title_bar_empty_band_drags_and_double_click_zooms() {
    if isolated("title_bar_empty_band_drags_and_double_click_zooms") {
        return;
    }
    for family in CHROME_FAMILIES {
        for size in CHROME_SIZES {
            // The workspace screen with tabs, then the Open workspace screen
            // and a starting state, which have no strip.
            let (_temp, workspace, _) = chrome_workspaces(family, size, 1);
            let picker = chrome_picker(family, size);
            let (_starting_temp, starting) = {
                let temp = tempfile::tempdir().unwrap();
                let mut model =
                    AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
                model.set_chrome_family(family);
                let root = fixture_workspace(temp.path(), "starting", "main.rs");
                model.open_plan(LaunchPlan::open(&root, WorkspaceSource::Picker).unwrap());
                let mut headless = Headless::new(model, size.0, size.1);
                headless.render_ui_only(Vec::new());
                headless.render_ui_only(Vec::new());
                assert!(headless.model.start_pending() && headless.model.workbench().is_none());
                (temp, headless)
            };
            let mut screens = [
                ("workspace", workspace, true),
                ("open workspace", picker, false),
                ("starting", starting, false),
            ];
            for (screen, headless, with_strip) in &mut screens {
                for (place, point) in empty_band_points(headless, *with_strip) {
                    let label = format!("{family:?} {size:?} {screen}: {place}");
                    let commands =
                        press_drag_release(headless, point, point + egui::vec2(24.0, 0.0));
                    assert!(started_window_drag(&commands), "{label}: {commands:?}");
                    assert!(began_resize(&commands).is_empty(), "{label}");

                    let commands = double_click_at(headless, point);
                    if family == PlatformFamily::MacOs {
                        assert_eq!(
                            headless.model.take_window_requests(),
                            [WindowRequest::Zoom],
                            "{label}"
                        );
                        assert!(!commands.contains(&egui::ViewportCommand::Maximized(true)));
                    } else {
                        assert!(
                            commands.contains(&egui::ViewportCommand::Maximized(true)),
                            "{label}: {commands:?}"
                        );
                        assert!(headless.model.take_window_requests().is_empty());
                    }
                }
            }
            // A maximized window restores.
            if family != PlatformFamily::MacOs {
                let (_, mut maximized, _) = chrome_workspaces(family, size, 1);
                maximized.maximized = true;
                maximized.render();
                let point = empty_band_points(&maximized, true)[0].1;
                let commands = double_click_at(&mut maximized, point);
                assert!(
                    commands.contains(&egui::ViewportCommand::Maximized(false)),
                    "{family:?} {size:?}: {commands:?}"
                );
            }
        }
    }
}

/// Spec `The outer ring band resizes instead of moving`.
#[test]
fn title_bar_the_outer_ring_band_resizes_instead_of_moving() {
    if isolated("title_bar_the_outer_ring_band_resizes_instead_of_moving") {
        return;
    }
    for family in [PlatformFamily::Windows, PlatformFamily::Linux] {
        for size in CHROME_SIZES {
            let (_temp, mut headless, _) = chrome_workspaces(family, size, 1);
            let x = size.0 / 2.0;
            // 2px below the top edge: the ring wins over the free band.
            let near = egui::pos2(x, 2.0);
            let commands = press_drag_release(&mut headless, near, near + egui::vec2(0.0, 30.0));
            assert_eq!(
                began_resize(&commands),
                [egui::viewport::ResizeDirection::North],
                "{family:?} {size:?}: {commands:?}"
            );
            assert!(!started_window_drag(&commands), "{family:?} {size:?}");
            // 8px below it the free band moves the window.
            let moved = egui::pos2(x, 8.0);
            let commands = press_drag_release(&mut headless, moved, moved + egui::vec2(24.0, 0.0));
            assert!(started_window_drag(&commands), "{family:?} {size:?}");
            assert!(began_resize(&commands).is_empty(), "{family:?} {size:?}");
        }
    }
}

/// Spec `Tabs and controls never move the window`.
#[test]
fn title_bar_tabs_and_controls_never_move_the_window() {
    if isolated("title_bar_tabs_and_controls_never_move_the_window") {
        return;
    }
    for family in CHROME_FAMILIES {
        for size in CHROME_SIZES {
            let (_temp, mut headless, ids) = chrome_workspaces(family, size, 2);
            let active = headless.model.active_workspace_id().unwrap();
            let mut controls = vec![
                ("tab", workspace_tab_id(ids[0])),
                ("plus", top_action_id("open-folder")),
                ("wordmark", made_app::theme::wordmark_id()),
                ("explorer", top_workspace_action_id(active, "explorer")),
            ];
            if family != PlatformFamily::MacOs {
                controls.extend([
                    ("minimize", caption_button_id(CaptionAction::Minimize)),
                    ("maximize", caption_button_id(CaptionAction::Maximize)),
                    ("close window", caption_button_id(CaptionAction::Close)),
                ]);
            }
            for (name, id) in controls {
                // Dragging away must not close the window or minimize either:
                // only a release over the control would.
                headless.render();
                headless.render();
                let from = headless.response(id).rect.center();
                let commands =
                    press_drag_release(&mut headless, from, from + egui::vec2(-20.0, 0.0));
                assert!(
                    !started_window_drag(&commands) && began_resize(&commands).is_empty(),
                    "{family:?} {size:?}: pressing {name} and moving: {commands:?}"
                );
                headless.model.take_window_requests();
            }
            // × pressed and moved over a neighbor.
            let close = headless
                .response(workspace_tab_close_id(ids[0]))
                .rect
                .center();
            let commands = press_drag_release(&mut headless, close, close + egui::vec2(20.0, 0.0));
            assert!(!started_window_drag(&commands), "{family:?} {size:?} ×");
            // A tab dragged across empty band, released over empty band.
            headless.render();
            let tab = headless.response(workspace_tab_id(ids[0])).rect.center();
            let empty = egui::pos2(size.0 / 2.0, band_of(&headless).bottom() - 2.5);
            let commands = press_drag_release(&mut headless, tab, empty);
            assert!(
                !started_window_drag(&commands),
                "{family:?} {size:?} tab drag"
            );
            // A drag that starts on a control and ends on empty band.
            let plus = headless
                .response(top_action_id("open-folder"))
                .rect
                .center();
            let commands = press_drag_release(&mut headless, plus, empty);
            assert!(
                !started_window_drag(&commands),
                "{family:?} {size:?} plus to band"
            );
            // Tab never lands on a drag handle.
            let handles: Vec<egui::Id> = (0..64).map(band_handle_id).collect();
            for _ in 0..40 {
                headless.press_key(egui::Key::Tab);
                let focused = headless.ctx.memory(|memory| memory.focused());
                assert!(
                    focused.is_none_or(|id| !handles.contains(&id)),
                    "{family:?} {size:?}: focus on a handle"
                );
            }
        }
    }
}

/// Spec `The band is inert in fullscreen`.
#[test]
fn title_bar_the_band_is_inert_in_fullscreen() {
    if isolated("title_bar_the_band_is_inert_in_fullscreen") {
        return;
    }
    for family in CHROME_FAMILIES {
        for size in CHROME_SIZES {
            let (_temp, mut headless, _) = chrome_workspaces(family, size, 1);
            headless.fullscreen = true;
            headless.render();
            headless.render();
            for (place, point) in empty_band_points(&headless, true) {
                let commands =
                    press_drag_release(&mut headless, point, point + egui::vec2(24.0, 0.0));
                assert!(
                    commands.iter().all(|command| !matches!(
                        command,
                        egui::ViewportCommand::StartDrag
                            | egui::ViewportCommand::BeginResize(_)
                            | egui::ViewportCommand::Maximized(_)
                    )),
                    "{family:?} {size:?} {place}: {commands:?}"
                );
                let commands = double_click_at(&mut headless, point);
                assert!(
                    commands.iter().all(|command| !matches!(
                        command,
                        egui::ViewportCommand::StartDrag | egui::ViewportCommand::Maximized(_)
                    )),
                    "{family:?} {size:?} {place}: {commands:?}"
                );
                assert!(headless.model.take_window_requests().is_empty());
            }
            assert!(
                headless
                    .ctx
                    .read_response(caption_button_id(CaptionAction::Close))
                    .is_none(),
                "no caption buttons in fullscreen"
            );
            assert!(headless.ctx.read_response(band_handle_id(0)).is_none());
        }
    }
}

/// Spec `Every screen has the band`.
#[test]
fn title_bar_every_screen_has_the_band() {
    if isolated("title_bar_every_screen_has_the_band") {
        return;
    }
    for family in CHROME_FAMILIES {
        for size in CHROME_SIZES {
            let temp = tempfile::tempdir().unwrap();
            let root = fixture_workspace(temp.path(), "band", "main.rs");
            let missing = temp.path().join("does-not-exist");
            let starting = || {
                let mut model =
                    AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
                model.set_chrome_family(family);
                model.open_plan(LaunchPlan::open(&root, WorkspaceSource::Picker).unwrap());
                let mut headless = Headless::new(model, size.0, size.1);
                headless.render_ui_only(Vec::new());
                headless.render_ui_only(Vec::new());
                headless
            };
            let unavailable = {
                let launch = WorkspaceLaunch::from_arg(Some(missing.as_os_str()));
                let mut model = AppModel::from_launch(launch, AppOptions::new());
                model.set_chrome_family(family);
                let mut headless = Headless::new(model, size.0, size.1);
                headless.render_ui_only(Vec::new());
                headless.render_ui_only(Vec::new());
                headless
            };
            let (_workspace_temp, workspace, _) = chrome_workspaces(family, size, 1);
            let screens = [
                ("workspace", workspace),
                ("starting", starting()),
                ("unavailable root", unavailable),
                ("open workspace", chrome_picker(family, size)),
            ];
            for (screen, mut headless) in screens {
                let label = format!("{family:?} {size:?} {screen}");
                let output = headless.render();
                let band = band_of(&headless);
                assert!(
                    headless.ctx.read_response(band_handle_id(0)).is_some(),
                    "{label}: a drag handle covers the band"
                );
                for action in [
                    CaptionAction::Minimize,
                    CaptionAction::Maximize,
                    CaptionAction::Close,
                ] {
                    assert_eq!(
                        headless
                            .ctx
                            .read_response(caption_button_id(action))
                            .is_some(),
                        family != PlatformFamily::MacOs,
                        "{label}: caption buttons on Windows and Linux only"
                    );
                }
                if screen != "workspace" {
                    // Nothing below the strip enters the band.
                    let in_band = text_in_rect(&output, band);
                    assert!(
                        !in_band.contains("Starting") && !in_band.contains("Open workspace"),
                        "{label}: content overlaps the band: {in_band:?}"
                    );
                }
            }
        }
    }
}

/// Spec `The title-bar band stays above the card`.
#[test]
fn title_bar_stays_above_the_open_workspace_card() {
    if isolated("title_bar_stays_above_the_open_workspace_card") {
        return;
    }
    for family in CHROME_FAMILIES {
        for size in CHROME_SIZES {
            let mut headless = chrome_picker(family, size);
            let output = headless.render();
            let band = band_of(&headless);
            let card = largest_rect(&output, made_app::theme::BG_CARD_GLASS).expect("card");
            assert!(
                card.top() >= band.bottom() - 0.01,
                "{family:?} {size:?}: card {card:?} enters the band {band:?}"
            );
            assert!(text_in_rect(&output, band).trim().is_empty());
            // Dragging the band moves the window; the card's Close X returns
            // to the workspace without closing the window.
            let point = empty_band_points(&headless, false)[0].1;
            let commands = press_drag_release(&mut headless, point, point + egui::vec2(24.0, 0.0));
            assert!(started_window_drag(&commands), "{family:?} {size:?}");
            let commands = {
                headless.take_commands();
                headless.click(picker_control_id("close"));
                headless.take_commands()
            };
            assert!(
                !commands.contains(&egui::ViewportCommand::Close),
                "{family:?} {size:?}: the card's Close X never closes the window"
            );
            if family != PlatformFamily::MacOs {
                let mut headless = chrome_picker(family, size);
                headless.take_commands();
                headless.click(caption_button_id(CaptionAction::Close));
                assert!(headless
                    .take_commands()
                    .contains(&egui::ViewportCommand::Close));
            }
        }
    }
}

/// Spec `Compact layout keeps the launch bar visible`, `Many hosts scroll
/// instead of wrapping` and `Target row left-aligned and buttons centered`
/// with the card below the band: the folder tree keeps four rows at 720×480.
#[test]
fn title_bar_compact_open_workspace_keeps_four_folder_rows_and_the_launch_bar() {
    if isolated("title_bar_compact_open_workspace_keeps_four_folder_rows_and_the_launch_bar") {
        return;
    }
    for family in CHROME_FAMILIES {
        let mut headless = chrome_picker(family, (720.0, 480.0));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 480.0));
        let tree = headless.response(picker_list_id()).rect;
        assert!(tree.height() >= 4.0 * 24.0, "four folder rows: {tree:?}");
        let terminal = headless.response(launch_item("terminal")).rect;
        assert!(screen.contains_rect(terminal), "the launch bar is visible");
        assert!(tree.top() >= band_of(&headless).bottom());
        headless.render();
    }
}

/// Whether any drawn line (an app-drawn glyph stroke) has `color`.
fn has_path_stroke_color(output: &egui::FullOutput, color: egui::Color32) -> bool {
    fn visit(shape: &egui::Shape, color: egui::Color32) -> bool {
        match shape {
            egui::Shape::Path(path) => {
                matches!(&path.stroke.color, egui::epaint::ColorMode::Solid(solid) if *solid == color)
            }
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| visit(shape, color)),
            _ => false,
        }
    }
    output
        .shapes
        .iter()
        .any(|clipped| visit(&clipped.shape, color))
}

const CAPTION_ACTIONS: [CaptionAction; 3] = [
    CaptionAction::Minimize,
    CaptionAction::Maximize,
    CaptionAction::Close,
];

/// Specs `The caption buttons are present and ordered`, `Floating header
/// controls`, `Header placement and order`, `MADE wordmark identity` and
/// `Quiet shell workspace`: the header of each family at both sizes.
#[test]
fn title_bar_header_follows_each_family() {
    if isolated("title_bar_header_follows_each_family") {
        return;
    }
    for family in CHROME_FAMILIES {
        for size in CHROME_SIZES {
            let (_temp, headless, ids) = chrome_workspaces(family, size, 2);
            let label = format!("{family:?} {size:?}");
            let layout = made_app::theme::Layout::for_window(size.0, size.1);
            let chrome = headless.model.chrome_layout(&headless.ctx);
            let band = chrome.band();
            let active = *ids.last().unwrap();
            let first_tab = headless.response(workspace_tab_id(ids[0])).rect;
            let plus = headless.response(top_action_id("open-folder")).rect;
            let wordmark = headless.response(made_app::theme::wordmark_id()).rect;
            let explorer = headless
                .response(top_workspace_action_id(active, "explorer"))
                .rect;
            // Tabs start at the gutter, or past the traffic lights.
            let start = if family == PlatformFamily::MacOs {
                74.0
            } else {
                4.0
            };
            assert!(
                (first_tab.left() - start).abs() < 0.75,
                "{label}: {first_tab:?}"
            );
            // The strip is centered in the band: 6/5 above and below, and the
            // macOS traffic lights share that center line (19, 17 compact).
            assert!(
                (first_tab.top() - layout.header_top()).abs() < 0.5,
                "{label}"
            );
            assert!(
                (first_tab.center().y - band.center().y).abs() < 0.5,
                "{label}"
            );
            assert_eq!(band.center().y, if layout.compact { 17.0 } else { 19.0 });
            // The wordmark sits one wordmark gap before the first icon; Plus
            // precedes it.
            assert!(
                (explorer.left()
                    - wordmark.right()
                    - made_app::theme::wordmark_gap(layout.compact))
                .abs()
                    < 0.75,
                "{label}: wordmark {wordmark:?} explorer {explorer:?}"
            );
            assert!(plus.right() <= wordmark.left());
            assert!(wordmark.width() >= 24.0 && wordmark.height() >= 24.0);
            let buttons: Vec<egui::Rect> = CAPTION_ACTIONS
                .iter()
                .filter_map(|action| headless.ctx.read_response(caption_button_id(*action)))
                .map(|response| response.rect)
                .collect();
            if family == PlatformFamily::MacOs {
                // No caption buttons; the icon group ends at the card edge.
                assert!(buttons.is_empty(), "{label}");
                assert!(
                    (explorer.right() - (size.0 - layout.gutter)).abs() < 0.75,
                    "{label}"
                );
                continue;
            }
            // Minimize, Maximize and Close are adjacent, band high, 46px
            // (40px compact) wide; Close ends at the window edge. Their
            // interactive rectangles leave the 4px ring band at the top and
            // right, which the painted fill still covers.
            assert_eq!(buttons.len(), 3, "{label}");
            let width = if layout.compact { 40.0 } else { 46.0 };
            for (index, rect) in buttons.iter().enumerate() {
                let paint = chrome.caption_buttons()[index].paint;
                assert_eq!(paint.width(), width, "{label}");
                assert_eq!(paint.height(), band.height(), "{label}");
                assert_eq!(paint.top(), 0.0, "{label}: flush to the top");
                assert_eq!(
                    rect.top(),
                    4.0,
                    "{label}: the ring band is not the button's"
                );
                assert_eq!(rect.bottom(), paint.bottom(), "{label}");
            }
            assert_eq!(chrome.caption_buttons()[2].paint.right(), size.0, "{label}");
            for pair in chrome.caption_buttons().windows(2) {
                assert_eq!(
                    pair[0].paint.right(),
                    pair[1].paint.left(),
                    "{label}: no gaps"
                );
            }
            // The icon group ends 12px (8px compact) before Minimize.
            let gap = if layout.compact { 8.0 } else { 12.0 };
            assert!(
                (chrome.caption_buttons()[0].paint.left() - explorer.right() - gap).abs() < 0.75,
                "{label}: explorer {explorer:?}"
            );
            // Tabs and the wordmark never overlap them.
            for control in [first_tab, plus, wordmark, explorer] {
                assert!(
                    buttons.iter().all(|button| !control.intersects(*button)),
                    "{label}: {control:?} overlaps a caption button"
                );
            }
        }
    }
}

/// Specs `The caption buttons have names, focus and keyboard access` and
/// `Icon-only header controls`: names, tooltips, a visible ring and Tab order
/// after the Explorer toggle.
#[test]
fn title_bar_caption_buttons_have_names_focus_and_keyboard_access() {
    if isolated("title_bar_caption_buttons_have_names_focus_and_keyboard_access") {
        return;
    }
    for family in [PlatformFamily::Windows, PlatformFamily::Linux] {
        for size in CHROME_SIZES {
            let (_temp, mut headless, ids) = chrome_workspaces(family, size, 1);
            let label = format!("{family:?} {size:?}");
            headless.ctx.enable_accesskit();
            headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
                style.interaction.tooltip_delay = 0.0
            });
            let output = headless.render();
            for (action, name) in [
                (CaptionAction::Minimize, "Minimize"),
                (CaptionAction::Maximize, "Maximize"),
                (CaptionAction::Close, "Close window"),
            ] {
                let (role, accessible, _) = accesskit_row_state(&output, caption_button_id(action));
                assert_eq!(role, egui::Role::Button, "{label}");
                assert_eq!(accessible.as_deref(), Some(name), "{label}");
                let hovered = headless.hover_until_text(caption_button_id(action), name);
                assert!(
                    output_text(&hovered).contains(name),
                    "{label}: tooltip {name}"
                );
            }
            // A maximized window offers Restore under the same button.
            headless.maximized = true;
            let output = headless.render();
            let (_, accessible, _) =
                accesskit_row_state(&output, caption_button_id(CaptionAction::Maximize));
            assert_eq!(accessible.as_deref(), Some("Restore"), "{label}");
            headless.maximized = false;
            headless.render();

            // Tab order: the Explorer toggle, then the three buttons.
            let explorer = top_workspace_action_id(ids[0], "explorer");
            let mut order = vec![explorer];
            headless.focus(explorer);
            for _ in 0..12 {
                headless.press_key(egui::Key::Tab);
                if let Some(focused) = headless.ctx.memory(|memory| memory.focused()) {
                    if order.last() != Some(&focused) {
                        order.push(focused);
                    }
                }
            }
            let position = |id| order.iter().position(|focused| *focused == id);
            let explorer_at = position(explorer).expect("the Explorer toggle is a Tab stop");
            let buttons: Vec<usize> = CAPTION_ACTIONS
                .iter()
                .map(|action| {
                    position(caption_button_id(*action))
                        .unwrap_or_else(|| panic!("{label}: {action:?} is a Tab stop"))
                })
                .collect();
            assert!(
                buttons[0] > explorer_at && buttons[0] < buttons[1] && buttons[1] < buttons[2],
                "{label}: order {order:?}"
            );

            // Enter and Space activate, with a focus ring while focused.
            for (action, key, expected) in [
                (
                    CaptionAction::Minimize,
                    egui::Key::Enter,
                    egui::ViewportCommand::Minimized(true),
                ),
                (
                    CaptionAction::Maximize,
                    egui::Key::Space,
                    egui::ViewportCommand::Maximized(true),
                ),
                (
                    CaptionAction::Close,
                    egui::Key::Enter,
                    egui::ViewportCommand::Close,
                ),
            ] {
                headless.focus(caption_button_id(action));
                let focused = headless.render();
                assert!(
                    has_stroke_color(&focused, made_app::theme::FOCUS),
                    "{label}: focus ring"
                );
                headless.take_commands();
                headless.press_key(key);
                let commands = headless.take_commands();
                assert!(
                    commands.contains(&expected),
                    "{label}: {action:?} {commands:?}"
                );
            }
        }
    }
}

/// Specs `The caption buttons act` and `The caption buttons are flush to the
/// corner and show hover fills`.
#[test]
fn title_bar_caption_buttons_act_and_show_hover_fills() {
    if isolated("title_bar_caption_buttons_act_and_show_hover_fills") {
        return;
    }
    for family in [PlatformFamily::Windows, PlatformFamily::Linux] {
        for size in CHROME_SIZES {
            let (_temp, mut headless, _) = chrome_workspaces(family, size, 1);
            let label = format!("{family:?} {size:?}");
            let chrome = headless.model.chrome_layout(&headless.ctx);
            let buttons = chrome.caption_buttons();
            let workspaces = headless.model.workspace_count();
            for (action, expected) in [
                (
                    CaptionAction::Minimize,
                    egui::ViewportCommand::Minimized(true),
                ),
                (
                    CaptionAction::Maximize,
                    egui::ViewportCommand::Maximized(true),
                ),
                (CaptionAction::Close, egui::ViewportCommand::Close),
            ] {
                headless.take_commands();
                headless.click(caption_button_id(action));
                let commands = headless.take_commands();
                assert!(
                    commands.contains(&expected),
                    "{label}: {action:?} {commands:?}"
                );
            }
            assert_eq!(
                headless.model.workspace_count(),
                workspaces,
                "{label}: no workspace acts"
            );
            // A maximized window restores and its corner pixel acts on Close.
            headless.maximized = true;
            headless.render();
            headless.render();
            headless.take_commands();
            headless.click(caption_button_id(CaptionAction::Maximize));
            assert!(headless
                .take_commands()
                .contains(&egui::ViewportCommand::Maximized(false)));
            let corner = egui::pos2(size.0 - 0.5, 0.5);
            headless.press_at(corner);
            headless.release_at(corner);
            let commands = headless.take_commands();
            assert!(
                commands.contains(&egui::ViewportCommand::Close),
                "{label}: {commands:?}"
            );
            assert!(
                began_resize(&commands).is_empty(),
                "{label}: no ring when maximized"
            );
            headless.maximized = false;
            headless.render();
            headless.render();

            // At rest no fill is painted over the buttons.
            let fills = |output: &egui::FullOutput, color| {
                rects_with_fill(output, color)
                    .into_iter()
                    .filter(|rect| buttons.iter().any(|button| button.paint == *rect))
                    .count()
            };
            let rest = headless.render();
            assert_eq!(fills(&rest, made_app::theme::BG_HOVER), 0, "{label}");
            assert_eq!(fills(&rest, made_app::theme::ERROR), 0, "{label}");
            // Hover 6px below the top over Minimize: BG_HOVER over the whole
            // rectangle, flush to the top edge.
            let minimize = buttons[0];
            let at = egui::pos2(minimize.paint.center().x, 6.0);
            headless.render_events(vec![egui::Event::PointerMoved(at)]);
            let hovered = headless.render_events(vec![egui::Event::PointerMoved(at)]);
            assert_eq!(fills(&hovered, made_app::theme::BG_HOVER), 1, "{label}");
            // Close window: ERROR fill with a BG_CLEAR_SOLID glyph.
            let close = buttons[2];
            let at = egui::pos2(close.paint.center().x, 6.0);
            headless.render_events(vec![egui::Event::PointerMoved(at)]);
            let hovered = headless.render_events(vec![egui::Event::PointerMoved(at)]);
            assert_eq!(fills(&hovered, made_app::theme::ERROR), 1, "{label}");
            assert!(
                has_path_stroke_color(&hovered, made_app::theme::BG_CLEAR_SOLID),
                "{label}: a readable glyph"
            );
            headless.take_commands();
            headless.press_at(at);
            headless.release_at(at);
            assert!(headless
                .take_commands()
                .contains(&egui::ViewportCommand::Close));
            // 2px inside the top-right corner: the resize cursor, the
            // north-east resize on press, and no button acts.
            let corner = egui::pos2(size.0 - 2.0, 2.0);
            headless.render_events(vec![egui::Event::PointerMoved(corner)]);
            let hovered = headless.render_events(vec![egui::Event::PointerMoved(corner)]);
            assert_eq!(
                hovered.platform_output.cursor_icon,
                egui::CursorIcon::ResizeNorthEast,
                "{label}"
            );
            headless.take_commands();
            headless.press_at(corner);
            headless.release_at(corner);
            let commands = headless.take_commands();
            assert_eq!(
                began_resize(&commands),
                [egui::viewport::ResizeDirection::NorthEast],
                "{label}"
            );
            assert!(!commands.contains(&egui::ViewportCommand::Close), "{label}");
        }
    }
}

/// Spec `Resizing works from every edge` (egui half): each ring rectangle
/// shows its cursor and starts its resize, and the ring is off while maximized.
#[test]
fn title_bar_resize_ring_starts_every_resize_and_is_off_when_maximized() {
    if isolated("title_bar_resize_ring_starts_every_resize_and_is_off_when_maximized") {
        return;
    }
    use egui::viewport::ResizeDirection as Direction;
    for family in [PlatformFamily::Windows, PlatformFamily::Linux] {
        let size = (1280.0, 800.0);
        let (_temp, mut headless, _) = chrome_workspaces(family, size, 1);
        let (w, h) = size;
        for (point, direction, cursor) in [
            (
                egui::pos2(2.0, 400.0),
                Direction::West,
                egui::CursorIcon::ResizeWest,
            ),
            (
                egui::pos2(w - 2.0, 400.0),
                Direction::East,
                egui::CursorIcon::ResizeEast,
            ),
            (
                egui::pos2(640.0, h - 2.0),
                Direction::South,
                egui::CursorIcon::ResizeSouth,
            ),
            (
                egui::pos2(640.0, 2.0),
                Direction::North,
                egui::CursorIcon::ResizeNorth,
            ),
            (
                egui::pos2(2.0, 2.0),
                Direction::NorthWest,
                egui::CursorIcon::ResizeNorthWest,
            ),
            (
                egui::pos2(2.0, h - 2.0),
                Direction::SouthWest,
                egui::CursorIcon::ResizeSouthWest,
            ),
            (
                egui::pos2(w - 2.0, h - 2.0),
                Direction::SouthEast,
                egui::CursorIcon::ResizeSouthEast,
            ),
            (
                egui::pos2(w - 2.0, 2.0),
                Direction::NorthEast,
                egui::CursorIcon::ResizeNorthEast,
            ),
            (
                egui::pos2(w - 2.0, 20.0),
                Direction::East,
                egui::CursorIcon::ResizeEast,
            ),
        ] {
            headless.render();
            headless.render();
            headless.render_events(vec![egui::Event::PointerMoved(point)]);
            let hovered = headless.render_events(vec![egui::Event::PointerMoved(point)]);
            assert_eq!(
                hovered.platform_output.cursor_icon, cursor,
                "{family:?} {point:?}"
            );
            headless.take_commands();
            headless.press_at(point);
            headless.release_at(point);
            assert_eq!(
                began_resize(&headless.take_commands()),
                [direction],
                "{family:?} {point:?}"
            );
        }
        headless.maximized = true;
        headless.render();
        headless.render();
        for point in [
            egui::pos2(2.0, 400.0),
            egui::pos2(640.0, h - 2.0),
            egui::pos2(2.0, h - 2.0),
        ] {
            headless.take_commands();
            headless.press_at(point);
            headless.release_at(point);
            assert!(
                began_resize(&headless.take_commands()).is_empty(),
                "{family:?} {point:?}: no ring while maximized"
            );
        }
    }
}

/// Spec `Shadow, corners and snapping survive` (Linux outline half): a 1px
/// `BORDER` outline while floating, none when maximized.
#[test]
fn title_bar_linux_paints_the_outline_only_while_floating() {
    if isolated("title_bar_linux_paints_the_outline_only_while_floating") {
        return;
    }
    let size = (1280.0, 800.0);
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size.0, size.1));
    let outlined = |output: &egui::FullOutput| {
        rect_shapes(output).iter().any(|shape| {
            shape.rect == window
                && shape.stroke.width == 1.0
                && shape.stroke.color == made_app::theme::BORDER
        })
    };
    for (family, floating_outline) in [
        (PlatformFamily::Linux, true),
        (PlatformFamily::Windows, false),
        (PlatformFamily::MacOs, false),
    ] {
        let (_temp, mut headless, _) = chrome_workspaces(family, size, 1);
        let floating = headless.render();
        assert_eq!(outlined(&floating), floating_outline, "{family:?} floating");
        headless.maximized = true;
        assert!(!outlined(&headless.render()), "{family:?} maximized");
        headless.maximized = false;
        headless.fullscreen = true;
        assert!(!outlined(&headless.render()), "{family:?} fullscreen");
    }
}

/// Spec `The strip clears the buttons and drops the inset in fullscreen`
/// (egui half): every workspace stays reachable at 720×480 in both states.
#[test]
fn title_bar_strip_clears_the_traffic_lights_and_drops_the_inset_in_fullscreen() {
    if isolated("title_bar_strip_clears_the_traffic_lights_and_drops_the_inset_in_fullscreen") {
        return;
    }
    for size in CHROME_SIZES {
        let (_temp, mut headless, ids) = chrome_workspaces(PlatformFamily::MacOs, size, 6);
        for fullscreen in [false, true] {
            headless.fullscreen = fullscreen;
            headless.render();
            headless.render();
            let visible: Vec<egui::Rect> = ids
                .iter()
                .filter_map(|id| headless.ctx.read_response(workspace_tab_id(*id)))
                .map(|response| response.rect)
                .collect();
            let first = visible
                .iter()
                .map(|rect| rect.left())
                .fold(f32::INFINITY, f32::min);
            let expected = if fullscreen { 4.0 } else { 74.0 };
            assert!(
                (first - expected).abs() < 0.75,
                "{size:?} fullscreen={fullscreen}: {first}"
            );
            // The overflow list reaches every workspace when tabs overflow.
            if visible.len() < ids.len() {
                assert!(headless
                    .ctx
                    .read_response(top_action_id("workspace-overflow"))
                    .is_some());
            }
        }
    }
}

/// Losing the window focus cancels a live tab drag: nothing is applied when
/// the release arrives later.
#[test]
fn tab_groups_window_focus_loss_cancels_a_tab_drag() {
    if isolated("tab_groups_window_focus_loss_cancels_a_tab_drag") {
        return;
    }
    let (_temp, mut headless, ids) =
        chrome_workspaces(PlatformFamily::current(), (1280.0, 800.0), 3);
    let [a, b, c] = [ids[0], ids[1], ids[2]];
    let start = tab_rect(&headless, a).center();
    let over = at_share(tab_rect(&headless, c), 0.9);
    headless.press_at(start);
    let during = headless.pointer_to(start, over);
    assert_eq!(insertion_bars(&during).len(), 1, "the drag is live");
    headless.window_focused = false;
    let lost = headless.render_events(vec![egui::Event::PointerMoved(over)]);
    assert!(insertion_bars(&lost).is_empty(), "the drag was cancelled");
    headless.window_focused = true;
    headless.release_at(over);
    headless.render();
    assert_eq!(slot_members(&headless.model), [[a], [b], [c]]);
}

/// Spec `Resizing works from every edge`: the ring is the full 6px, also where
/// a card or a tab sits in its outer 2px (the cards start at the 4px gutter,
/// the compact tabs at y=5).
#[test]
fn title_bar_resize_ring_reaches_five_pixels_over_cards_and_tabs() {
    if isolated("title_bar_resize_ring_reaches_five_pixels_over_cards_and_tabs") {
        return;
    }
    use egui::viewport::ResizeDirection as Direction;
    for family in [PlatformFamily::Windows, PlatformFamily::Linux] {
        for size in CHROME_SIZES {
            let (_temp, mut headless, ids) = chrome_workspaces(family, size, 1);
            let (w, h) = size;
            let tab = headless.response(workspace_tab_id(ids[0])).rect;
            for (point, direction, cursor) in [
                (
                    egui::pos2(5.5, h / 2.0),
                    Direction::West,
                    egui::CursorIcon::ResizeWest,
                ),
                (
                    egui::pos2(w - 5.5, h / 2.0),
                    Direction::East,
                    egui::CursorIcon::ResizeEast,
                ),
                (
                    egui::pos2(w / 2.0, h - 5.5),
                    Direction::South,
                    egui::CursorIcon::ResizeSouth,
                ),
                (
                    egui::pos2(tab.center().x, 5.5),
                    Direction::North,
                    egui::CursorIcon::ResizeNorth,
                ),
            ] {
                headless.render();
                headless.render();
                headless.render_events(vec![egui::Event::PointerMoved(point)]);
                let hovered = headless.render_events(vec![egui::Event::PointerMoved(point)]);
                assert_eq!(
                    hovered.platform_output.cursor_icon, cursor,
                    "{family:?} {size:?} {point:?}"
                );
                headless.take_commands();
                headless.press_at(point);
                headless.release_at(point);
                assert_eq!(
                    began_resize(&headless.take_commands()),
                    [direction],
                    "{family:?} {size:?} {point:?}"
                );
            }
        }
    }
}

// ── Tab feedback: ghost, hover fill, focus-swap motion, group preview ───────

impl Headless {
    /// Render a frame `seconds` after the last one, with `events`.
    fn frame_after(&mut self, seconds: f64, events: Vec<egui::Event>) -> egui::FullOutput {
        let time = self.last_time + seconds;
        self.render_events_at(events, time)
    }
}

/// The repaint delay the root viewport asked for after `output`.
fn repaint_delay(output: &egui::FullOutput) -> std::time::Duration {
    output
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .expect("root viewport")
        .repaint_delay
}

/// The rectangle of the ghost: the opaque selected fill with the clear
/// `BORDER_CONTROL` outline.
fn ghost_rect(output: &egui::FullOutput) -> Option<egui::Rect> {
    rect_shapes(output)
        .into_iter()
        .find(|shape| {
            shape.fill == made_app::theme::BG_TAB_SELECTED
                && shape.stroke.color == made_app::theme::BORDER_CONTROL
        })
        .map(|shape| shape.rect)
}

/// The float shadow of the ghost: a blurred rectangle.
fn ghost_shadow(output: &egui::FullOutput) -> bool {
    rect_shapes(output)
        .iter()
        .any(|shape| shape.blur_width > 0.0 && shape.rect.height() < 80.0)
}

/// The shapes the ghost paints after its own fill, as bounding rectangles
/// relative to the ghost's corner: the tab painters' work, in paint order.
fn ghost_contents(output: &egui::FullOutput) -> Vec<(egui::Vec2, egui::Vec2)> {
    fn flatten<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| flatten(shape, out)),
            egui::Shape::Noop => {}
            shape => out.push(shape),
        }
    }
    let mut shapes = Vec::new();
    for clipped in &output.shapes {
        flatten(&clipped.shape, &mut shapes);
    }
    let ghost = ghost_rect(output).expect("a ghost");
    let start = shapes
        .iter()
        .position(|shape| {
            matches!(shape, egui::Shape::Rect(rect)
                if rect.rect == ghost && rect.fill == made_app::theme::BG_TAB_SELECTED)
        })
        .expect("the ghost fill");
    shapes[start + 1..]
        .iter()
        .map(|shape| {
            let bounds = shape.visual_bounding_rect();
            (bounds.min - ghost.min, bounds.size())
        })
        .collect()
}

/// How many painted shapes lie inside `rect`.
fn shapes_inside(output: &egui::FullOutput, rect: egui::Rect) -> usize {
    fn visit(shape: &egui::Shape, rect: egui::Rect, count: &mut usize) {
        match shape {
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, rect, count);
                }
            }
            egui::Shape::Noop => {}
            shape => {
                if rect.expand(0.5).contains_rect(shape.visual_bounding_rect()) {
                    *count += 1;
                }
            }
        }
    }
    let mut count = 0;
    for clipped in &output.shapes {
        visit(&clipped.shape, rect, &mut count);
    }
    count
}

/// The `ACCENT` 2px outline around the group-drop target.
fn group_outline(output: &egui::FullOutput) -> Vec<egui::Rect> {
    rect_shapes(output)
        .into_iter()
        .filter(|shape| {
            shape.stroke.color == made_app::theme::ACCENT
                && (shape.stroke.width - 2.0).abs() < 0.01
                && shape.fill == egui::Color32::TRANSPARENT
        })
        .map(|shape| shape.rect)
        .collect()
}

/// Spec `A dragged tab floats as a ghost`: it follows the pointer in a top
/// layer, registers nothing, and goes away on drop, cancel and focus loss.
#[cfg(unix)]
#[test]
fn tab_groups_a_ghost_follows_the_pointer_and_is_non_interactive() {
    if isolated("tab_groups_a_ghost_follows_the_pointer_and_is_non_interactive") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 4);
    let [a, b, c, d] = [ids[0], ids[1], ids[2], ids[3]];
    assert!(headless.model.switch_workspace(d));
    headless.render();
    let at_rest = headless.render();
    assert!(ghost_rect(&at_rest).is_none() && !ghost_shadow(&at_rest));
    let a_rect = tab_rect(&headless, a);
    let start = a_rect.center();
    let grab = start - a_rect.min;
    headless.press_at(start);
    let first = headless.pointer_to(start, start + egui::vec2(12.0, 0.0));
    assert!(
        ghost_rect(&first).is_some(),
        "the ghost appears with the drag"
    );
    // The pointer holds it where it grabbed it, lifted a little once settled.
    let mut previous = None;
    // Over the left quarter of each other tab: reorder, never a group target.
    for other in [b, c, d] {
        let pointer = at_share(tab_rect(&headless, other), 0.1);
        headless.pointer_to(pointer - egui::vec2(8.0, 0.0), pointer);
        headless.advance(0.3);
        let output = headless.render_events(vec![egui::Event::PointerMoved(pointer)]);
        let ghost = ghost_rect(&output).expect("a ghost");
        assert!(
            (ghost.size() - a_rect.size()).abs().max_elem() < 0.01,
            "the tab's own size"
        );
        assert!(
            (ghost.min.x - (pointer.x - grab.x)).abs() < 0.6,
            "{ghost:?} at {pointer:?}"
        );
        assert!(
            (ghost.min.y - (pointer.y - grab.y + -3.0)).abs() < 0.6,
            "lifted by 3px"
        );
        assert!(ghost_shadow(&output), "a float shadow");
        if let Some(previous) = previous {
            assert!(ghost.min.x > previous, "it follows the pointer");
        }
        previous = Some(ghost.min.x);
        // Painted by the tab painters: its label, opaque, above the strip.
        assert_eq!(text_alphas(&output, "tab-0", f32::MAX).last(), Some(&255));
        // Non-interactive: no area or widget of the ghost is under the pointer.
        assert!(
            headless
                .ctx
                .layer_id_at(pointer)
                .is_none_or(|layer| layer.order != egui::Order::Tooltip),
            "the ghost takes no hit"
        );
    }
    // Over the terminal card it still follows, and stays inside the window.
    let corner = egui::pos2(1279.0, 799.0);
    headless.pointer_to(egui::pos2(520.0, 30.0), corner);
    let output = headless.render_events(vec![egui::Event::PointerMoved(corner)]);
    let ghost = ghost_rect(&output).expect("a ghost");
    assert!(
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0)).contains_rect(ghost),
        "clamped inside the window: {ghost:?}"
    );
    headless.release_at(corner);
    let after_drop = headless.render();
    assert!(ghost_rect(&after_drop).is_none() && !ghost_shadow(&after_drop));
    assert_eq!(slot_members(&headless.model), [[a], [b], [c], [d]]);

    // Escape removes it.
    headless.render();
    let start = tab_rect(&headless, b).center();
    headless.press_at(start);
    let moving = headless.pointer_to(start, start + egui::vec2(60.0, 0.0));
    assert!(ghost_rect(&moving).is_some());
    let escaped = headless.escape_down();
    assert!(ghost_rect(&escaped).is_none());
    headless.release_at(start);
}

/// The ghost of a member icon is the member's own tab, like an ungrouped tab
/// drag; a whole group's ghost carries its icons.
#[cfg(unix)]
#[test]
fn tab_groups_a_member_icon_ghost_equals_a_plain_tab_ghost() {
    if isolated("tab_groups_a_member_icon_ghost_equals_a_plain_tab_ghost") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 6);
    let [a, b, c, d, e, f] = [ids[0], ids[1], ids[2], ids[3], ids[4], ids[5]];
    group_all(&mut headless.model, &[a, b]);
    group_all(&mut headless.model, &[c, d, e]);
    assert!(headless.model.switch_workspace(f));
    headless.render();
    headless.render();
    let ghost_of = |headless: &mut Headless, id: egui::Id, label: &str| {
        let from = headless.response(id).rect.center();
        headless.press_at(from);
        let to = from + egui::vec2(0.0, 90.0);
        headless.pointer_to(from, to);
        headless.advance(0.3);
        let output = headless.render_events(vec![egui::Event::PointerMoved(to)]);
        let ghost = ghost_rect(&output).expect("a ghost");
        let result = (ghost.size(), ghost_contents(&output));
        assert_eq!(text_alphas(&output, label, f32::MAX).last(), Some(&255));
        headless.release_at(to);
        headless.render();
        result
    };
    // `f` is a plain tab; `b` a member icon; same label length, same tab.
    let plain = ghost_of(&mut headless, workspace_tab_id(f), "tab-5");
    let member = ghost_of(&mut headless, group_member_icon_id(b), "tab-1");
    assert_eq!(plain.0, member.0, "the same size");
    assert_eq!(plain.1.len(), member.1.len(), "the same painted shapes");
    // The label's own width depends on its digits; every other shape matches.
    let labels = plain.1.len() - 1;
    assert!(
        plain
            .1
            .iter()
            .zip(&member.1)
            .enumerate()
            .all(|(index, (left, right))| {
                (left.0 - right.0).abs().max_elem() < 0.6
                    && (index == labels || (left.1 - right.1).abs().max_elem() < 0.6)
            }),
        "at the same places: {:?} vs {:?}",
        plain.1,
        member.1
    );
    // The ghost of the member icon leaves its icon dimmed in place.
    let from = headless.response(group_member_icon_id(b)).rect.center();
    headless.press_at(from);
    let to = from + egui::vec2(0.0, 40.0);
    let during = headless.pointer_to(from, to);
    let dimmed = headless.response(group_member_icon_id(b)).rect;
    assert!(
        shapes_inside(&during, dimmed) > 0,
        "the icon stays painted, dimmed, in place"
    );
    headless.release_at(to);
    headless.render();

    // A whole group's ghost: the focused member's tab and the other icons.
    let group = tab_slot_id(&headless.model.tab_slots()[1]);
    let body = headless.response(group).rect;
    let from = body.center();
    headless.press_at(from);
    let to = from + egui::vec2(0.0, 90.0);
    headless.pointer_to(from, to);
    headless.advance(0.3);
    let output = headless.render_events(vec![egui::Event::PointerMoved(to)]);
    let ghost = ghost_rect(&output).expect("a ghost");
    assert!(
        (ghost.width() - (body.width() + 48.0 + 1.0)).abs() < 0.6,
        "two member icons and the 1px pad follow the focused tab: {ghost:?} vs {body:?}"
    );
    headless.release_at(to);
}

/// The ghost eases in: it starts at the strip and lifts over about 0.12s.
#[cfg(unix)]
#[test]
fn tab_groups_the_ghost_lifts_with_a_short_ease_in() {
    if isolated("tab_groups_the_ghost_lifts_with_a_short_ease_in") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 2);
    headless.render();
    headless.render();
    let start = tab_rect(&headless, ids[0]).center();
    headless.press_at(start);
    let pointer = start + egui::vec2(20.0, 0.0);
    // One frame past the drag threshold starts the drag; the samples that
    // follow are 1/60s apart on the harness clock from there.
    headless.frame_after(1.0 / 60.0, vec![egui::Event::PointerMoved(pointer)]);
    let mut tops = Vec::new();
    for _ in 0..12 {
        let output = headless.frame_after(1.0 / 60.0, vec![egui::Event::PointerMoved(pointer)]);
        tops.push(ghost_rect(&output).expect("a ghost").min.y);
    }
    let first = tops[0];
    let last = *tops.last().unwrap();
    assert!(
        first - last < 3.0 + 0.01 && first > last,
        "it rises: {tops:?}"
    );
    assert!(
        (last - (pointer.y - (start.y - tab_rect(&headless, ids[0]).top()) - 3.0)).abs() < 0.6,
        "ending 3px up: {tops:?}"
    );
    // Ease-in: later frames rise faster than earlier ones.
    assert!(tops[0] - tops[2] < tops[3] - tops[5], "{tops:?}");
    headless.release_at(pointer);
    headless.render();
}

/// Hovering a member icon paints a fill behind it, clear of every tab fill,
/// and never recolors or fades the icon.
#[cfg(unix)]
#[test]
fn tab_groups_a_hovered_member_icon_gets_a_fill_and_keeps_its_color() {
    if isolated("tab_groups_a_hovered_member_icon_gets_a_fill_and_keeps_its_color") {
        return;
    }
    let (_temp, mut headless, [branded, shell, prod]) = mixed_group(1280.0, 800.0);
    headless.ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.tooltip_delay = 10.0
    });
    let luminance = |color: egui::Color32| {
        let channel = |value: u8| {
            let value = f32::from(value) / 255.0;
            if value <= 0.03928 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
    };
    let contrast = |left: egui::Color32, right: egui::Color32| {
        let (a, b) = (luminance(left), luminance(right));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    };
    let icon_marks = |output: &egui::FullOutput, cell: egui::Rect| {
        let mut marks: Vec<String> = path_shapes(output)
            .iter()
            .filter(|path| cell.contains(path_center(path)))
            .map(|path| format!("{:?}", path.stroke.color))
            .collect();
        marks.extend(
            painted_images(output)
                .iter()
                .filter(|image| cell.contains_rect(image.rect))
                .map(|image| format!("{:?}", image.tint)),
        );
        marks.sort();
        marks
    };
    // The selected group (BG_TAB_SELECTED), then the same group idle behind a
    // selected plain tab (BG_CLEAR_SOLID stand-in), each hovered and not.
    for (selected_group, tab_fill) in [
        (true, made_app::theme::BG_TAB_SELECTED),
        (false, made_app::theme::BG_CLEAR_SOLID),
    ] {
        if !selected_group {
            let root = fixture_workspace(_temp.path(), "plain", "main.rs");
            open_workspace(&mut headless.model, &root);
        }
        headless.render();
        headless.render();
        let cell = headless.response(group_member_icon_id(shell)).rect;
        let rest = headless.render_events(vec![egui::Event::PointerMoved(egui::pos2(4.0, 400.0))]);
        let resting = icon_marks(&rest, cell);
        assert!(!resting.is_empty());
        let hovered = headless.hover(group_member_icon_id(shell));
        let fills: Vec<egui::epaint::RectShape> = rect_shapes(&hovered)
            .into_iter()
            .filter(|shape| {
                shape.rect.center() == cell.center()
                    && shape.rect.width() <= 20.0
                    && shape.fill != egui::Color32::TRANSPARENT
            })
            .collect();
        assert_eq!(
            fills.len(),
            1,
            "one rounded fill behind the icon: {fills:?}"
        );
        let fill = fills[0].fill;
        assert!(
            fills[0].corner_radius != egui::CornerRadius::ZERO,
            "rounded"
        );
        assert!(contrast(fill, tab_fill) >= 1.25, "{fill:?} on {tab_fill:?}");
        assert!(
            contrast(fill, made_app::theme::BG_HOVER) > 1.0 && fill != made_app::theme::BG_HOVER
        );
        assert_eq!(
            icon_marks(&hovered, cell),
            resting,
            "the icon keeps its color and opacity"
        );
        // The SSH badge's cutout ring takes the fill beneath it.
        let prod_cell = headless.response(group_member_icon_id(prod)).rect;
        let on_prod = headless.hover(group_member_icon_id(prod));
        let prod_fill = rect_shapes(&on_prod)
            .into_iter()
            .find(|shape| {
                shape.rect.center() == prod_cell.center()
                    && shape.rect.width() <= 20.0
                    && shape.fill != egui::Color32::TRANSPARENT
            })
            .expect("the fill behind the SSH icon")
            .fill;
        assert!(
            cell_badge_discs(&on_prod, prod_cell)
                .iter()
                .any(|disc| disc.fill == prod_fill),
            "the badge cutout matches the hover fill"
        );
        let _ = branded;
    }
}

/// A local shell `S` first, then remote tabs: a group of two (`P1`, `P2`) and
/// a plain one (`P3`). Remote tabs carry an SSH badge, which counts icons.
fn preview_fixture() -> (tempfile::TempDir, Headless, [WorkspaceId; 4]) {
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let root = fixture_workspace(temp.path(), "shell", "main.rs");
    let shell = open_workspace(&mut model, &root);
    let p1 = attach_remote_tab(&mut model, "one", "one.example.org", None, None);
    let p2 = attach_remote_tab(&mut model, "two", "two.example.org", None, None);
    let p3 = attach_remote_tab(&mut model, "three", "three.example.org", None, None);
    group_all(&mut model, &[p1, p2]);
    assert!(model.switch_workspace(p3));
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.render();
    headless.render();
    (temp, headless, [shell, p1, p2, p3])
}

/// SSH badge discs painted inside `rect`.
fn badges_inside(output: &egui::FullOutput, rect: egui::Rect) -> usize {
    circle_shapes(output)
        .iter()
        .filter(|circle| {
            (circle.radius - made_app::theme::SSH_TAB_BADGE_RADIUS).abs() < 0.01
                && rect.contains(circle.center)
        })
        .count()
}

/// Spec `Dropping on the body groups`: over a tab's center the target shows
/// the tint, an `ACCENT` outline and a preview of the result; the ghost moves
/// out of the way; outer zones show the insertion bar instead.
#[cfg(unix)]
#[test]
fn tab_groups_the_group_target_previews_the_result_in_the_central_zone_only() {
    if isolated("tab_groups_the_group_target_previews_the_result_in_the_central_zone_only") {
        return;
    }
    let (_temp, mut headless, [shell, _p1, _p2, p3]) = preview_fixture();
    let target = tab_rect(&headless, shell);
    // A plain tab dragged by its body; a whole group by its body; a member by
    // its icon.
    for (source, members) in [
        (workspace_tab_id(p3), 1usize),
        (tab_slot_id(&headless.model.tab_slots()[1]), 2usize),
        (
            tab_member_icon_id(headless.model.tab_slots()[1].members()[1]),
            1usize,
        ),
    ] {
        headless.render();
        let from = headless.response(source).rect.center();
        headless.press_at(from);
        // The center of the target: tint, outline, preview; no insertion bar.
        // The pointer comes from outside the strip, so the preview starts on
        // the frame it enters the center and `early` is its first frame.
        let center = at_share(target, 0.5);
        headless.pointer_to(from, egui::pos2(500.0, 400.0));
        let early = headless.frame_after(1.0 / 60.0, vec![egui::Event::PointerMoved(center)]);
        let patch_alpha = |output: &egui::FullOutput| {
            rect_shapes(output)
                .into_iter()
                .filter(|shape| {
                    shape.rect.right() == target.right()
                        && shape.rect.width() < target.width() - 20.0
                        && shape.fill.r() == made_app::theme::ACCENT_TINT.r()
                        && shape.fill.g() == made_app::theme::ACCENT_TINT.g()
                })
                .map(|shape| shape.fill.a())
                .next()
        };
        let settled = headless.frame_after(0.3, vec![egui::Event::PointerMoved(center)]);
        let tints = group_tints(&settled);
        assert_eq!(tints.first(), Some(&target), "the tint fills the target");
        assert!(
            tints.iter().all(|tint| target.contains_rect(*tint)),
            "only the preview's patch beside it: {tints:?}"
        );
        assert_eq!(
            group_outline(&settled),
            [target],
            "an ACCENT inside outline"
        );
        assert!(insertion_bars(&settled).is_empty(), "never with a bar");
        assert_eq!(
            badges_inside(&settled, target),
            members,
            "the preview shows the icon of every member that would join"
        );
        assert_eq!(patch_alpha(&settled), Some(255), "faded in");
        assert!(
            patch_alpha(&early).is_none_or(|alpha| alpha < 255),
            "it fades in"
        );
        let ghost = ghost_rect(&settled).expect("the ghost");
        assert!(
            ghost.top() >= target.bottom(),
            "the ghost does not cover the target: {ghost:?} vs {target:?}"
        );
        assert!(
            (tab_rect(&headless, shell).width() - target.width()).abs() < 0.01,
            "no width change"
        );

        // The outer zones reorder: the bar, none of the above.
        let edge = at_share(target, 0.9);
        headless.pointer_to(center, edge);
        let reorder = headless.frame_after(0.3, vec![egui::Event::PointerMoved(edge)]);
        assert_eq!(insertion_bars(&reorder).len(), 1);
        assert!(group_tints(&reorder).is_empty() && group_outline(&reorder).is_empty());
        assert!(patch_alpha(&reorder).is_none(), "no preview patch");
        assert!(ghost_rect(&reorder).is_some_and(|ghost| ghost.top() < target.bottom()));

        // Back to the center, then out of the strip: the preview vanishes.
        headless.pointer_to(edge, center);
        let again = headless.frame_after(0.3, vec![egui::Event::PointerMoved(center)]);
        assert_eq!(badges_inside(&again, target), members);
        let away = egui::pos2(500.0, 400.0);
        headless.pointer_to(center, away);
        let left = headless.frame_after(0.3, vec![egui::Event::PointerMoved(away)]);
        assert!(group_outline(&left).is_empty() && badges_inside(&left, target) == 0);

        // Cancel by Escape and drop on the center are covered below; here the
        // release outside the strip applies nothing.
        headless.release_at(away);
        headless.render();
        assert_eq!(headless.model.tab_slots().len(), 3, "nothing changed");
    }

    // Escape removes the preview.
    headless.render();
    let from = headless.response(workspace_tab_id(p3)).rect.center();
    headless.press_at(from);
    let center = at_share(target, 0.5);
    headless.pointer_to(from, center);
    let shown = headless.frame_after(0.3, vec![egui::Event::PointerMoved(center)]);
    assert_eq!(badges_inside(&shown, target), 1);
    let escaped = headless.escape_down();
    assert!(group_outline(&escaped).is_empty() && badges_inside(&escaped, target) == 0);
    headless.release_at(center);
    headless.render();

    // The drop groups and the preview is gone.
    headless.render();
    let from = headless.response(workspace_tab_id(p3)).rect.center();
    headless.press_at(from);
    headless.pointer_to(from, center);
    headless.frame_after(0.3, vec![egui::Event::PointerMoved(center)]);
    headless.release_at(center);
    let dropped = headless.render();
    assert!(group_outline(&dropped).is_empty() && ghost_rect(&dropped).is_none());
    assert_eq!(headless.model.tab_slots().len(), 2);
}

/// No preview where releasing does nothing: over its own slot, and over its
/// own group's center for a member icon.
#[cfg(unix)]
#[test]
fn tab_groups_no_group_preview_over_an_invalid_target() {
    if isolated("tab_groups_no_group_preview_over_an_invalid_target") {
        return;
    }
    let (_temp, mut headless, [_shell, _p1, p2, _p3]) = preview_fixture();
    let group = tab_slot_id(&headless.model.tab_slots()[1]);
    let body = headless.response(group).rect;
    let union = slot_rect(&headless, 1);
    // A tab over its own slot.
    let from = body.center();
    headless.press_at(from);
    let own = headless.pointer_to(from, from + egui::vec2(10.0, 0.0));
    assert!(group_outline(&own).is_empty() && insertion_bars(&own).is_empty());
    assert_eq!(group_tints(&own).len(), 0);
    headless.release_at(from);
    headless.render();
    // A member icon over its own group's center.
    let icon = headless.response(group_member_icon_id(p2)).rect.center();
    headless.press_at(icon);
    let center = union.center();
    headless.pointer_to(icon, center);
    let output = headless.frame_after(0.3, vec![egui::Event::PointerMoved(center)]);
    assert!(group_outline(&output).is_empty());
    assert!(group_tints(&output).is_empty());
    assert!(insertion_bars(&output).is_empty());
    headless.release_at(center);
}

/// A local group (`A` focused, `B`) with a remote member `P` that carries the
/// only SSH badge, so the badge marks `P`'s icon wherever it is.
fn swap_fixture() -> (tempfile::TempDir, Headless, [WorkspaceId; 3]) {
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let a = open_workspace(
        &mut model,
        &fixture_workspace(temp.path(), "tab-0", "main.rs"),
    );
    let b = open_workspace(
        &mut model,
        &fixture_workspace(temp.path(), "tab-1", "main.rs"),
    );
    let p = attach_remote_tab(&mut model, "far", "far.example.org", None, None);
    group_all(&mut model, &[a, b, p]);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.render();
    headless.render();
    (temp, headless, [a, b, p])
}

/// The centers of the SSH badges painted in the header band.
fn header_badges(output: &egui::FullOutput) -> Vec<egui::Pos2> {
    circle_shapes(output)
        .iter()
        .filter(|circle| {
            (circle.radius - made_app::theme::SSH_TAB_BADGE_RADIUS).abs() < 0.01
                && circle.center.y < 40.0
        })
        .map(|circle| circle.center)
        .collect()
}

/// Click the center of `rect` over three timed frames; the last one applies
/// the activation.
fn timed_click(headless: &mut Headless, rect: egui::Rect) {
    let position = rect.center();
    headless.frame_after(1.0 / 60.0, vec![egui::Event::PointerMoved(position)]);
    headless.frame_after(1.0 / 60.0, vec![pointer_button(position, true)]);
    // Release and leave in one frame, so no icon is left hovered.
    headless.frame_after(
        1.0 / 60.0,
        vec![
            pointer_button(position, false),
            egui::Event::PointerMoved(egui::pos2(4.0, 400.0)),
        ],
    );
}

/// Spec `A focus swap moves the icons`: the activated icon slides to the
/// leading slot while the old focus fades out there and in where the icon was,
/// and the label crossfades; the model swaps the two members at once.
#[cfg(unix)]
#[test]
fn tab_groups_a_focus_swap_slides_the_icon_and_crossfades_the_label() {
    if isolated("tab_groups_a_focus_swap_slides_the_icon_and_crossfades_the_label") {
        return;
    }
    let (_temp, mut headless, [a, b, p]) = swap_fixture();
    let group = tab_slot_id(&headless.model.tab_slots()[0]);
    assert_eq!(slot_members(&headless.model), [vec![a, b, p]]);
    let resting = headless.frame_after(0.5, Vec::new());
    assert_eq!(
        repaint_delay(&resting),
        std::time::Duration::MAX,
        "nothing repaints at rest"
    );
    let p_icon = headless.response(group_member_icon_id(p)).rect;
    timed_click(&mut headless, p_icon);
    // The model changed at once: the old focus took the clicked slot.
    assert_eq!(headless.model.active_workspace_id(), Some(p));
    assert_eq!(slot_members(&headless.model), [vec![p, b, a]]);

    let start = headless.frame_after(1.0 / 60.0, Vec::new());
    let body = headless.response(group).rect;
    let a_cell = headless.response(group_member_icon_id(a)).rect;
    let lead = egui::pos2(body.left() + 18.0, body.center().y);
    let badge_offset = egui::vec2(4.5, 4.5);
    let from = a_cell.center() + badge_offset;
    let to = lead + badge_offset;
    let badge = |output: &egui::FullOutput| {
        let badges = header_badges(output);
        assert_eq!(badges.len(), 1, "the one remote member's badge: {badges:?}");
        badges[0]
    };
    assert!(
        (badge(&start) - from).length() < 1.0,
        "starts in the slot the icon occupied: {:?} vs {from:?}",
        badge(&start)
    );
    assert_eq!(
        text_alphas(&start, "tab-0", 40.0).first(),
        Some(&255),
        "the old label is fully shown"
    );
    assert!(
        text_alphas(&start, "project", 40.0).is_empty(),
        "the new one is not"
    );
    assert_eq!(
        repaint_delay(&start),
        std::time::Duration::ZERO,
        "animating"
    );

    // Halfway through the time: the ease-out is at three quarters.
    let mid = headless.frame_after(0.09, Vec::new());
    let expected = from.lerp(to, 0.75);
    assert!(
        (badge(&mid) - expected).length() < 1.0,
        "sliding: {:?} vs {expected:?}",
        badge(&mid)
    );
    let old_alpha = text_alphas(&mid, "tab-0", 40.0)[0];
    let new_alpha = text_alphas(&mid, "project", 40.0)[0];
    assert!(
        old_alpha < 100 && old_alpha > 30,
        "old label fading out: {old_alpha}"
    );
    assert!(
        new_alpha > 150 && new_alpha < 230,
        "new label fading in: {new_alpha}"
    );
    // The old focus fades in where the icon was: its glyph is partly there.
    let glyph_alpha = |output: &egui::FullOutput| {
        path_shapes(output)
            .iter()
            .filter(|path| a_cell.contains(path_center(path)))
            .filter_map(|path| match path.stroke.color {
                egui::epaint::ColorMode::Solid(color) => Some(color.a()),
                _ => None,
            })
            .max()
            .unwrap_or(0)
    };

    assert_eq!(repaint_delay(&mid), std::time::Duration::ZERO);

    // The end: everything settled, and nothing asks for another frame.
    let end = headless.frame_after(0.2, Vec::new());
    let (partly, fully) = (glyph_alpha(&mid), glyph_alpha(&end));
    assert!(
        fully > 0 && partly > fully / 2 && partly < fully,
        "the old focus fades in: {partly} then {fully}"
    );
    assert!(
        (badge(&end) - to).length() < 1.0,
        "{:?} vs {to:?}",
        badge(&end)
    );
    assert!(text_alphas(&end, "tab-0", 40.0).is_empty());
    assert_eq!(text_alphas(&end, "project", 40.0), [255]);
}

/// A second swap during the first restarts cleanly.
#[cfg(unix)]
#[test]
fn tab_groups_a_second_swap_restarts_cleanly() {
    if isolated("tab_groups_a_second_swap_restarts_cleanly") {
        return;
    }
    let (_temp, mut headless, [a, b, p]) = swap_fixture();
    let group = tab_slot_id(&headless.model.tab_slots()[0]);
    headless.frame_after(0.5, Vec::new());
    let p_icon = headless.response(group_member_icon_id(p)).rect;
    timed_click(&mut headless, p_icon);
    headless.frame_after(1.0 / 60.0, Vec::new());
    headless.frame_after(0.05, Vec::new());
    // Click the old focus's icon while it is still fading in.
    let a_icon = headless.response(group_member_icon_id(a)).rect;
    timed_click(&mut headless, a_icon);
    assert_eq!(headless.model.active_workspace_id(), Some(a));
    assert_eq!(slot_members(&headless.model), [vec![a, b, p]]);
    let start = headless.frame_after(1.0 / 60.0, Vec::new());
    // The remote old focus fades out at the leading slot, and its icon has not
    // faded in where the local one was.
    let body = headless.response(group).rect;
    let lead = egui::pos2(body.left() + 18.0, body.center().y) + egui::vec2(4.5, 4.5);
    assert_eq!(header_badges(&start).len(), 1);
    assert!((header_badges(&start)[0] - lead).length() < 1.0);
    let end = headless.frame_after(0.3, Vec::new());
    let body = headless.response(group).rect;
    let p_cell = headless.response(group_member_icon_id(p)).rect;
    assert_eq!(header_badges(&end).len(), 1);
    assert!(
        (header_badges(&end)[0] - (p_cell.center() + egui::vec2(4.5, 4.5))).length() < 1.0,
        "the badge rests on P's icon"
    );
    assert_eq!(text_alphas(&end, "tab-0", 40.0).first(), Some(&255));
    assert!(body.width() > 0.0);
}

/// Nothing repaints at rest, while the motion runs it asks for frames, and a
/// style without animation time skips the motion.
#[cfg(unix)]
#[test]
fn tab_groups_a_swap_repaints_only_while_it_animates() {
    if isolated("tab_groups_a_swap_repaints_only_while_it_animates") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    let [a, b, c] = [ids[0], ids[1], ids[2]];
    group_all(&mut headless.model, &[a, b, c]);
    headless.render();
    let rest = std::time::Duration::MAX;
    let settle = |headless: &mut Headless| {
        let mut delay = std::time::Duration::ZERO;
        for _ in 0..10 {
            delay = repaint_delay(&headless.frame_after(0.1, Vec::new()));
            if delay == rest {
                break;
            }
        }
        delay
    };
    assert_eq!(settle(&mut headless), rest);
    let b_icon = headless.response(group_member_icon_id(b)).rect;
    timed_click(&mut headless, b_icon);
    headless.frame_after(1.0 / 60.0, Vec::new());
    let mid = headless.frame_after(0.05, Vec::new());
    assert_eq!(repaint_delay(&mid), std::time::Duration::ZERO, "animating");
    assert_eq!(settle(&mut headless), rest, "quiet once the motion is over");
    assert_eq!(
        text_alphas(&headless.frame_after(0.1, Vec::new()), "tab-1", 40.0),
        [255]
    );

    // No animation time: the end state on the first frame, nothing repainting.
    headless
        .ctx
        .all_styles_mut(|style| style.animation_time = 0.0);
    let c_icon = headless.response(group_member_icon_id(c)).rect;
    timed_click(&mut headless, c_icon);
    let now = headless.frame_after(1.0 / 60.0, Vec::new());
    assert_eq!(text_alphas(&now, "tab-2", 40.0), [255]);
    assert!(text_alphas(&now, "tab-1", 40.0).is_empty());
    assert_eq!(settle(&mut headless), rest);
}

/// A close or a drag during the motion leaves no stale visuals.
#[cfg(unix)]
#[test]
fn tab_groups_a_close_or_drag_during_a_swap_leaves_no_stale_visuals() {
    if isolated("tab_groups_a_close_or_drag_during_a_swap_leaves_no_stale_visuals") {
        return;
    }
    // Close the new focus mid-motion.
    let (_temp, mut headless, [a, b, _p]) = swap_fixture();
    headless.frame_after(0.5, Vec::new());
    let b_icon = headless.response(group_member_icon_id(b)).rect;
    timed_click(&mut headless, b_icon);
    headless.frame_after(1.0 / 60.0, Vec::new());
    headless.frame_after(0.05, Vec::new());
    assert!(headless.model.close_workspace(b));
    headless.frame_after(1.0 / 60.0, Vec::new());
    let settled = headless.frame_after(0.01, Vec::new());
    assert_eq!(group_focus(&headless.model, 0), a);
    assert_eq!(
        text_alphas(&settled, "tab-0", 40.0),
        [255],
        "no half-faded label"
    );
    assert!(text_alphas(&settled, "tab-1", 40.0).is_empty());
    let mut delay = std::time::Duration::ZERO;
    for _ in 0..10 {
        delay = repaint_delay(&headless.frame_after(0.1, Vec::new()));
        if delay == std::time::Duration::MAX {
            break;
        }
    }
    assert_eq!(
        delay,
        std::time::Duration::MAX,
        "no repaint after the close"
    );
    drop(headless);

    // Drag the fading old focus out of the group mid-motion.
    let (_temp, mut headless, [a, b, _p]) = swap_fixture();
    headless.frame_after(0.5, Vec::new());
    let b_icon = headless.response(group_member_icon_id(b)).rect;
    timed_click(&mut headless, b_icon);
    headless.frame_after(1.0 / 60.0, Vec::new());
    headless.frame_after(0.05, Vec::new());
    let plus = headless.response(top_action_id("open-folder")).rect;
    let free = egui::pos2(plus.right() + 60.0, plus.center().y);
    let from = headless.response(group_member_icon_id(a)).rect.center();
    headless.press_at(from);
    headless.pointer_to(from, free);
    headless.release_at(free);
    let settled = headless.frame_after(0.3, Vec::new());
    assert_eq!(headless.model.tab_slots().len(), 2, "A is a plain tab now");
    assert_eq!(group_focus(&headless.model, 0), b);
    assert_eq!(
        text_alphas(&settled, "tab-1", 40.0),
        [255],
        "no half-faded label"
    );
    let mut delay = std::time::Duration::ZERO;
    for _ in 0..10 {
        delay = repaint_delay(&headless.frame_after(0.1, Vec::new()));
        if delay == std::time::Duration::MAX {
            break;
        }
    }
    assert_eq!(delay, std::time::Duration::MAX);
}

/// Focusing a member by any path swaps it with the focused one in member
/// order, and a close then hands focus to the next member in that order.
#[cfg(unix)]
#[test]
fn tab_groups_focusing_a_member_swaps_member_order() {
    if isolated("tab_groups_focusing_a_member_swaps_member_order") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 4);
    let [a, b, c, d] = [ids[0], ids[1], ids[2], ids[3]];
    group_all(&mut headless.model, &[a, b, c, d]);
    assert_eq!(slot_members(&headless.model), [vec![a, b, c, d]]);
    // The model operation every selection path ends in.
    assert!(headless.model.switch_workspace(c));
    assert_eq!(slot_members(&headless.model), [vec![c, b, a, d]]);
    assert_eq!(group_focus(&headless.model, 0), c);
    // Through the strip: clicking an icon.
    headless.render();
    headless.render();
    headless.click(group_member_icon_id(d));
    assert_eq!(slot_members(&headless.model), [vec![d, b, a, c]]);
    // Selecting the focused member again changes nothing.
    assert!(headless.model.switch_workspace(d));
    assert_eq!(slot_members(&headless.model), [vec![d, b, a, c]]);
    // Closing the focused member: the next member in the new order.
    assert!(headless.model.close_workspace(d));
    assert_eq!(slot_members(&headless.model), [vec![b, a, c]]);
    assert_eq!(group_focus(&headless.model, 0), b);
    assert_eq!(headless.model.active_workspace_id(), Some(b));
}

/// A group whose members differ a lot in label width: short and long local
/// labels, and a remote member with sessions (and the only SSH badge).
fn uneven_group() -> (tempfile::TempDir, Headless, [WorkspaceId; 3]) {
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let short = open_workspace(&mut model, &fixture_workspace(temp.path(), "s", "main.rs"));
    let long = open_workspace(
        &mut model,
        &fixture_workspace(
            temp.path(),
            "an-extremely-long-folder-name-for-a-label",
            "main.rs",
        ),
    );
    let remote = attach_remote_tab(&mut model, "far", "far.example.org", None, None);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    give_remote_sessions(&mut headless, remote);
    group_all(&mut headless.model, &[short, long, remote]);
    headless.render();
    headless.render();
    (temp, headless, [short, long, remote])
}

/// A swap never changes the group's width, and the icon cells stay put: the
/// old focus lands exactly in the clicked cell, from which the icon slides.
#[cfg(unix)]
#[test]
fn tab_groups_a_swap_keeps_the_group_width_and_the_cells() {
    if isolated("tab_groups_a_swap_keeps_the_group_width_and_the_cells") {
        return;
    }
    let (_temp, mut headless, [short, long, remote]) = uneven_group();
    let group = tab_slot_id(&headless.model.tab_slots()[0]);
    let layout = |headless: &Headless| {
        let focused = headless.model.tab_slots()[0].focused();
        let ids: Vec<TabMember> = headless.model.tab_slots()[0]
            .members()
            .iter()
            .copied()
            .filter(|member| *member != focused)
            .collect();
        let cells: Vec<egui::Rect> = ids
            .iter()
            .map(|id| headless.response(tab_member_icon_id(*id)).rect)
            .collect();
        (headless.response(group).rect, slot_rect(headless, 0), cells)
    };
    headless.frame_after(0.5, Vec::new());
    let (body, union, cells) = layout(&headless);
    for clicked in [long, remote, short, remote, long] {
        let before = layout(&headless);
        let cell = headless.response(group_member_icon_id(clicked)).rect;
        timed_click(&mut headless, cell);
        assert_eq!(headless.model.active_workspace_id(), Some(clicked));
        let start = headless.frame_after(1.0 / 60.0, Vec::new());
        let (now_body, now_union, now_cells) = layout(&headless);
        assert_eq!(now_body, body, "the focused portion keeps its width");
        assert_eq!(now_union, union, "the group keeps its width");
        assert_eq!(now_cells.len(), cells.len());
        assert!(
            now_cells
                .iter()
                .zip(&cells)
                .all(|(left, right)| left == right),
            "the cells keep their places: {now_cells:?} vs {cells:?}"
        );
        // The old focus took the clicked cell.
        assert!(now_cells.contains(&cell), "{cell:?} in {now_cells:?}");
        // The SSH badge marks the remote member wherever it is: when it is
        // the activated icon it starts in the clicked cell.
        if clicked == remote {
            let badge = header_badges(&start);
            assert_eq!(badge.len(), 1);
            assert!(
                (badge[0] - (cell.center() + egui::vec2(4.5, 4.5))).length() < 1.0,
                "the slide starts at the clicked cell: {:?} vs {cell:?}",
                badge[0]
            );
        }
        headless.frame_after(0.3, Vec::new());
        let _ = before;
    }
}

/// A group drag with more members than fit shows as many faded icons as the
/// target's right edge holds at 18px, the leading one always, inside it.
#[cfg(unix)]
#[test]
fn tab_groups_the_preview_of_a_big_group_stays_inside_a_narrow_target() {
    if isolated("tab_groups_the_preview_of_a_big_group_stays_inside_a_narrow_target") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let target_id = open_workspace(&mut model, &fixture_workspace(temp.path(), "t", "main.rs"));
    let remotes: Vec<WorkspaceId> = (0..12)
        .map(|index| {
            attach_remote_tab(
                &mut model,
                &format!("srv{index}"),
                &format!("srv{index}.example.org"),
                None,
                None,
            )
        })
        .collect();
    group_all(&mut model, &remotes);
    let mut headless = Headless::new(model, 1280.0, 800.0);
    headless.render();
    headless.render();
    let target = tab_rect(&headless, target_id);
    let body = headless
        .response(tab_slot_id(&headless.model.tab_slots()[1]))
        .rect;
    let from = body.center();
    headless.press_at(from);
    let center = at_share(target, 0.5);
    headless.pointer_to(from, center);
    let output = headless.frame_after(0.3, vec![egui::Event::PointerMoved(center)]);
    // Half the target less 4px of padding, 18px targets and their pad.
    let room = target.width() * 0.5 - 4.0 - (target.height() - 18.0) / 2.0;
    let fit = (room / 18.0).floor() as usize;
    assert!((1..12).contains(&fit));
    let inside: Vec<egui::Pos2> = circle_shapes(&output)
        .iter()
        .filter(|circle| {
            (circle.radius - made_app::theme::SSH_TAB_BADGE_RADIUS).abs() < 0.01
                && target.contains(circle.center)
        })
        .map(|circle| circle.center)
        .collect();
    assert_eq!(inside.len(), fit, "as many as fit: {inside:?}");
    let patch = rect_shapes(&output)
        .into_iter()
        .filter(|shape| {
            shape.rect.right() == target.right()
                && shape.rect.width() < target.width() - 20.0
                && shape.fill.g() == made_app::theme::ACCENT_TINT.g()
        })
        .map(|shape| shape.rect)
        .next()
        .expect("the preview patch");
    assert!(target.contains_rect(patch), "{patch:?} inside {target:?}");
    assert!(
        inside.iter().all(|center| patch.contains(*center)),
        "icons stay on the patch: {inside:?} vs {patch:?}"
    );
    headless.release_at(egui::pos2(500.0, 400.0));
}

/// A merge that moves the group's focus does not animate: only an exchange
/// of two members does.
#[cfg(unix)]
#[test]
fn tab_groups_a_merge_does_not_start_the_swap_motion() {
    if isolated("tab_groups_a_merge_does_not_start_the_swap_motion") {
        return;
    }
    let (_temp, mut headless, ids) = running_workspaces(1280.0, 800.0, 3);
    let [a, b, c] = [ids[0], ids[1], ids[2]];
    group_all(&mut headless.model, &[a, b]);
    assert!(headless.model.switch_workspace(c));
    headless.render();
    headless.frame_after(0.5, Vec::new());
    // C (selected) joins the group (A, B): the focus moves from A to C.
    assert!(headless.model.group_tabs(1, 0));
    assert_eq!(group_focus(&headless.model, 0), c);
    let start = headless.frame_after(1.0 / 60.0, Vec::new());
    assert_eq!(text_alphas(&start, "tab-2", 40.0), [255], "no crossfade");
    assert!(text_alphas(&start, "tab-0", 40.0).is_empty());
    let mut delay = std::time::Duration::ZERO;
    for _ in 0..10 {
        delay = repaint_delay(&headless.frame_after(0.1, Vec::new()));
        if delay == std::time::Duration::MAX {
            break;
        }
    }
    assert_eq!(delay, std::time::Duration::MAX);
}

/// The hover fill of the last member icon: its right gap to the tab's edge
/// equals its top and bottom gaps, in both layouts, selected and idle, and at
/// every narrowed icon target down to 18px; the fill stays inside the tab and
/// inside its cell, and never comes within 1px of the 16px icon's edge.
#[cfg(unix)]
#[test]
fn tab_groups_the_last_icon_fill_has_equal_gaps_on_three_sides() {
    if isolated("tab_groups_the_last_icon_fill_has_equal_gaps_on_three_sides") {
        return;
    }
    // The wide layout at rest; the compact one, then narrowed step by step.
    for (width, height, windows) in [
        (1280.0, 800.0, vec![1280]),
        (
            720.0,
            480.0,
            (200..=700).rev().step_by(10).collect::<Vec<_>>(),
        ),
    ] {
        let (temp, mut headless, ids) = running_workspaces(width, height, 9);
        group_all(&mut headless.model, &ids);
        let mut targets = Vec::new();
        for selected in [true, false] {
            if !selected {
                let root = fixture_workspace(temp.path(), "plain", "main.rs");
                open_workspace(&mut headless.model, &root);
            }
            for window in &windows {
                headless.width = *window as f32;
                headless.render();
                headless.render();
                let icons: Vec<(WorkspaceId, egui::Rect)> = ids[1..]
                    .iter()
                    .filter_map(|id| {
                        let response = headless.ctx.read_response(group_member_icon_id(*id))?;
                        Some((*id, response.rect))
                    })
                    .collect();
                // Narrow enough, every icon may be hidden behind the overflow.
                let Some(&(last_id, last)) = icons.last() else {
                    continue;
                };
                let union = slot_rect(&headless, 0);
                let hovered = headless.hover(group_member_icon_id(last_id));
                let tab = painted_tab_rect(&hovered, union);
                let fill = rect_shapes(&hovered)
                    .into_iter()
                    .filter(|shape| {
                        shape.fill != egui::Color32::TRANSPARENT
                            && (shape.rect.center() - last.center()).length() < 0.01
                            && shape.rect.width() <= 20.01
                    })
                    .map(|shape| shape.rect)
                    .next()
                    .expect("the hover fill");
                let (top, bottom) = (fill.top() - tab.top(), tab.bottom() - fill.bottom());
                let right = tab.right() - fill.right();
                let label = format!("{window}: {fill:?} in {tab:?}, cell {last:?}");
                assert!((top - bottom).abs() < 0.01, "{label}");
                assert!(
                    (right - top).abs() < 0.01,
                    "right gap {right} equals top gap {top}: {label}"
                );
                assert!(
                    tab.contains_rect(fill) && last.contains_rect(fill),
                    "{label}"
                );
                assert!((fill.width() - fill.height()).abs() < 0.01, "{label}");
                assert!(
                    fill.width() <= 20.01 && fill.width() >= 18.0 - 0.01,
                    "{label}"
                );
                assert!(
                    icons
                        .windows(2)
                        .all(|pair| pair[0].1.right() <= pair[1].1.left() + 0.01),
                    "neighbors do not overlap"
                );
                targets.push((last.width() * 10.0).round() as i32);
            }
        }
        assert!(targets.contains(&240), "24px targets seen: {targets:?}");
        if windows.len() > 1 {
            assert!(targets.contains(&180), "18px targets seen: {targets:?}");
            assert!(
                targets.iter().any(|width| *width > 180 && *width < 240),
                "in-between targets seen: {targets:?}"
            );
        }
        drop(headless);
    }
}

/// The About card, expanded to its diagnostics detail, never covers the band:
/// the wordmark that closes it and, on Windows and Linux, the caption buttons
/// stay reachable. egui keeps a window's pointer margin around its rectangle,
/// so the card's top has to clear the band by more than that margin.
#[test]
fn title_bar_the_expanded_about_card_stays_below_the_band() {
    if isolated("title_bar_the_expanded_about_card_stays_below_the_band") {
        return;
    }
    for family in CHROME_FAMILIES {
        for size in CHROME_SIZES {
            let (_temp, mut headless, ids) = chrome_workspaces(family, size, 1);
            open_about_diagnostics(&mut headless, ids[0]);
            settle_about_animation(&mut headless);
            let band = band_of(&headless);
            let mut targets = vec![("wordmark", made_app::theme::wordmark_id())];
            if family != PlatformFamily::MacOs {
                targets.extend(
                    CAPTION_ACTIONS
                        .iter()
                        .map(|action| ("caption", caption_button_id(*action))),
                );
            }
            for (name, id) in targets {
                let rect = headless.response(id).rect;
                for point in [
                    rect.center(),
                    rect.left_top() + egui::vec2(1.0, 1.0),
                    rect.right_bottom() - egui::vec2(1.0, 1.0),
                ] {
                    let layer = headless.ctx.layer_id_at(point).expect("a layer");
                    assert_eq!(
                        layer.order,
                        egui::Order::Background,
                        "{family:?} {size:?}: the About card covers the {name} at {point:?} (band {band:?}): {layer:?}"
                    );
                }
            }
        }
    }
}

// ── Deleting a worktree from the Open workspace screen ──────────────────────

/// A second or so passes, so a confirmation has been seen long enough to act.
fn let_the_confirmation_arm(headless: &mut Headless) {
    for _ in 0..12 {
        headless.frame_after(0.1, Vec::new());
    }
}

/// The painted row of the worktree at `index`.
fn worktree_row(headless: &Headless, index: usize) -> egui::Rect {
    headless
        .response(egui::Id::unique(("made-worktree-row", index)))
        .rect
}

fn worktree_index(headless: &Headless, name: &str) -> usize {
    headless
        .model
        .open_workspace()
        .unwrap()
        .worktrees()
        .iter()
        .position(|item| item.path.ends_with(name))
        .unwrap_or_else(|| panic!("{name} is listed"))
}

fn hover(headless: &mut Headless, at: egui::Pos2) -> egui::FullOutput {
    headless.render_events(vec![egui::Event::PointerMoved(at)]);
    headless.render()
}

#[test]
fn a_hovered_worktree_row_offers_its_trash_and_confirms_in_the_row() {
    if isolated("a_hovered_worktree_row_offers_its_trash_and_confirms_in_the_row") {
        return;
    }
    use made_app::ui::{worktree_confirm_id, worktree_trash_id};
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_with_worktrees(temp.path()) else {
        return;
    };
    let fix_path = fs::canonicalize(repo.parent().unwrap().join("made-wt/fix")).unwrap();
    let mut headless = screen_headless(&repo, 1280.0, 800.0, &[]);
    until_git(&mut headless, counts_ready);
    let fix = worktree_index(&headless, "fix");
    assert!(
        headless.ctx.read_response(worktree_trash_id(fix)).is_none(),
        "no trash at rest"
    );
    // The main worktree has none, hovered or not.
    let main_row = worktree_row(&headless, 0);
    hover(&mut headless, main_row.center());
    assert!(headless.ctx.read_response(worktree_trash_id(0)).is_none());

    let row = worktree_row(&headless, fix);
    hover(&mut headless, row.center());
    let trash = headless.response(worktree_trash_id(fix)).rect;
    assert!(row.contains_rect(trash), "{trash:?} in {row:?}");
    assert!(trash.width() >= 24.0 && trash.height() >= 24.0);
    assert!(row.right() - trash.right() <= 4.5, "at the right end");

    // The trash asks; nothing is deleted and the row is not selected by it.
    headless.click(worktree_trash_id(fix));
    let output = headless.render();
    assert_eq!(
        headless.model.screen_worktree_confirming(),
        Some(fix_path.as_path())
    );
    assert!(output_text(&output).contains("Delete fix?"));
    // The question is right-aligned against the check.
    let question = *text_rects(&output, "Delete fix?", 800.0)
        .first()
        .expect("the question is painted");
    let check = headless.response(worktree_confirm_id("confirm")).rect;
    assert!(
        (check.left() - question.right() - 8.0).abs() < 1.5,
        "{question:?} ends just before {check:?}"
    );
    assert_eq!(
        headless
            .model
            .open_workspace()
            .unwrap()
            .worktree_selection(),
        Some(0)
    );
    let check = headless.response(worktree_confirm_id("confirm")).rect;
    let cancel = headless.response(worktree_confirm_id("cancel")).rect;
    assert!(check.right() <= cancel.left() && row.contains_rect(check.union(cancel)));

    // The x, and Escape, leave it; Escape does not close the screen.
    headless.click(worktree_confirm_id("cancel"));
    headless.render();
    assert!(headless.model.screen_worktree_confirming().is_none());
    hover(&mut headless, row.center());
    headless.click(worktree_trash_id(fix));
    headless.render();
    headless.escape_down();
    headless.render();
    assert!(headless.model.screen_worktree_confirming().is_none());
    assert!(headless.model.is_picker() && fix_path.is_dir());

    // The check deletes it, and the list is read again.
    hover(&mut headless, row.center());
    headless.click(worktree_trash_id(fix));
    let_the_confirmation_arm(&mut headless);
    headless.click(worktree_confirm_id("confirm"));
    until_git(&mut headless, |open| {
        open.worktrees_shown() && open.worktrees().len() == 2
    });
    assert!(!fix_path.exists());
    assert_eq!(headless.model.screen_launch_error(), None);
    assert!(!headless.model.screen_worktree_deleting());
}

#[test]
fn a_worktree_with_work_in_it_or_open_in_a_tab_is_not_deleted_and_says_why() {
    if isolated("a_worktree_with_work_in_it_or_open_in_a_tab_is_not_deleted_and_says_why") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_with_worktrees(temp.path()) else {
        return;
    };
    let wt = fs::canonicalize(repo.parent().unwrap().join("made-wt")).unwrap();
    let mut headless = screen_headless(&repo, 1280.0, 800.0, &[]);
    until_git(&mut headless, counts_ready);
    // feature-a has an untracked file.
    let feature = worktree_index(&headless, "feature-a");
    assert!(headless.model.screen_ask_delete_worktree(feature));
    headless.model.screen_answer_delete_worktree(true);
    let deadline = Instant::now() + Duration::from_secs(20);
    while headless.model.screen_worktree_deleting() {
        headless.render();
        assert!(Instant::now() < deadline, "the removal ends");
        std::thread::sleep(Duration::from_millis(10));
    }
    let error = headless.model.screen_launch_error().expect("a reason");
    assert!(error.contains("modified or untracked"), "{error}");
    assert!(wt.join("feature-a/new.txt").is_file());
    let output = headless.render();
    assert!(output_text(&output).contains("Worktree not deleted"));

    // A tab that works in `fix` keeps it.
    open_workspace(&mut headless.model, &wt.join("fix"));
    headless.model.begin_new_workspace();
    headless.render();
    headless
        .model
        .screen_navigate(repo.to_str().unwrap())
        .unwrap();
    until_git(&mut headless, counts_ready);
    let fix = worktree_index(&headless, "fix");
    assert!(headless.model.screen_ask_delete_worktree(fix));
    headless.model.screen_answer_delete_worktree(true);
    assert!(!headless.model.screen_worktree_deleting());
    let error = headless.model.screen_launch_error().expect("a reason");
    assert!(error.contains("open in a tab"), "{error}");
    assert!(wt.join("fix").is_dir());
}

#[test]
fn deleting_the_worktree_the_screen_is_in_goes_to_the_main_one_by_keyboard_alone() {
    if isolated("deleting_the_worktree_the_screen_is_in_goes_to_the_main_one_by_keyboard_alone") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_with_worktrees(temp.path()) else {
        return;
    };
    let fix = fs::canonicalize(repo.parent().unwrap().join("made-wt/fix")).unwrap();
    let mut headless = screen_headless(&fix, 1280.0, 800.0, &[]);
    until_git(&mut headless, counts_ready);
    let index = worktree_index(&headless, "fix");
    assert_eq!(
        headless
            .model
            .open_workspace()
            .unwrap()
            .worktree_selection(),
        Some(index)
    );
    headless.focus(made_app::ui::worktree_list_id());
    headless.press_key(egui::Key::Delete);
    headless.render();
    assert_eq!(
        headless.model.screen_worktree_confirming(),
        Some(fix.as_path())
    );
    let_the_confirmation_arm(&mut headless);
    headless.press_key(egui::Key::Enter);
    let wanted = repo.clone();
    until_git(&mut headless, |open| {
        open.launch_target().as_deref() == Some(wanted.as_path())
            && open.worktrees_shown()
            && open.worktrees().len() == 2
    });
    assert!(!fix.exists());
}

#[test]
fn the_worktree_trash_slides_in_turns_red_and_fades_out() {
    if isolated("the_worktree_trash_slides_in_turns_red_and_fades_out") {
        return;
    }
    use made_app::ui::worktree_trash_id;
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_with_worktrees(temp.path()) else {
        return;
    };
    let mut headless = screen_headless(&repo, 1280.0, 800.0, &[]);
    until_git(&mut headless, counts_ready);
    let fix = worktree_index(&headless, "fix");
    let row = worktree_row(&headless, fix);
    // The left edge and the color of the trash's lid, if it is painted.
    let slot = egui::Rect::from_min_max(
        egui::pos2(row.right() - 28.0, row.top()),
        row.right_bottom() + egui::vec2(12.0, 0.0),
    );
    let trash = |output: &egui::FullOutput| {
        path_shapes(output)
            .into_iter()
            .filter(|path| slot.contains_rect(egui::Rect::from_points(&path.points)))
            .map(|path| {
                let color = match path.stroke.color {
                    egui::epaint::ColorMode::Solid(color) => color,
                    _ => egui::Color32::PLACEHOLDER,
                };
                (egui::Rect::from_points(&path.points).left(), color)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
    };
    let step = 1.0 / 60.0;
    assert!(trash(&headless.frame_after(step, Vec::new())).is_none());

    // It slides in from the right, its target already in place.
    headless.frame_after(step, vec![egui::Event::PointerMoved(row.center())]);
    headless.frame_after(step, Vec::new());
    let early = trash(&headless.frame_after(step, Vec::new())).expect("sliding in");
    let target = headless.response(worktree_trash_id(fix)).rect;
    for _ in 0..20 {
        headless.frame_after(step, Vec::new());
    }
    let there = trash(&headless.frame_after(step, Vec::new())).expect("there");
    assert!(early.0 > there.0 + 0.5, "{early:?} slides to {there:?}");
    assert!(early.1.a() < there.1.a(), "and gains opacity");
    assert_eq!(headless.response(worktree_trash_id(fix)).rect, target);

    // The pointer on it makes it red, with no box behind it.
    headless.frame_after(step, vec![egui::Event::PointerMoved(target.center())]);
    for _ in 0..15 {
        headless.frame_after(step, Vec::new());
    }
    let output = headless.frame_after(step, Vec::new());
    assert_eq!(trash(&output).expect("hovered").1, made_app::theme::ERROR);

    // Away from the row it stays where it is and fades.
    headless.frame_after(
        step,
        vec![egui::Event::PointerMoved(egui::pos2(5.0, 795.0))],
    );
    headless.frame_after(step, Vec::new());
    let fading = trash(&headless.frame_after(step, Vec::new())).expect("fading out");
    assert!((fading.0 - there.0).abs() < 0.01 && fading.1.a() < there.1.a());
    assert!(headless.ctx.read_response(worktree_trash_id(fix)).is_none());
    for _ in 0..20 {
        headless.frame_after(step, Vec::new());
    }
    assert!(trash(&headless.frame_after(step, Vec::new())).is_none());
}

#[test]
fn the_worktree_check_and_x_take_their_color_from_the_pointer_only() {
    if isolated("the_worktree_check_and_x_take_their_color_from_the_pointer_only") {
        return;
    }
    use made_app::ui::{worktree_confirm_id, worktree_trash_id};
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_with_worktrees(temp.path()) else {
        return;
    };
    let mut headless = screen_headless(&repo, 1280.0, 800.0, &[]);
    until_git(&mut headless, counts_ready);
    let fix = worktree_index(&headless, "fix");
    let row = worktree_row(&headless, fix);
    hover(&mut headless, row.center());
    headless.click(worktree_trash_id(fix));
    let step = 1.0 / 60.0;
    let color_of = |headless: &mut Headless, id: egui::Id| {
        for _ in 0..60 {
            headless.frame_after(step, Vec::new());
        }
        let output = headless.frame_after(step, Vec::new());
        let button = headless.response(id).rect;
        path_shapes(&output)
            .into_iter()
            .filter(|path| button.contains_rect(egui::Rect::from_points(&path.points)))
            .filter_map(|path| match path.stroke.color {
                egui::epaint::ColorMode::Solid(color) if color.a() > 0 => Some(color),
                _ => None,
            })
            .next()
            .expect("a glyph")
    };
    let check = worktree_confirm_id("confirm");
    let cancel = worktree_confirm_id("cancel");
    headless.frame_after(step, Vec::new());
    headless.frame_after(step, Vec::new());
    assert!(headless.ctx.memory(|memory| memory.has_focus(check)));
    headless.frame_after(
        step,
        vec![egui::Event::PointerMoved(egui::pos2(5.0, 795.0))],
    );
    assert_eq!(
        color_of(&mut headless, check),
        made_app::theme::inactive_icon_color()
    );
    let at = headless.response(check).rect.center();
    headless.frame_after(step, vec![egui::Event::PointerMoved(at)]);
    assert_eq!(color_of(&mut headless, check), made_app::theme::ACCENT);
    let at = headless.response(cancel).rect.center();
    headless.frame_after(step, vec![egui::Event::PointerMoved(at)]);
    assert_eq!(color_of(&mut headless, cancel), made_app::theme::ERROR);
    assert_eq!(
        color_of(&mut headless, check),
        made_app::theme::inactive_icon_color()
    );
}

// Creating a worktree from the Worktrees header.

fn repo_alone(temp: &Path) -> Option<PathBuf> {
    let repo = temp.join("work").join("made");
    fs::create_dir_all(repo.join("crates")).unwrap();
    fs::write(repo.join("tracked.txt"), "base\n").unwrap();
    if !git(&repo, &["init", "-q"]) || !git(&repo, &["add", "."]) {
        return None;
    }
    if !git(&repo, &["commit", "-q", "-m", "base"]) || !git(&repo, &["branch", "dev"]) {
        return None;
    }
    Some(fs::canonicalize(&repo).unwrap())
}

/// Wait for the New worktree form's branches; the checked-out branch is the
/// base.
fn until_branches(headless: &mut Headless) {
    use made_app::worktree::WorktreeBase;
    let deadline = Instant::now() + Duration::from_secs(10);
    while headless.model.screen_new_worktree_base().is_none() {
        assert!(Instant::now() < deadline, "the branches did not arrive");
        headless.render();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        headless.model.screen_new_worktree_base(),
        Some(&WorktreeBase::Local {
            name: "main".to_owned()
        })
    );
    headless.render();
}

fn type_into(headless: &mut Headless, id: egui::Id, text: &str) {
    headless.focus(id);
    let events = text
        .chars()
        .map(|character| egui::Event::Text(character.to_string()))
        .collect();
    headless.render_events(events);
    headless.render();
}

#[test]
fn a_repository_root_always_lists_its_worktrees_with_the_new_worktree_action() {
    if isolated("a_repository_root_always_lists_its_worktrees_with_the_new_worktree_action") {
        return;
    }
    use made_app::ui::picker_control_id;
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_alone(temp.path()) else {
        return;
    };
    let mut headless = screen_headless(&repo, 1280.0, 800.0, &[]);
    until_git(&mut headless, counts_ready);
    let open = headless.model.open_workspace().unwrap();
    assert!(open.worktrees_shown(), "a single worktree is listed");
    assert_eq!(open.worktrees().len(), 1);
    assert_eq!(open.worktree_selection(), Some(0));
    let new = headless.response(picker_control_id("new-worktree"));
    let row = worktree_row(&headless, 0);
    assert!(
        new.rect.bottom() <= row.top() + 1.0,
        "in the header above the rows"
    );
    assert!(new.rect.width() >= 24.0 && new.rect.height() >= 24.0);

    // A subdirectory shows neither the list nor the action.
    assert!(headless
        .model
        .screen_navigate(repo.join("crates").to_str().unwrap())
        .is_ok());
    until_git(&mut headless, |open| open.git_state().is_some());
    assert!(!headless.model.open_workspace().unwrap().worktrees_shown());
    assert!(headless
        .ctx
        .read_response(picker_control_id("new-worktree"))
        .is_none());
}

#[test]
fn a_new_worktree_is_created_from_the_form_and_selected() {
    if isolated("a_new_worktree_is_created_from_the_form_and_selected") {
        return;
    }
    use made_app::ui::{new_worktree_control_id, picker_control_id};
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_alone(temp.path()) else {
        return;
    };
    let mut headless = screen_headless(&repo, 1280.0, 800.0, &[]);
    until_git(&mut headless, counts_ready);
    headless.click(picker_control_id("new-worktree"));
    headless.render();
    assert!(headless.model.screen_new_worktree_open());
    // The branches arrive and the checked-out branch is the base.
    until_branches(&mut headless);
    type_into(&mut headless, new_worktree_control_id("name"), "feat/login");
    let expected = repo
        .parent()
        .unwrap()
        .join("worktrees")
        .join("made")
        .join("feat-login");
    assert_eq!(
        headless.model.screen_new_worktree_path(),
        Some(expected.clone())
    );
    // A long path is shortened in its middle; its end stays readable.
    let end = Path::new("made").join("feat-login").display().to_string();
    assert!(output_text(&headless.render()).contains(&end));
    headless.click(new_worktree_control_id("create"));
    until_git(&mut headless, |open| {
        open.worktrees().len() == 2 && open.worktree_selection() == Some(1)
    });
    let open = headless.model.open_workspace().unwrap();
    assert_eq!(
        fs::canonicalize(open.effective_launch_path().unwrap()).unwrap(),
        fs::canonicalize(&expected).unwrap()
    );
    assert!(!headless.model.screen_new_worktree_open());
    assert_eq!(headless.model.screen_launch_error(), None);
    assert!(expected.join("tracked.txt").is_file());
}

/// The New worktree form's controls line up, stay inside its box, and keep
/// together in the middle of it; the header action keeps clear of the edge.
#[test]
fn the_new_worktree_form_lines_up_its_controls_inside_its_box() {
    if isolated("the_new_worktree_form_lines_up_its_controls_inside_its_box") {
        return;
    }
    use made_app::ui::{new_worktree_control_id, picker_control_id};
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_alone(temp.path()) else {
        return;
    };
    // A long base name is cut on its line, also in the narrowest form, which
    // shares the window with the sessions.
    let long = "feature/PROJ-1234-stream-animated-images-from-the-disk";
    assert!(git(&repo, &["branch", long]));
    let codex = [CODEX];
    for (width, height, tuis) in [
        (1920.0, 1200.0, &[][..]),
        (1280.0, 800.0, &[]),
        (900.0, 600.0, &codex),
        (720.0, 480.0, &[]),
    ] {
        let mut headless = screen_headless(&repo, width, height, tuis);
        until_git(&mut headless, counts_ready);
        headless.click(picker_control_id("new-worktree"));
        until_branches(&mut headless);
        for (name, base_name) in [("", "main"), ("-x", "main"), ("", long)] {
            headless
                .model
                .screen_set_new_worktree_base(made_app::worktree::WorktreeBase::Local {
                    name: base_name.to_owned(),
                });
            headless.model.screen_set_new_worktree_name(name);
            headless.render();
            let output = headless.render();
            let at = format!("{width}x{height} with {name:?} from {base_name}");
            let field = headless.response(new_worktree_control_id("name")).rect;
            let create = headless.response(new_worktree_control_id("create")).rect;
            let cancel = headless.response(new_worktree_control_id("cancel")).rect;
            let action = headless.response(picker_control_id("new-worktree")).rect;
            let row = worktree_row(&headless, 0);
            let in_form = |text: &str| {
                text_rects(&output, text, row.top() - 1.0)
                    .into_iter()
                    .find(|found| {
                        found.top() >= action.bottom() && found.left() >= field.left() - 1.0
                    })
                    .unwrap_or_else(|| panic!("{at}: no {text}"))
            };
            let branch = in_form("Branch");
            let from = in_form("From");
            let base = in_form(base_name);
            assert!((branch.center().y - from.center().y).abs() <= 1.0, "{at}");
            assert!((branch.left() - field.left()).abs() <= 1.0, "{at}");
            assert!((base.center().y - field.center().y).abs() <= 2.0, "{at}");
            assert!((create.center().y - cancel.center().y).abs() <= 0.5, "{at}");
            assert!(create.top() >= field.bottom() + 6.0, "{at}");
            // The box ends 4 points above the rows, its padding is 10.
            assert!(create.bottom() <= row.top() - 13.0, "{at}: {create} {row}");
            // The header action ends with the box, 4 points inside the rows.
            assert!(action.right() <= row.right() - 3.5, "{at}: {action} {row}");
            assert!(action.bottom() <= branch.top() - 10.0, "{at}");
            let middle = (field.left() + create.right()) / 2.0;
            assert!(
                (middle - row.center().x).abs() <= 1.5,
                "{at}: {middle} {row}"
            );
        }
    }
}

/// In the smallest window the rows scroll in what the form leaves, and never
/// paint or answer over the launch bar.
#[test]
fn the_worktree_rows_stay_above_the_launch_bar_with_the_form_open() {
    if isolated("the_worktree_rows_stay_above_the_launch_bar_with_the_form_open") {
        return;
    }
    use made_app::ui::picker_control_id;
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_with_worktrees(temp.path()) else {
        return;
    };
    let mut headless = screen_headless(&repo, 720.0, 480.0, &[]);
    until_git(&mut headless, counts_ready);
    headless.click(picker_control_id("new-worktree"));
    until_branches(&mut headless);
    let output = headless.render();
    let launch = text_rects(&output, "Launch in", 480.0)[0];
    let first = headless.response(egui::Id::unique(("made-worktree-row", 0_usize)));
    assert!(first.interact_rect.height() >= first.rect.height() - 0.5);
    for index in 0..headless.model.open_workspace().unwrap().worktrees().len() {
        let row = headless.response(egui::Id::unique(("made-worktree-row", index)));
        assert!(
            !row.interact_rect.is_positive() || row.interact_rect.bottom() <= launch.top(),
            "row {index} reaches {:?}, the launch bar's text starts at {launch:?}",
            row.interact_rect
        );
    }
}

#[test]
fn the_new_worktree_form_refuses_names_and_escape_closes_only_the_form() {
    if isolated("the_new_worktree_form_refuses_names_and_escape_closes_only_the_form") {
        return;
    }
    use made_app::ui::{new_worktree_control_id, picker_control_id};
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_alone(temp.path()) else {
        return;
    };
    let mut headless = screen_headless(&repo, 1280.0, 800.0, &[]);
    until_git(&mut headless, counts_ready);
    headless.click(picker_control_id("new-worktree"));
    until_branches(&mut headless);
    type_into(&mut headless, new_worktree_control_id("name"), "-x");
    let output = headless.render();
    assert!(output_text(&output).contains("cannot start with a dash"));
    headless.click(new_worktree_control_id("create"));
    headless.render();
    assert!(!headless.model.screen_worktree_creating());
    // An existing branch is refused before git runs, with the form kept.
    headless.model.screen_set_new_worktree_name("dev");
    headless.click(new_worktree_control_id("create"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while headless.model.screen_launch_error().is_none() {
        assert!(Instant::now() < deadline, "no answer");
        headless.render();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(headless
        .model
        .screen_launch_error()
        .unwrap()
        .contains("already exists"));
    assert!(headless.model.screen_new_worktree_open());
    // Escape closes the form, not the screen.
    headless.focus(new_worktree_control_id("cancel"));
    headless.escape_down();
    headless.render();
    assert!(!headless.model.screen_new_worktree_open());
    assert!(headless.model.is_picker());
    assert!(!repo.parent().unwrap().join("worktrees").exists());
}

#[test]
fn a_linked_target_defaults_its_branch_and_a_detached_head_chooses_no_base() {
    if isolated("a_linked_target_defaults_its_branch_and_a_detached_head_chooses_no_base") {
        return;
    }
    use made_app::ui::{new_worktree_control_id, picker_control_id};
    let temp = tempfile::tempdir().unwrap();
    let Some(repo) = repo_alone(temp.path()) else {
        return;
    };
    let linked = repo
        .parent()
        .unwrap()
        .join("worktrees")
        .join("made")
        .join("fix");
    if !git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fix",
            linked.to_str().unwrap(),
        ],
    ) {
        return;
    }
    let linked = fs::canonicalize(linked).unwrap();
    let mut headless = screen_headless(&linked, 1280.0, 800.0, &[]);
    until_git(&mut headless, counts_ready);
    let selected = headless
        .model
        .open_workspace()
        .unwrap()
        .worktree_selection();
    assert_eq!(selected, Some(1), "the linked target is selected");
    headless.click(picker_control_id("new-worktree"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while headless.model.screen_new_worktree_base().is_none() {
        assert!(Instant::now() < deadline, "the branches did not arrive");
        headless.render();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        headless.model.screen_new_worktree_base(),
        Some(&made_app::worktree::WorktreeBase::Local {
            name: "fix".to_owned()
        })
    );
    type_into(&mut headless, new_worktree_control_id("name"), "next");
    assert_eq!(
        headless.model.screen_new_worktree_path(),
        Some(
            repo.parent()
                .unwrap()
                .join("worktrees")
                .join("made")
                .join("next")
        )
    );
    drop(headless);

    // A detached HEAD leaves no base chosen and Create disabled.
    if !git(&repo, &["checkout", "-q", "--detach"]) {
        return;
    }
    let mut headless = screen_headless(&repo, 1280.0, 800.0, &[]);
    until_git(&mut headless, counts_ready);
    headless.model.screen_select_worktree(0);
    headless.click(picker_control_id("new-worktree"));
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        headless.render();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(headless.model.screen_new_worktree_base(), None);
    type_into(&mut headless, new_worktree_control_id("name"), "ok");
    headless.click(new_worktree_control_id("create"));
    headless.render();
    assert!(!headless.model.screen_worktree_creating());
}

// ── Recent sessions of the Open workspace screen ───────────────────────────

mod recent_sessions {
    use super::*;
    use made_app::integrations::PRODUCT;
    use made_app::recent_sessions_view::{
        session_confirm_id, session_filter_id, session_list_id, session_row_height, session_row_id,
        session_trash_id,
    };
    use made_app::ui::side_switch_id;
    use made_remote::sessions::{
        ActiveList, ActiveSession, ActiveStatus, DirectoryState, SessionList, SessionProgram,
        SessionRecord, SourceFailure,
    };

    const SIZES: [(f32, f32); 4] = [
        (1280.0, 800.0),
        (900.0, 600.0),
        (1920.0, 1200.0),
        (720.0, 480.0),
    ];

    fn session(index: usize, program: SessionProgram, title: &str) -> SessionRecord {
        SessionRecord {
            program,
            id: format!("session-{index}"),
            title: Some(title.to_owned()),
            directory: "/home/me/repos/made".to_owned(),
            directory_state: DirectoryState::Ready,
            branch: Some("main".to_owned()),
            created_ms: None,
            updated_ms: 1_000_000_000 - index as i64,
        }
    }

    fn sessions(records: Vec<SessionRecord>) -> SessionList {
        SessionList {
            now_ms: 1_000_000_000,
            home: Some("/home/me".to_owned()),
            records,
            truncated: false,
            failures: Vec::new(),
        }
    }

    fn five() -> SessionList {
        sessions(vec![
            session(0, SessionProgram::Claude, "Alpha"),
            session(1, SessionProgram::Codex, "Bravo"),
            session(2, SessionProgram::OpenCode, "Charlie"),
            session(3, SessionProgram::Grok, "Delta"),
            session(4, SessionProgram::Antigravity, "Echo"),
        ])
    }

    fn screen(start: &Path, (width, height): (f32, f32), list: SessionList) -> Headless {
        let mut headless = screen_headless(start, width, height, PRODUCT);
        headless.model.hold_local_sessions(list);
        headless.render();
        headless.render();
        headless
    }

    fn focused(headless: &Headless) -> Option<egui::Id> {
        headless.ctx.memory(|memory| memory.focused())
    }

    fn selection(headless: &Headless) -> Option<usize> {
        headless.model.screen_sessions().unwrap().selection()
    }

    fn card(width: f32) -> (f32, f32) {
        let (margin, _) = made_app::ui::open_workspace_card_margins(width < 900.0);
        (margin + 1.0, width - margin - 1.0)
    }

    #[test]
    fn the_wide_card_is_two_equal_halves() {
        if isolated("recent_sessions::the_wide_card_is_two_equal_halves") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        for size in [(1280.0, 800.0), (900.0, 600.0), (1920.0, 1200.0)] {
            let mut headless = screen(temp.path(), size, five());
            let output = headless.render();
            let (left, right) = card(size.0);
            let middle = (left + right) / 2.0;
            let tree = headless.response(picker_list_id()).rect;
            let list = headless.response(session_list_id()).rect;
            assert!(tree.right() <= middle && middle <= list.left(), "{size:?}");
            assert!(
                (tree.width() - list.width()).abs() <= 1.5,
                "{size:?}: {tree:?} {list:?}"
            );
            assert!(
                (tree.top() - list.top()).abs() < 0.5,
                "{size:?}: one header height"
            );
            for (index, title) in ["Alpha", "Bravo", "Charlie", "Delta", "Echo"]
                .into_iter()
                .enumerate()
            {
                let row = headless.response(session_row_id(index)).rect;
                assert_eq!(row.height(), session_row_height(false));
                assert!(list.contains_rect(row), "{size:?}");
                let shown = text_in_rect(&output, row);
                for part in [title, "now", "~/repos/made", "main"] {
                    assert!(shown.contains(part), "{size:?} {part}: {shown}");
                }
            }
            for (text, size) in all_text_sizes(&output) {
                assert!(size >= 10.0, "{text:?} is {size}px");
            }
            for id in [picker_control_id("refresh-sessions"), session_filter_id()] {
                assert!(headless.response(id).rect.right() <= right);
            }
            let refresh = headless
                .response(picker_control_id("refresh-sessions"))
                .rect;
            assert!(refresh.width() >= 24.0 && refresh.height() >= 24.0);
        }
    }

    #[test]
    fn row_text_shortens_without_overlap() {
        if isolated("recent_sessions::row_text_shortens_without_overlap") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let mut long = session(0, SessionProgram::Codex, &"Title ".repeat(50));
        long.directory = format!("/home/me/{}", "folder/".repeat(28));
        long.branch = Some(format!("branch-{}", "x".repeat(93)));
        let mut bare = session(1, SessionProgram::Codex, "Bare");
        bare.branch = None;
        bare.title = None;
        for size in SIZES {
            let mut headless = screen(
                temp.path(),
                size,
                sessions(vec![long.clone(), bare.clone()]),
            );
            headless.model.screen_show_sessions(true);
            headless.render();
            let output = headless.render();
            let row = headless.response(session_row_id(0)).rect;
            let inside = |needle: &str| -> egui::Rect {
                text_rects(&output, needle, size.1)
                    .into_iter()
                    .find(|rect| row.contains(rect.center()))
                    .unwrap_or_else(|| panic!("{size:?}: {needle}"))
            };
            let (title, age) = (inside("Title"), inside("now"));
            let (folder, branch) = (inside("~/folder"), inside("branch-"));
            assert!(title.right() < age.left(), "{size:?}: {title:?} {age:?}");
            assert!(
                folder.right() < branch.left(),
                "{size:?}: {folder:?} {branch:?}"
            );
            assert!(title.bottom() <= folder.top() + 1.0, "{size:?}: two lines");
            assert!(branch.width() <= 0.4 * row.width(), "{size:?}");
            for part in [title, age, folder, branch] {
                assert!(row.contains_rect(part), "{size:?}: {part:?} in {row:?}");
            }
            let second = text_in_rect(&output, headless.response(session_row_id(1)).rect);
            assert!(second.contains("Untitled session"), "{second}");
            assert!(!second.contains("main"), "{second}");
        }
        let mut headless = screen(temp.path(), SIZES[0], sessions(vec![long.clone()]));
        let tooltip = output_text(&headless.hover_until_text(session_row_id(0), &long.directory));
        assert!(tooltip.contains(&long.directory), "{tooltip}");
        assert!(
            tooltip.contains(long.branch.as_deref().unwrap()),
            "{tooltip}"
        );
    }

    #[test]
    fn the_filter_uses_escape_itself_and_down_goes_to_the_list() {
        if isolated("recent_sessions::the_filter_uses_escape_itself_and_down_goes_to_the_list") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let mut headless = screen(temp.path(), SIZES[0], five());
        headless.focus(session_filter_id());
        headless.render_events(vec![egui::Event::Text("made codex".to_owned())]);
        let output = headless.render();
        assert_eq!(headless.model.screen_sessions().unwrap().len(), 1);
        assert!(output_text(&output).contains("Bravo"));
        headless.render_events(vec![egui::Event::Text("zzz".to_owned())]);
        let shown = output_text(&headless.render());
        assert!(
            shown.contains("No sessions match “made codexzzz”"),
            "{shown}"
        );
        headless.press_key(egui::Key::Enter);
        headless.render();
        assert_eq!(focused(&headless), Some(session_filter_id()));

        headless.press_key(egui::Key::Escape);
        headless.render();
        assert_eq!(headless.model.screen_sessions().unwrap().filter(), "");
        assert_eq!(headless.model.screen_sessions().unwrap().len(), 5);
        assert_eq!(focused(&headless), Some(session_filter_id()));
        headless.press_key(egui::Key::ArrowDown);
        headless.render();
        assert_eq!(focused(&headless), Some(session_list_id()));
        assert_eq!(selection(&headless), Some(0));

        headless.focus(session_filter_id());
        headless.press_key(egui::Key::Escape);
        headless.render();
        assert_ne!(focused(&headless), Some(session_filter_id()));
        assert!(headless.model.is_picker(), "the screen is still open");
    }

    #[test]
    fn the_keyboard_reaches_every_session_and_opens_one() {
        if isolated("recent_sessions::the_keyboard_reaches_every_session_and_opens_one") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let folder = fs::canonicalize(temp.path()).unwrap();
        let mut list = sessions(
            (0..60)
                .map(|index| {
                    let mut session = session(index, SessionProgram::OpenCode, "Title");
                    session.directory = folder.display().to_string();
                    session
                })
                .collect(),
        );
        list.truncated = true;
        let mut headless = screen(temp.path(), SIZES[0], list);
        headless.focus(launch_id(LaunchKind::Terminal));
        let mut order = Vec::new();
        for _ in 0..12 {
            headless.press_key(egui::Key::Tab);
            headless.render();
            order.extend(focused(&headless));
        }
        let at = |id: egui::Id| order.iter().position(|other| *other == id).unwrap();
        let stops = [
            session_filter_id(),
            picker_control_id("refresh-sessions"),
            session_list_id(),
            session_trash_id(0),
            picker_control_id("close"),
        ]
        .map(at);
        assert!(
            stops.windows(2).all(|pair| pair[0] + 1 == pair[1]),
            "{stops:?}"
        );

        headless.focus(session_list_id());
        headless.render();
        assert_eq!(selection(&headless), Some(0), "focus is always visible");
        for (key, expected) in [
            (egui::Key::ArrowDown, 1),
            (egui::Key::End, 59),
            (egui::Key::ArrowUp, 58),
            (egui::Key::End, 59),
            (egui::Key::Home, 0),
            (egui::Key::PageUp, 0),
        ] {
            headless.press_key(key);
            let output = headless.render();
            assert_eq!(selection(&headless), Some(expected), "{key:?}");
            let list = headless.response(session_list_id()).rect;
            let row = headless.response(session_row_id(expected)).rect;
            assert!(list.expand(0.5).contains_rect(row), "{key:?}: in view");
            if expected == 59 {
                assert!(output_text(&output).contains("Showing the 200 most recent sessions"));
            }
        }
        headless.press_key(egui::Key::PageDown);
        headless.render();
        assert!(selection(&headless).unwrap() > 5);
        assert_eq!(headless.model.workspace_count(), 0);
        headless.press_key(egui::Key::Enter);
        // Only Unix has a stand-in `opencode` to start.
        if cfg!(unix) {
            headless.pump_until(|model| model.workspace_count() == 1);
            assert!(!headless.model.is_picker());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_session_open_in_a_tab_is_deleted_with_its_tab() {
        if isolated("recent_sessions::a_session_open_in_a_tab_is_deleted_with_its_tab") {
            return;
        }
        // The stand-in must keep running for its tab to have the session open.
        let bin = Path::new(&std::env::var_os("HOME").unwrap()).join("bin/opencode");
        fs::write(bin, "#!/bin/sh\nexec sleep 60\n").unwrap();
        let temp = tempfile::tempdir().unwrap();
        let folder = fs::canonicalize(temp.path()).unwrap();
        let mut list = sessions(vec![
            session(0, SessionProgram::OpenCode, "Other"),
            session(1, SessionProgram::OpenCode, "In a tab"),
        ]);
        for record in &mut list.records {
            record.directory = folder.display().to_string();
        }
        let mut headless = screen(temp.path(), SIZES[0], list);
        headless.model.screen_open_session(1);
        headless.pump_until(|model| model.workspace_count() == 1);
        headless.model.begin_new_workspace();
        headless.render();
        headless.render();
        // It is the first row now, as an active one.
        assert!(headless.model.screen_ask_delete_session(0));
        headless.render();
        let shown = output_text(&headless.render());
        assert!(shown.contains("Stop and delete “In a tab”?"), "{shown}");
        headless.model.screen_answer_delete_session(false);
        headless.render();
        assert_eq!(headless.model.workspace_count(), 1, "the x stops nothing");
        assert!(headless.model.screen_ask_delete_session(0));
        headless.model.screen_answer_delete_session(true);
        assert_eq!(headless.model.workspace_count(), 0, "its tab closed");
        assert!(headless.model.is_picker(), "the screen stays");
        headless.render();
        headless.render();
        let left = headless.model.screen_sessions().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left.row(0).unwrap().title, "Other");
        assert_eq!(headless.model.screen_launch_error(), None);
    }

    fn active(id: usize, program: SessionProgram, status: ActiveStatus) -> ActiveSession {
        ActiveSession {
            program,
            id: format!("session-{id}"),
            attach: None,
            background: false,
            title: None,
            directory: None,
            directory_state: None,
            status,
            since_ms: None,
        }
    }

    fn reported(sessions: Vec<ActiveSession>) -> ActiveList {
        ActiveList {
            now_ms: 1_000_000_000,
            sessions,
            failures: Vec::new(),
        }
    }

    #[test]
    fn active_sessions_show_first_with_their_status() {
        if isolated("recent_sessions::active_sessions_show_first_with_their_status") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        for size in SIZES {
            let mut headless = screen(temp.path(), size, five());
            headless.model.screen_show_sessions(true);
            headless.render();
            let shown = output_text(&headless.render());
            assert!(!shown.contains("Active sessions"), "{size:?}: {shown}");
            let mut background = active(3, SessionProgram::Grok, ActiveStatus::Running);
            background.background = true;
            headless.model.hold_active_sessions(reported(vec![
                active(1, SessionProgram::Codex, ActiveStatus::Idle),
                background,
                active(4, SessionProgram::Antigravity, ActiveStatus::Attention),
            ]));
            headless.render();
            headless.render();
            let output = headless.render();
            let list = headless.response(session_list_id()).rect;
            let rows: Vec<_> = (0..5)
                .filter_map(|index| headless.ctx.read_response(session_row_id(index)))
                .map(|response| response.rect)
                .collect();
            let words = [
                ("Echo", "Needs attention"),
                ("Delta", "Running"),
                ("Bravo", "Idle"),
                ("Alpha", "now"),
                ("Charlie", "now"),
            ];
            assert!(rows.len() >= 3, "{size:?}: {}", rows.len());
            for (row, (title, word)) in rows.iter().zip(words) {
                if !list.contains_rect(*row) {
                    continue;
                }
                let text = text_in_rect(&output, *row);
                assert!(
                    text.contains(title) && text.contains(word),
                    "{size:?}: {text}"
                );
            }
            let heading = |text: &str| {
                text_rects(&output, text, size.1)
                    .into_iter()
                    .find(|rect| list.contains_rect(*rect))
            };
            let first = heading("Active sessions").expect("the first heading");
            assert!(first.bottom() <= rows[0].top(), "{size:?}");
            if let (Some(second), Some(next)) = (heading("Recent sessions"), rows.get(3)) {
                assert!(rows[2].bottom() <= second.top() && second.bottom() <= next.top());
            }
            for (text, size) in all_text_sizes(&output) {
                assert!(size >= 10.0, "{text:?} is {size}px");
            }

            // Only what Made can stop has the trash, which leaves the dot.
            hover(&mut headless, rows[0].center());
            headless.render();
            assert!(headless.ctx.read_response(session_trash_id(0)).is_none());
            hover(&mut headless, rows[1].center());
            std::thread::sleep(Duration::from_millis(200));
            headless.render();
            headless.render();
            let trash = headless.response(session_trash_id(1)).rect;
            assert!(rows[1].contains_rect(trash), "{size:?}");

            // One that runs elsewhere opens nothing.
            headless.model.screen_open_session(0);
            headless.render();
            assert_eq!(headless.model.workspace_count(), 0);
            assert!(headless.model.is_picker());
        }
        let mut headless = screen(temp.path(), SIZES[0], five());
        headless.model.hold_active_sessions(reported(vec![active(
            1,
            SessionProgram::Codex,
            ActiveStatus::Running,
        )]));
        headless.render();
        headless.render();
        let tooltip =
            output_text(&headless.hover_until_text(session_row_id(0), "Running outside Made"));
        assert!(tooltip.contains("Running outside Made"), "{tooltip}");
        // The keys cross the headings.
        headless.focus(session_list_id());
        headless.render();
        for expected in 1..5 {
            headless.press_key(egui::Key::ArrowDown);
            headless.render();
            assert_eq!(selection(&headless), Some(expected));
        }
    }

    #[test]
    fn a_session_that_starts_running_after_the_question_is_not_deleted() {
        if isolated(
            "recent_sessions::a_session_that_starts_running_after_the_question_is_not_deleted",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let mut headless = screen(temp.path(), SIZES[0], five());
        assert!(headless.model.screen_ask_delete_session(1));
        headless.render();
        let mut running = active(1, SessionProgram::Codex, ActiveStatus::Running);
        running.background = true;
        headless.model.hold_active_sessions(reported(vec![running]));
        headless.render();
        headless.render();
        headless.model.screen_answer_delete_session(true);
        headless.render();
        let error = headless.model.screen_launch_error().expect("a reason");
        assert!(error.contains("it is running"), "{error}");
        assert_eq!(headless.model.screen_sessions().unwrap().len(), 5);
    }

    #[test]
    fn a_double_click_opens_one_tab_and_an_unreadable_folder_none() {
        if isolated("recent_sessions::a_double_click_opens_one_tab_and_an_unreadable_folder_none") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let folder = fs::canonicalize(temp.path()).unwrap();
        let mut denied = session(0, SessionProgram::OpenCode, "Denied");
        denied.directory_state = DirectoryState::Unreadable;
        let mut ready = session(1, SessionProgram::OpenCode, "Ready");
        ready.directory = folder.display().to_string();
        let mut headless = screen(temp.path(), SIZES[0], sessions(vec![denied, ready]));
        let row = headless.response(session_row_id(0)).rect;
        let shown = text_in_rect(&headless.render(), row);
        assert!(
            shown.contains("Folder is not readable") && !shown.contains("main"),
            "{shown}"
        );
        headless.click(session_row_id(0));
        headless.press_key(egui::Key::Enter);
        headless.render();
        assert!(headless.model.is_picker());
        assert!(!headless.model.start_pending());
        assert!(headless.model.screen_visible_notices().is_empty());

        let at = headless.response(session_row_id(1)).rect.center();
        headless.render_events(vec![
            egui::Event::PointerMoved(at),
            pointer_button(at, true),
            pointer_button(at, false),
            pointer_button(at, true),
            pointer_button(at, false),
        ]);
        // Only Unix has a stand-in `opencode` to start.
        if cfg!(unix) {
            headless.pump_until(|model| model.workspace_count() > 0);
        }
        for _ in 0..5 {
            headless.render();
        }
        assert_eq!(headless.model.workspace_count(), usize::from(cfg!(unix)));
    }

    #[test]
    fn a_missing_folder_is_marked_in_a_row_that_still_opens() {
        if isolated("recent_sessions::a_missing_folder_is_marked_in_a_row_that_still_opens") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let mut gone = session(0, SessionProgram::OpenCode, "Gone");
        gone.directory = temp.path().join("gone").display().to_string();
        gone.directory_state = DirectoryState::Missing;
        let ready = session(1, SessionProgram::OpenCode, "Ready");
        let mut headless = screen(temp.path(), SIZES[0], sessions(vec![gone, ready]));
        let output = headless.render();
        let color = |text: &str| {
            *super::text_colors(&output, text, SIZES[0].1)
                .first()
                .unwrap_or_else(|| panic!("{text} is painted"))
        };
        // As strong as any other row; only the folder's line is in the warning
        // color, and it says why in words too.
        assert_eq!(color("Gone"), color("Ready"));
        assert_eq!(color("Folder not found"), made_app::theme::WARNING);
        // The glyph stands before those words, so the folders stay aligned.
        let left = |text: &str| {
            super::text_rects(&output, text, SIZES[0].1)
                .first()
                .unwrap_or_else(|| panic!("{text} is painted"))
                .left()
        };
        assert_eq!(left("gone"), left("~/repos/made"));

        // The tooltip tells one fact per line. It repeats the title of the row,
        // whose shortened path can end in the folder's name as well.
        let shown = output_text(&headless.hover_until(session_row_id(0), |text| {
            text.lines().filter(|line| *line == "Gone").count() > 1
        }));
        let full = temp.path().join("gone").display().to_string();
        for fact in ["Gone", "OpenCode", &full, "Folder not found", "main"] {
            assert!(shown.lines().any(|line| line == fact), "{fact}: {shown}");
        }
        assert!(headless
            .model
            .screen_sessions()
            .unwrap()
            .row(0)
            .unwrap()
            .description()
            .contains("Folder not found"));
        headless.click(session_row_id(0));
        // Only Unix has a stand-in `opencode` to start.
        if cfg!(unix) {
            headless.pump_until(|model| model.workspace_count() > 0);
        }
        assert_eq!(headless.model.workspace_count(), usize::from(cfg!(unix)));
    }

    #[test]
    fn failures_are_named_only_on_the_sessions_side() {
        if isolated("recent_sessions::failures_are_named_only_on_the_sessions_side") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let mut partial = five();
        partial.failures = vec![(SessionProgram::Codex, SourceFailure::UnrecognizedFormat)];
        let mut nothing = partial.clone();
        nothing.records.clear();
        for (list, rows) in [(partial, true), (nothing, false)] {
            let mut headless = screen(temp.path(), SIZES[0], list);
            let shown = output_text(&headless.render());
            assert!(
                shown.contains("Could not read sessions from Codex"),
                "{shown}"
            );
            assert_eq!(shown.contains("Alpha"), rows);
            assert!(!shown.contains("No recent sessions"), "{shown}");
            assert!(headless.model.screen_visible_notices().is_empty());
            let line = headless.response(picker_control_id("sessions-failed")).rect;
            if rows {
                let list = headless.response(session_list_id()).rect;
                assert!(list.bottom() <= line.top(), "below the rows");
            }
        }
    }

    #[test]
    fn the_compact_card_shows_one_side_at_a_time() {
        if isolated("recent_sessions::the_compact_card_shows_one_side_at_a_time") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("child")).unwrap();
        let mut headless = screen(temp.path(), SIZES[3], five());
        let shown = output_text(&headless.render());
        assert!(
            shown.contains("child") && !shown.contains("Alpha"),
            "{shown}"
        );
        let switch = headless.response(side_switch_id(true)).rect;
        assert_eq!(switch.height(), 24.0);
        let host = headless.response(made_app::ui::open_workspace_host_id(HostId::Local));
        assert!(switch.bottom() <= host.rect.top(), "in the brand row");

        // By keyboard: the arrow moves to the other segment, Enter shows it.
        headless.focus(side_switch_id(false));
        headless.press_key(egui::Key::ArrowRight);
        headless.render();
        assert_eq!(focused(&headless), Some(side_switch_id(true)));
        headless.press_key(egui::Key::Enter);
        let shown = output_text(&headless.render());
        assert!(
            shown.contains("Alpha") && !shown.contains("child"),
            "{shown}"
        );
        headless.press_key(egui::Key::Tab);
        headless.render();
        assert_eq!(
            focused(&headless),
            Some(made_app::ui::open_workspace_host_id(HostId::Local))
        );

        // No key acts on the hidden side.
        let folder = headless.model.screen_selection();
        headless
            .ctx
            .memory_mut(|memory| memory.surrender_focus(memory.focused().unwrap()));
        headless.press_key_with_modifiers(egui::Key::Enter, egui::Modifiers::COMMAND);
        headless.press_key(egui::Key::ArrowDown);
        headless.press_key(egui::Key::Backspace);
        headless.render();
        assert!(headless.model.is_picker() && !headless.model.start_pending());
        assert_eq!(headless.model.screen_selection(), folder);

        // The filter and the chosen side survive switching and resizing.
        headless.focus(session_filter_id());
        headless.render_events(vec![egui::Event::Text("codex".to_owned())]);
        headless.click(side_switch_id(false));
        assert!(output_text(&headless.render()).contains("child"));
        headless.click(side_switch_id(true));
        assert!(output_text(&headless.render()).contains("Bravo"));
        headless.width = 1280.0;
        headless.height = 800.0;
        let shown = output_text(&headless.render());
        assert!(
            shown.contains("Bravo") && shown.contains("child"),
            "{shown}"
        );
        headless.width = 720.0;
        headless.height = 480.0;
        let shown = output_text(&headless.render());
        assert!(
            shown.contains("Bravo") && !shown.contains("child"),
            "{shown}"
        );
    }

    #[test]
    fn a_hovered_session_offers_its_trash_and_confirms_in_the_row() {
        if isolated("recent_sessions::a_hovered_session_offers_its_trash_and_confirms_in_the_row") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        for size in SIZES {
            let mut list = five();
            // One whose folder is gone can be deleted too.
            list.records[1].directory_state = DirectoryState::Missing;
            let mut headless = screen(temp.path(), size, list);
            headless.model.screen_show_sessions(true);
            headless.render();
            let absent = |headless: &Headless, index| {
                headless
                    .ctx
                    .read_response(session_trash_id(index))
                    .is_none()
            };
            assert!(absent(&headless, 1), "{size:?}: no trash at rest");
            let row = headless.response(session_row_id(1)).rect;
            let title = |output: &egui::FullOutput| {
                text_rects(output, "Bravo", size.1)
                    .into_iter()
                    .find(|rect| row.contains(rect.center()))
                    .unwrap()
            };
            let before = title(&headless.render());
            hover(&mut headless, row.center());
            std::thread::sleep(Duration::from_millis(200));
            headless.render();
            let output = headless.render();
            assert_eq!(title(&output), before, "{size:?}: the title stays");
            let trash = headless.response(session_trash_id(1)).rect;
            assert!(row.contains_rect(trash), "{size:?}: {trash:?} in {row:?}");
            assert!(trash.width() >= 24.0 && trash.height() >= 24.0);
            assert!((trash.center().y - row.center().y).abs() < 0.6);
            for part in ["~/repos", "Folder not found"] {
                for rect in text_rects(&output, part, size.1) {
                    assert!(!rect.intersects(trash), "{size:?}: {part}");
                }
            }
            assert!(absent(&headless, 0), "{size:?}: only the row pointed at");

            // The trash asks, and the row opens nothing meanwhile.
            headless.click(session_trash_id(1));
            let output = headless.render();
            assert!(headless.model.screen_session_confirming());
            let question = *text_rects(&output, "Delete “Bravo”?", size.1)
                .first()
                .expect("the question is painted");
            let check = headless.response(session_confirm_id("confirm")).rect;
            let cancel = headless.response(session_confirm_id("cancel")).rect;
            assert!((check.left() - question.right() - 8.0).abs() < 1.5);
            assert!(check.right() <= cancel.left() && row.contains_rect(check.union(cancel)));
            assert_eq!(focused(&headless), Some(session_confirm_id("confirm")));

            // Neither does Enter with the keyboard back on the list.
            headless.focus(session_list_id());
            headless.press_key(egui::Key::Enter);
            headless.render();
            assert!(headless.model.screen_session_confirming());
            assert_eq!(headless.model.workspace_count(), 0);

            // The x and Escape give the keyboard back, and the screen stays.
            headless.click(session_confirm_id("cancel"));
            headless.render();
            assert!(!headless.model.screen_session_confirming());
            assert_eq!(focused(&headless), Some(session_list_id()));
            assert_eq!(selection(&headless), Some(1));
            headless.press_key(egui::Key::Delete);
            headless.render();
            assert!(headless.model.screen_session_confirming());
            headless.escape_down();
            headless.render();
            assert!(!headless.model.screen_session_confirming());
            assert!(headless.model.is_picker());
            assert_eq!(headless.model.screen_sessions().unwrap().len(), 5);

            // The check deletes that session alone; the next row takes over.
            headless.press_key(egui::Key::Delete);
            headless.render();
            let_the_confirmation_arm(&mut headless);
            headless.click(session_confirm_id("confirm"));
            headless.render();
            let shown = output_text(&headless.render());
            assert!(!shown.contains("Bravo"), "{shown}");
            for kept in ["Alpha", "Charlie", "Delta", "Echo"] {
                assert!(shown.contains(kept), "{size:?} {kept}: {shown}");
            }
            assert_eq!(selection(&headless), Some(1));
            assert_eq!(focused(&headless), Some(session_list_id()));
            assert_eq!(headless.model.screen_launch_error(), None);
            assert_eq!(headless.model.workspace_count(), 0);
        }
    }

    #[test]
    fn the_last_match_deleted_leaves_the_keyboard_to_the_filter() {
        if isolated("recent_sessions::the_last_match_deleted_leaves_the_keyboard_to_the_filter") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let mut headless = screen(temp.path(), SIZES[0], five());
        let filter = |headless: &mut Headless, text: &str| {
            let sessions = headless.model.screen_sessions_mut().unwrap();
            sessions.set_filter(text);
        };
        filter(&mut headless, "bravo");
        headless.render();
        assert!(headless.model.screen_ask_delete_session(0));
        headless.model.screen_answer_delete_session(true);
        headless.render();
        headless.render();
        headless.focus(session_filter_id());
        filter(&mut headless, "");
        headless.render();
        headless.render();
        assert_eq!(headless.model.screen_sessions().unwrap().len(), 4);
        assert_eq!(focused(&headless), Some(session_filter_id()));
    }

    #[test]
    fn escape_ignores_a_question_on_the_side_that_is_hidden() {
        if isolated("recent_sessions::escape_ignores_a_question_on_the_side_that_is_hidden") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let mut headless = screen(temp.path(), (720.0, 480.0), five());
        open_workspace(&mut headless.model, temp.path());
        headless.model.begin_new_workspace();
        headless.render();
        headless.model.screen_show_sessions(true);
        headless.render();
        assert!(headless.model.screen_ask_delete_session(1));
        headless.render();
        headless.model.screen_show_sessions(false);
        headless.render();
        headless.escape_down();
        headless.render();
        assert!(!headless.model.is_picker(), "Escape closes the screen");
        assert!(!headless.model.screen_session_confirming());
    }

    #[test]
    fn a_question_ends_when_its_row_leaves_the_list() {
        if isolated("recent_sessions::a_question_ends_when_its_row_leaves_the_list") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let mut headless = screen(temp.path(), SIZES[0], five());
        assert!(headless.model.screen_ask_delete_session(1));
        headless.render();
        headless
            .model
            .screen_sessions_mut()
            .unwrap()
            .set_filter("alpha");
        headless.render();
        assert!(!headless.model.screen_session_confirming());
        headless.model.screen_answer_delete_session(true);
        headless.model.screen_sessions_mut().unwrap().set_filter("");
        headless.render();
        assert_eq!(headless.model.screen_sessions().unwrap().len(), 5);
    }

    #[test]
    fn without_an_agent_the_folder_side_takes_the_whole_card() {
        if isolated("recent_sessions::without_an_agent_the_folder_side_takes_the_whole_card") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        for size in SIZES {
            let mut headless = screen_headless(temp.path(), size.0, size.1, &[]);
            headless.model.hold_local_sessions(five());
            headless.model.screen_show_sessions(true);
            headless.render();
            let shown = output_text(&headless.render());
            for absent in ["Recent sessions", "Alpha", "No supported agent"] {
                assert!(!shown.contains(absent), "{size:?}: {shown}");
            }
            let (left, right) = card(size.0);
            let tree = headless.response(picker_list_id()).rect;
            assert!(
                tree.left() - left < 16.0 && right - tree.right() < 16.0,
                "{size:?}: {tree:?}"
            );
            for id in [
                session_filter_id(),
                session_list_id(),
                side_switch_id(true),
                picker_control_id("refresh-sessions"),
            ] {
                assert!(headless.ctx.read_response(id).is_none(), "{size:?}");
            }
            headless.focus(launch_id(LaunchKind::Terminal));
            headless.press_key(egui::Key::Tab);
            headless.render();
            assert_eq!(focused(&headless), Some(picker_control_id("close")));
            headless
                .ctx
                .memory_mut(|memory| memory.surrender_focus(picker_control_id("close")));
            headless.press_key_with_modifiers(egui::Key::Enter, egui::Modifiers::COMMAND);
            headless.pump_until(|model| model.workspace_count() == 1);
        }
    }

    #[test]
    fn six_launch_buttons_fit_the_folder_side() {
        if isolated("recent_sessions::six_launch_buttons_fit_the_folder_side") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let Some(repo) = repo_with_worktrees(temp.path()) else {
            return;
        };
        for size in [
            (1280.0, 800.0),
            (900.0, 600.0),
            (900.0, 480.0),
            (1920.0, 1200.0),
            (720.0, 480.0),
            (480.0, 480.0),
        ] {
            let mut headless = screen(temp.path(), size, five());
            let kinds: Vec<LaunchKind> = headless
                .model
                .open_workspace()
                .unwrap()
                .launch_buttons()
                .iter()
                .map(|button| button.kind)
                .collect();
            assert_eq!(kinds.len(), 6);
            let rects = |headless: &Headless| -> Vec<egui::Rect> {
                kinds
                    .iter()
                    .map(|kind| headless.response(launch_id(*kind)).rect)
                    .collect()
            };
            let before = rects(&headless);
            let (left, right) = card(size.0);
            let right = if size.0 < 900.0 {
                right
            } else {
                (left + right) / 2.0
            };
            for (index, rect) in before.iter().enumerate() {
                assert!(
                    rect.left() >= left && rect.right() <= right,
                    "{size:?}: {rect:?}"
                );
                assert!(rect.width() >= 24.0 && rect.height() >= 24.0, "{size:?}");
                assert!(rect.bottom() <= size.1, "{size:?}");
                assert!(
                    before[..index].iter().all(|other| !other.intersects(*rect)),
                    "{size:?}: no overlap"
                );
            }
            let lines = before
                .iter()
                .filter(|rect| (rect.top() - before[0].top()).abs() < 0.5)
                .count();
            assert!(
                lines == 6 || lines == 3,
                "{size:?}: one line or two halves, {lines}"
            );
            let tree = headless.response(picker_list_id()).rect;
            assert!(tree.height() >= 4.0 * 24.0, "{size:?}: {tree:?}");

            // The buttons keep their form in a repository and with its form open.
            headless
                .model
                .screen_navigate(repo.to_str().unwrap())
                .unwrap();
            until_git(&mut headless, |open| open.worktrees_shown());
            let widths = |rects: &[egui::Rect]| -> Vec<f32> {
                rects.iter().map(|rect| rect.width()).collect()
            };
            assert_eq!(rects(&headless), before, "{size:?}: worktrees");
            headless.model.screen_toggle_new_worktree();
            headless.render();
            headless.render();
            assert_eq!(widths(&rects(&headless)), widths(&before), "{size:?}: form");
        }
    }
}
