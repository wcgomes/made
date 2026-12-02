//! RE-03: output of a hidden local tab keeps being consumed but does not
//! drive the window, and switching to the tab shows its latest output on the
//! first frame.
//!
//! The producer is a POSIX shell loop typed into the tab, so this is Unix-only.
#![cfg(unix)]

#[allow(dead_code)] // shared by every app-level test binary; each uses a part
mod app_harness;
#[allow(dead_code)] // shared by the idle test binaries; each uses a part
mod idle_harness;
mod private_home;
mod support;

use std::time::Duration;

use eframe::egui;
use made_app::app::WorkspaceId;
use made_app::diagnostics::DiagnosticLog;

use app_harness::{isolated, AppHarness};
use idle_harness::IdleApp;

const IDLE: Duration = Duration::from_secs(10);
/// Hidden output is drained at least every 300 ms; the test allows a little
/// more for scheduling.
const DRAIN_WINDOW: Duration = Duration::from_millis(500);

fn shell(app: &mut AppHarness, id: WorkspaceId, command: &str) {
    let mut log = DiagnosticLog::new();
    let terminal = app
        .model
        .workspace_mut(id)
        .and_then(|workbench| workbench.terminal_mut())
        .expect("terminal");
    for ch in command.chars().chain(['\r']) {
        terminal.send_key(
            made_terminal::Key::Char(ch),
            made_terminal::Modifiers::default(),
            &mut log,
        );
    }
}

fn hidden_bytes(app: &IdleApp, id: WorkspaceId) -> u64 {
    app.app
        .workbench(id)
        .terminal()
        .map_or(0, made_app::TerminalPane::output_bytes)
}

fn grid_paints(app: &IdleApp, id: WorkspaceId) -> u64 {
    app.app
        .workbench(id)
        .terminal()
        .map_or(0, made_app::TerminalPane::grid_paint_count)
}

/// Every glyph the frame painted, without the separators between shapes.
fn painted(output: &egui::FullOutput) -> String {
    fn visit(shape: &egui::Shape, text: &mut String) {
        match shape {
            egui::Shape::Text(text_shape) => text.push_str(&text_shape.galley.job.text),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, text)),
            _ => {}
        }
    }
    let mut text = String::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut text);
    }
    text
}

#[test]
fn a_busy_hidden_local_tab_does_not_drive_the_window() {
    if isolated("a_busy_hidden_local_tab_does_not_drive_the_window") {
        return;
    }
    let busy_root = tempfile::tempdir().unwrap();
    let idle_root = tempfile::tempdir().unwrap();
    let mut app = AppHarness::empty(1200.0, 800.0);
    app.window_focused = Some(false);
    let busy = app.open_workspace(busy_root.path());
    app.wait_ready(busy);
    // Prints for twelve seconds (longer than the measured window), then
    // marks the end. Backpressure may slow it; nothing here depends on how
    // many lines it manages.
    shell(
        &mut app,
        busy,
        "end=$(( $(date +%s) + 12 )); i=0; while [ $(date +%s) -lt $end ]; do i=$((i+1)); echo line $i; done; echo HIDDEN-END-MARK",
    );
    let idle = app.open_workspace(idle_root.path());
    app.wait_ready(idle);
    assert!(app.model.workspace(busy).is_some_and(|w| !w.is_visible()));
    let mut app = IdleApp::new(app);
    let paints_before = grid_paints(&app, busy);

    let mut frames = 0;
    let mut last = String::new();
    let mut stalls = Vec::new();
    let mut consumed = hidden_bytes(&app, busy);
    let windows = (IDLE.as_millis() / DRAIN_WINDOW.as_millis()) as usize;
    for window in 0..windows {
        let report = app.run_idle(DRAIN_WINDOW);
        frames += report.frames;
        last = report.summary();
        let now = hidden_bytes(&app, busy);
        if now == consumed {
            stalls.push(window);
        }
        consumed = now;
    }

    assert!(
        frames <= 40,
        "{frames} frames in ten seconds; last window: {last}"
    );
    assert!(
        stalls.is_empty(),
        "hidden output not drained in windows {stalls:?}"
    );
    assert_eq!(
        grid_paints(&app, busy),
        paints_before,
        "hidden grid painted"
    );

    // Let the loop finish and its output drain, then switch: the first
    // frame shows the end mark.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut settled = 0;
    while settled < 2 && std::time::Instant::now() < deadline {
        app.run_idle(DRAIN_WINDOW);
        let now = hidden_bytes(&app, busy);
        settled = if now == consumed { settled + 1 } else { 0 };
        consumed = now;
    }
    assert!(app.app.model.switch_workspace(busy));
    let output = app.input(Vec::new());
    assert!(
        painted(&output).contains("HIDDEN-END-MARK"),
        "first frame after switching does not show the latest output"
    );
}
