//! RE-02: every source that can change what is shown wakes the window.
//!
//! Each test brings the app to idle (driven only by its own repaint
//! requests, see `idle_harness`), makes exactly one source deliver one
//! result and nothing else, and runs frames only as the app asks. Today the
//! app also polls every 150 ms while idle, so "the result appeared" proves
//! nothing: a poll alone would show it. A test therefore passes only when
//! both hold:
//!
//! * **Cause.** Some frame between the delivery and the frame that showed
//!   the result was requested by Made's own code (`crates/made-*`) outside
//!   the poll sites (`CADENCE_FILES`, the files whose per-frame code asks for
//!   the next frame on a timer or "while work is pending"). A worker's
//!   `request_repaint` is attributed to the worker's file. A spinner in
//!   `egui` is a poll as well and does not count.
//! * **Latency.** The result is shown within the source's own budget, with
//!   the idle app synced to just after a frame, so a poll is a full cadence
//!   away.
//!
//! Sources with no wake fail on the cause check even when the poll shows
//! the result in time.

// The delivery seams (a FIFO-blocked shell, gated git and agent scripts)
// are POSIX shell; the wake guarantees are checked on Windows by measurement.
#![cfg(unix)]

#[allow(dead_code)] // shared by every app-level test binary; each uses a part
mod app_harness;
#[allow(dead_code)] // shared by several test binaries; each uses a part
mod git_repo;
#[allow(dead_code)] // shared by the idle test binaries; each uses a part
mod idle_harness;
mod private_home;
mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use app_harness::{isolated, AppHarness};
use eframe::egui;
use git_repo::{git, repo};
use idle_harness::IdleApp;
use made_app::app::{AppModel, AppOptions, WorkspaceId};
use made_app::workspace::WorkspaceLaunch;
use made_app::Workbench;

const SETTLE: Duration = Duration::from_secs(1);
/// A source that must wake at once: shown within this after the delivery.
/// This tells a wake from a timer, not the RE-02 budget (50 ms, measured on
/// the reference machine for the evidence): the window it times includes
/// the shell or worker being scheduled on a shared runner (65 ms seen on
/// macOS CI), and it stays below the 150 ms idle poll this change removed
/// and the 250 ms renewal and attach timers, so a result that waits for a
/// timer still fails.
const IMMEDIATE: Duration = Duration::from_millis(120);
/// Debounced watcher events show within the 150 ms debounce plus a frame.
const WATCHED: Duration = Duration::from_millis(400);
/// Follow changes show within the existing session-follow budget.
const FOLLOW: Duration = Duration::from_millis(500);
/// A source that starts a process (git) before it delivers. How long that
/// takes depends on the machine (470 ms seen on macOS CI): that the result
/// came by a wake and not by a timer is told by what asked for the frame.
const SPAWNED: Duration = Duration::from_secs(3);
/// Slice of idle time run between checks of what is shown.
const STEP: Duration = Duration::from_millis(4);

/// Files whose frame code asks for the next frame on a timer or while work
/// is pending; a frame requested there is not a wake.
const CADENCE_FILES: [&str; 8] = [
    "made-app/src/workbench.rs",
    "made-app/src/app.rs",
    "made-app/src/ui.rs",
    "made-app/src/explorer_view.rs",
    "made-app/src/rendered_view.rs",
    "made-app/src/media_view.rs",
    "made-app/src/diff_view.rs",
    "made-app/src/integrations/grok/diagnostics.rs",
];

/// A frame request that is a wake: made by Made's own code outside the poll
/// sites. A spinner or animation in `egui` keeps asking for frames while
/// work is pending, which is a poll too.
fn is_wake(reason: &str) -> bool {
    reason.contains("crates/made-") && !CADENCE_FILES.iter().any(|file| reason.contains(file))
}

/// Idle app, just after one of its frames, so the next poll is far away.
fn idle(app: AppHarness) -> IdleApp {
    let mut app = IdleApp::new(app);
    app.run_idle(SETTLE);
    for _ in 0..80 {
        if app.run_idle(STEP).frames > 0 {
            break;
        }
    }
    app
}

/// Run the idle app until `shown` holds, at most `limit` after this call
/// (call it right after the delivery). Asserts that the result was shown in
/// time and that a frame outside the poll sites led to it.
#[track_caller]
fn assert_woken(
    app: &mut IdleApp,
    source: &str,
    limit: Duration,
    mut shown: impl FnMut(&mut AppHarness) -> bool,
) {
    let start = Instant::now();
    let mut reasons: Vec<String> = Vec::new();
    let mut frames = 0;
    loop {
        let report = app.run_idle(STEP);
        frames += report.frames;
        reasons.extend(report.reasons.iter().cloned());
        if report.frames > 0 && shown(&mut app.app) {
            break;
        }
        if start.elapsed() >= limit.max(Duration::from_secs(3)) * 2 {
            reasons.sort();
            reasons.dedup();
            panic!("{source}: the result never showed ({frames} frames, causes {reasons:?})");
        }
    }
    let latency = start.elapsed();
    // A worker's request made while the frame that showed the result was
    // running is reported by the frame after it: egui lists the causes of the
    // previous pass. That frame is already due, so harvest it.
    reasons.extend(app.run_idle(STEP).reasons);
    reasons.sort();
    reasons.dedup();
    // `MADE_WAKE_TRACE=<file>` appends what each test saw, for tuning budgets.
    if let Some(trace) = std::env::var_os("MADE_WAKE_TRACE") {
        use std::io::Write;
        if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(trace) {
            let _ = writeln!(
                file,
                "{source}: {frames} frames in {latency:?}, causes {reasons:?}"
            );
        }
    }
    assert!(
        reasons.iter().any(|reason| is_wake(reason)),
        "{source}: no wake: {frames} frames in {latency:?} had no request from Made's own code outside the poll sites: {reasons:?}"
    );
    assert!(
        latency <= limit,
        "{source}: shown after {latency:?}, over {limit:?} (causes {reasons:?})"
    );
}

/// Wake nothing for a while, so one source delivers into a quiet app.
fn pump_idle(app: &mut IdleApp, duration: Duration) {
    app.run_idle(duration);
}

/// A local workspace in an unfocused window with its explorer root, watcher
/// and shell ready. Not yet idle.
fn open(root: &Path) -> (AppHarness, WorkspaceId) {
    let mut app = AppHarness::empty(1200.0, 800.0);
    app.window_focused = Some(false);
    let id = app.open_workspace(root);
    app.wait_ready(id);
    app.pump_until(|app| app.explorer(id).has_watcher() && !app.explorer(id).watcher_loading());
    (app, id)
}

fn ready(root: &Path) -> (IdleApp, WorkspaceId) {
    let (app, id) = open(root);
    (idle(app), id)
}

fn explorer_mut(app: &mut AppHarness, id: WorkspaceId) -> &mut made_app::ExplorerPane {
    app.model
        .workspace_mut(id)
        .and_then(Workbench::explorer_mut)
        .expect("explorer")
}

/// A named pipe the workspace's shell blocks on, from its `.bashrc`. Writing
/// a line to it makes the shell run `then`.
fn shell_waiting_on_pipe(then: &str) -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").expect("isolated HOME"));
    let pipe = home.join("trigger");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .expect("mkfifo");
    assert!(made.success());
    fs::write(
        home.join(".bashrc"),
        format!(
            "touch \"$HOME/rc-ran\"\nexec 3<> \"{}\"\nread -r _ <&3\n{then}\n",
            pipe.display()
        ),
    )
    .unwrap();
    pipe
}

/// Wait, before the app goes idle, until the shell reads the pipe.
fn wait_for_shell(pipe: &Path) {
    let ran = pipe.with_file_name("rc-ran");
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ran.exists() {
        assert!(Instant::now() < deadline, "the shell never ran ~/.bashrc");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(100));
}

fn release(pipe: &Path) {
    fs::write(pipe, "go\n").unwrap();
}

fn output_bytes(app: &AppHarness, id: WorkspaceId) -> u64 {
    app.workbench(id)
        .terminal()
        .expect("terminal")
        .output_bytes()
}

#[test]
fn pty_output_wakes_the_window() {
    if isolated("pty_output_wakes_the_window") {
        return;
    }
    let pipe = shell_waiting_on_pipe("echo WAKE-MARK");
    let temp = tempfile::tempdir().unwrap();
    let (app, id) = open(temp.path());
    wait_for_shell(&pipe);
    let mut app = idle(app);
    let before = output_bytes(&app.app, id);
    release(&pipe);
    assert_woken(&mut app, "pty output", IMMEDIATE, |app| {
        output_bytes(app, id) > before
    });
}

#[test]
fn pty_exit_wakes_the_window() {
    if isolated("pty_exit_wakes_the_window") {
        return;
    }
    let pipe = shell_waiting_on_pipe("exit 3");
    let temp = tempfile::tempdir().unwrap();
    let (app, id) = open(temp.path());
    wait_for_shell(&pipe);
    let mut app = idle(app);
    release(&pipe);
    assert_woken(&mut app, "pty exit", IMMEDIATE, |app| {
        app.model
            .workspace(id)
            .and_then(Workbench::terminal)
            .is_some_and(|terminal| terminal.exit_status().is_some())
    });
}

#[test]
fn a_watcher_event_wakes_the_window() {
    if isolated("a_watcher_event_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut app, id) = ready(temp.path());
    let root = app.app.explorer(id).root().expect("root").to_path_buf();
    let created = root.join("created.txt");
    fs::write(&created, "new\n").unwrap();
    assert_woken(&mut app, "watcher event", WATCHED, |app| {
        explorer_mut(app, id).visible_row_paths().contains(&created)
    });
}

#[test]
fn a_file_view_load_wakes_the_window() {
    if isolated("a_file_view_load_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("note.txt"), "hello\n").unwrap();
    let (mut app, id) = ready(temp.path());
    let note = app.app.explorer(id).root().expect("root").join("note.txt");
    explorer_mut(&mut app.app, id).open_preview(note);
    app.input(Vec::new());
    assert_woken(&mut app, "file view load", WATCHED, |app| {
        app.explorer(id).preview_document().is_some()
    });
}

/// Press `key` (down and up) as input of the idle app.
fn press_in(app: &mut IdleApp, key: egui::Key) {
    for pressed in [true, false] {
        app.input(vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
    }
}

#[test]
fn a_tree_load_wakes_the_window() {
    if isolated("a_tree_load_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join("folder")).unwrap();
    fs::write(temp.path().join("folder/inner.txt"), "x\n").unwrap();
    // A folder that takes a while to list.
    for number in 0..6000 {
        fs::write(
            temp.path().join(format!("folder/entry-{number:05}.txt")),
            "",
        )
        .unwrap();
    }
    let (mut app, id) = open(temp.path());
    let folder = app.explorer(id).root().expect("root").join("folder");
    let inner = folder.join("inner.txt");
    let tree = app.explorer(id).tree_focus_id();
    app.ctx.memory_mut(|memory| memory.request_focus(tree));
    app.settle();
    let mut app = idle(app);
    press_in(&mut app, egui::Key::Home);
    for _ in 0..20 {
        if app.app.explorer(id).selected_path() == Some(folder.as_path()) {
            break;
        }
        press_in(&mut app, egui::Key::ArrowDown);
    }
    assert_eq!(app.app.explorer(id).selected_path(), Some(folder.as_path()));
    press_in(&mut app, egui::Key::ArrowRight);
    assert_woken(&mut app, "tree load", WATCHED, |app| {
        explorer_mut(app, id).visible_row_paths().contains(&inner)
    });
}

#[test]
fn a_media_load_wakes_the_window() {
    if isolated("a_media_load_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../made-explorer/tests/fixtures/media/sample.png");
    fs::copy(fixture, temp.path().join("sample.png")).unwrap();
    let (mut app, id) = ready(temp.path());
    let picture = app
        .app
        .explorer(id)
        .root()
        .expect("root")
        .join("sample.png");
    explorer_mut(&mut app.app, id).open_preview(picture);
    app.input(Vec::new());
    assert_woken(&mut app, "media load", WATCHED, |app| {
        app.explorer(id).media().is_some() && !app.explorer(id).preview_loading()
    });
}

// ---- git ----

/// A `git` that waits while `armed` names a pattern its arguments match and
/// the gate is closed, so a test decides when a git result is delivered.
struct Gate {
    dir: PathBuf,
}

impl Gate {
    fn install(temp: &Path) -> Self {
        let dir = temp.join("gate");
        fs::create_dir_all(&dir).unwrap();
        let script = temp.join("gated-git");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nD='{}'\nif [ -f \"$D/armed\" ] && [ ! -e \"$D/open\" ] && echo \"$*\" | grep -Eq \"$(cat \"$D/armed\")\"; then\n  while [ ! -e \"$D/open\" ]; do sleep 0.005; done\nfi\nexec git \"$@\"\n",
                dir.display()
            ),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::env::set_var(made_app::GIT_PROGRAM_ENV, &script);
        Self { dir }
    }

    /// From now on git calls whose arguments match `pattern` wait.
    fn arm(&self, pattern: &str) {
        let _ = fs::remove_file(self.dir.join("open"));
        fs::write(self.dir.join("armed"), pattern).unwrap();
    }

    fn release(&self) {
        fs::write(self.dir.join("open"), "").unwrap();
    }
}

fn a_repo_workspace(temp: &Path) -> PathBuf {
    repo(temp, &[("a.txt", b"one\ntwo\n"), ("b.txt", b"base\n")])
}

/// Open `root`, and wait for the git facts and the git view's undo rows.
fn open_repo(root: &Path) -> (AppHarness, WorkspaceId) {
    let (mut app, id) = open(root);
    app.pump_until(|app| app.workbench(id).worktree().is_some_and(|m| m.is_worktree));
    app.pump_until(|app| app.explorer(id).discards_ready());
    (app, id)
}

#[test]
fn a_git_status_result_wakes_the_window() {
    if isolated("a_git_status_result_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = a_repo_workspace(temp.path());
    let gate = Gate::install(temp.path());
    let (app, id) = open_repo(&root);
    let mut app = idle(app);
    gate.arm("status");
    fs::write(root.join("a.txt"), "one\nTWO\n").unwrap();
    // The watcher, the debounce and the status read run; git waits.
    pump_idle(&mut app, Duration::from_millis(900));
    assert!(app.app.explorer(id).discard_rows().is_empty(), "control");
    gate.release();
    assert_woken(&mut app, "git status", SPAWNED, |app| {
        !app.explorer(id).discard_rows().is_empty()
    });
}

#[test]
fn a_worktree_metadata_result_wakes_the_window() {
    if isolated("a_worktree_metadata_result_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = a_repo_workspace(temp.path());
    let gate = Gate::install(temp.path());
    gate.arm(".");
    let (app, id) = open(&root);
    let mut app = idle(app);
    assert!(app
        .app
        .workbench(id)
        .worktree()
        .is_none_or(|m| !m.is_worktree));
    gate.release();
    assert_woken(&mut app, "worktree metadata", SPAWNED, |app| {
        app.workbench(id).worktree().is_some_and(|m| m.is_worktree)
    });
}

/// Open the git view of `id`, so its diff and branch controls exist.
fn open_git_view(app: &mut AppHarness, id: WorkspaceId) {
    let scope = app.explorer(id).ui_scope();
    app.click(scope.with("source-control"));
    app.pump_until(|app| app.explorer(id).source_control_open());
}

#[test]
fn a_git_diff_result_wakes_the_window() {
    if isolated("a_git_diff_result_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = a_repo_workspace(temp.path());
    fs::write(root.join("a.txt"), "one\nTWO\n").unwrap();
    let gate = Gate::install(temp.path());
    let (mut app, id) = open_repo(&root);
    app.pump_until(|app| !app.explorer(id).discard_rows().is_empty());
    open_git_view(&mut app, id);
    let row = app
        .explorer(id)
        .ui_scope()
        .with((made_app::worktree::GROUP_CHANGES, 0usize));
    app.pump_until(|app| app.ctx.read_response(row).is_some());
    gate.arm("diff");
    app.click(row);
    let mut app = idle(app);
    gate.release();
    assert_woken(&mut app, "git diff", SPAWNED, |app| {
        app.explorer(id)
            .diff_view()
            .is_some_and(|diff| matches!(diff.body(), made_app::diff_view::DiffBody::Ready(_)))
    });
}

#[test]
fn a_git_branches_result_wakes_the_window() {
    if isolated("a_git_branches_result_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = a_repo_workspace(temp.path());
    git(&root, &["branch", "fix-b"]);
    let gate = Gate::install(temp.path());
    let (mut app, id) = open_repo(&root);
    open_git_view(&mut app, id);
    let head = app.explorer(id).branch_ids().head();
    app.pump_until(|app| app.ctx.read_response(head).is_some());
    gate.arm("branch|for-each-ref|show-ref");
    app.click(head);
    let mut app = idle(app);
    gate.release();
    assert_woken(&mut app, "git branches", SPAWNED, |app| {
        app.explorer(id).branch_switcher().branches().is_some()
    });
}

#[test]
fn an_open_workspace_git_result_wakes_the_window() {
    if isolated("an_open_workspace_git_result_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = a_repo_workspace(temp.path());
    let linked = temp.path().join("linked");
    git(&root, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    let gate = Gate::install(temp.path());
    let mut app = AppHarness::empty(1200.0, 800.0);
    app.window_focused = Some(false);
    app.settle();
    gate.arm(".");
    app.model.screen_navigate(root.to_str().unwrap()).unwrap();
    let mut app = idle(app);
    assert!(!app.app.model.screen_select_worktree(1), "control");
    gate.release();
    assert_woken(&mut app, "open workspace git", SPAWNED, |app| {
        app.model.screen_select_worktree(1)
    });
}

/// The Open workspace screen on `root`, git facts read.
fn screen_on(root: &Path, linked: bool) -> AppHarness {
    let mut app = AppHarness::empty(1200.0, 800.0);
    app.window_focused = Some(false);
    app.settle();
    app.model.screen_navigate(root.to_str().unwrap()).unwrap();
    if linked {
        app.pump_until(|app| app.model.screen_ask_delete_worktree(1));
    } else {
        app.pump_until(|app| {
            if !app.model.screen_new_worktree_open() {
                app.model.screen_toggle_new_worktree();
            }
            app.model.screen_new_worktree_base().is_some()
        });
    }
    app
}

#[test]
fn an_open_workspace_worktree_delete_result_wakes_the_window() {
    if isolated("an_open_workspace_worktree_delete_result_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = a_repo_workspace(temp.path());
    let linked = temp.path().join("linked");
    git(&root, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    let gate = Gate::install(temp.path());
    let mut app = screen_on(&root, true);
    gate.arm(".");
    app.model.screen_answer_delete_worktree(true);
    let mut app = idle(app);
    assert!(app.app.model.screen_worktree_deleting(), "control");
    gate.release();
    assert_woken(&mut app, "worktree delete", SPAWNED, |app| {
        !app.model.screen_worktree_deleting()
    });
}

#[test]
fn an_open_workspace_worktree_create_result_wakes_the_window() {
    if isolated("an_open_workspace_worktree_create_result_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = a_repo_workspace(temp.path());
    let gate = Gate::install(temp.path());
    let mut app = screen_on(&root, false);
    app.model.screen_set_new_worktree_name("feature-x");
    gate.arm(".");
    app.model.screen_create_worktree();
    let mut app = idle(app);
    assert!(app.app.model.screen_worktree_creating(), "control");
    gate.release();
    assert_woken(&mut app, "worktree create", SPAWNED, |app| {
        !app.model.screen_worktree_creating()
    });
}

// ---- file operation ----

#[test]
fn a_file_operation_result_wakes_the_window() {
    if isolated("a_file_operation_result_wakes_the_window") {
        return;
    }
    use made_platform::trash::TrashUsability;
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("victim.txt"), "x\n").unwrap();
    let (mut app, id) = open(temp.path());
    let open_gate = Arc::new(Mutex::new(false));
    let gate = Arc::clone(&open_gate);
    {
        let ops = explorer_mut(&mut app, id).file_ops_mut();
        ops.set_trash_probe_timeout(Duration::from_secs(60));
        ops.set_trash_usability(Arc::new(move |_| {
            while !*gate.lock().unwrap() {
                std::thread::sleep(Duration::from_millis(2));
            }
            TrashUsability::Usable
        }));
    }
    let victim = app.explorer(id).root().expect("root").join("victim.txt");
    let tree = app.explorer(id).tree_focus_id();
    app.ctx.memory_mut(|memory| memory.request_focus(tree));
    app.settle();
    let press = |app: &mut AppHarness, key: egui::Key| {
        for pressed in [true, false] {
            app.render_events(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
    };
    press(&mut app, egui::Key::Home);
    for _ in 0..50 {
        if app.explorer(id).selected_path() == Some(victim.as_path()) {
            break;
        }
        press(&mut app, egui::Key::ArrowDown);
    }
    assert_eq!(app.explorer(id).selected_path(), Some(victim.as_path()));
    press(&mut app, egui::Key::Delete);
    let probing = |app: &AppHarness| {
        app.explorer(id)
            .file_ops()
            .dialog()
            .map(made_app::explorer_file_ops::DeleteDialog::stage)
    };
    assert_eq!(
        probing(&app),
        Some(made_app::explorer_file_ops::DeleteStage::Probing),
        "control"
    );
    let mut app = idle(app);
    *open_gate.lock().unwrap() = true;
    assert_woken(&mut app, "file operation", IMMEDIATE, |app| {
        probing(app) == Some(made_app::explorer_file_ops::DeleteStage::Trash)
    });
}

// ---- URL open ----

#[test]
fn a_url_request_wakes_the_window_and_the_helper_is_acknowledged() {
    if isolated("a_url_request_wakes_the_window_and_the_helper_is_acknowledged") {
        return;
    }
    use made_platform::open_url::{send_request, HELPER_ACK_TIMEOUT};
    let temp = tempfile::tempdir().unwrap();
    let (mut app, id) = ready(temp.path());
    let (socket, token) = app
        .app
        .workbench(id)
        .url_endpoint()
        .map(|(socket, token)| (socket.to_path_buf(), token.to_owned()))
        .expect("the local launch has a URL endpoint");
    assert!(app.app.workbench(id).url_card().is_none(), "control");
    // What `$BROWSER <url>` in the tab's shell does: the helper waits for the
    // window's answer and gives up after HELPER_ACK_TIMEOUT.
    let helper = std::thread::spawn(move || {
        send_request(
            &socket,
            &token,
            "https://example.com/callback",
            HELPER_ACK_TIMEOUT,
        )
    });
    assert_woken(&mut app, "url open", IMMEDIATE, |app| {
        app.workbench(id).url_card().is_some()
    });
    let deadline = Instant::now() + HELPER_ACK_TIMEOUT * 2;
    while !helper.is_finished() && Instant::now() < deadline {
        app.run_idle(STEP);
    }
    let answer = helper.join().expect("helper thread");
    assert!(
        answer.is_ok(),
        "the helper was not acknowledged: {answer:?}"
    );
}

// ---- updates ----

struct HeldCheck {
    gate: Arc<Mutex<bool>>,
}

impl made_app::updates::UpdateCapability for HeldCheck {
    fn kept(&mut self) -> Option<String> {
        None
    }
    fn check(&mut self) -> Result<Option<String>, made_app::updates::UpdateFailure> {
        while !*self.gate.lock().unwrap() {
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(None)
    }
    fn download(&mut self, version: &str) -> Result<String, made_app::updates::UpdateFailure> {
        Ok(version.to_owned())
    }
    fn restarter(&self) -> made_app::updates::Restarter {
        Box::new(|_| Ok(()))
    }
}

#[test]
fn an_update_event_wakes_the_window() {
    if isolated("an_update_event_wakes_the_window") {
        return;
    }
    use made_app::updates::{UpdateScheduler, UpdateStatus};
    let temp = tempfile::tempdir().unwrap();
    let gate = Arc::new(Mutex::new(false));
    let mut scheduler = UpdateScheduler::start(
        Box::new(HeldCheck {
            gate: Arc::clone(&gate),
        }),
        false,
        Instant::now(),
    );
    scheduler.run_until_idle(Instant::now);
    scheduler.check_now();
    let (mut app, _) = open(temp.path());
    app.model.set_updates(scheduler, None);
    let mut app = idle(app);
    assert_eq!(app.app.model.updates().status(), &UpdateStatus::Checking);
    *gate.lock().unwrap() = true;
    assert_woken(&mut app, "update event", IMMEDIATE, |app| {
        matches!(app.model.updates().status(), UpdateStatus::UpToDate { .. })
    });
}

// ---- agents: OpenCode bridge, Claude Code and Grok follow ----

/// Run `name` in a child with an isolated home and fake agent programs first
/// on `PATH` (`opencode` and `grok` stay alive; `claude` records its process
/// and environment, then stays alive until `$HOME/claude-exit` exists;
/// `claude agents` prints `$HOME/listing` after `$HOME/agents-delay` seconds).
/// Returns `true` in the parent after the child passed.
fn isolated_agents(name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    if std::env::var_os("MADE_IDLE_WAKE_CHILD").is_some() {
        private_home::require();
        return false;
    }
    let executable = |path: &Path, body: &str| {
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    let home = tempfile::tempdir().unwrap();
    let tmp = home.path().join("tmp");
    let runtime = home.path().join("runtime");
    let bin = home.path().join("bin");
    for directory in [&tmp, &runtime, &bin] {
        fs::create_dir_all(directory).unwrap();
    }
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    for program in ["opencode", "grok"] {
        executable(&bin.join(program), "#!/bin/sh\nsleep 30\n");
    }
    executable(
        &bin.join("claude"),
        "#!/bin/sh\nif [ \"$1\" = agents ]; then sleep \"$(cat \"$HOME/agents-delay\" 2>/dev/null || echo 0)\"; cat \"$HOME/listing\" 2>/dev/null; exit 0; fi\necho $$ > \"$HOME/claude-pid\"\nenv > \"$HOME/claude-env.txt\"\nwhile [ ! -e \"$HOME/claude-exit\" ]; do sleep 0.1; done\n",
    );
    let shipped = made_platform::install_root_from_current_executable(
        made_platform::PlatformFamily::current(),
    )
    .expect("test executable install root")
    .join("plugins")
    .join("claude-code-made")
    .join("bin");
    fs::create_dir_all(&shipped).unwrap();
    executable(&shipped.join("made-claude-status"), "#!/bin/sh\nexit 0\n");
    let path = std::env::var_os("PATH").unwrap_or_default();
    let host = std::env::split_paths(&path).filter(|dir| {
        !dir.join("claude").exists() && !dir.join("grok").exists() && !dir.join("opencode").exists()
    });
    let paths = std::iter::once(bin).chain(host);
    let plugins = support::StagedPlugins::stage("idle-wake");
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    private_home::mark(&mut command, home.path());
    command
        .args(["--exact", name, "--nocapture"])
        .env("MADE_IDLE_WAKE_CHILD", "1")
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .env("TMPDIR", &tmp)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("PATH", std::env::join_paths(paths).unwrap())
        .env("SHELL", "/bin/sh")
        .env(
            made_platform::PLUGIN_DIR_ENV,
            plugins.package("opencode-made"),
        )
        .env_remove(made_bridge::config::CONFIG_CONTENT_ENV);
    // The child's output goes to files, so a hung child cannot block the read.
    let out = home.path().join("child-out.txt");
    let err = home.path().join("child-err.txt");
    let mut child = command
        .stdout(fs::File::create(&out).unwrap())
        .stderr(fs::File::create(&err).unwrap())
        .spawn()
        .expect("child test process");
    let deadline = Instant::now() + Duration::from_secs(120);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stdout = fs::read_to_string(&out).unwrap_or_default();
    assert!(
        status.is_some_and(|status| status.success()) && stdout.contains("1 passed"),
        "{name} did not pass in time\n{stdout}\n{}",
        fs::read_to_string(&err).unwrap_or_default()
    );
    true
}

/// An app with one tab running the agent `entry` in `root`, up and running.
fn agent_tab(
    entry: made_app::integrations::IntegrationRef,
    root: &Path,
) -> (AppHarness, WorkspaceId) {
    let model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tuis([]),
    );
    let mut app = AppHarness::new(model, 1200.0, 800.0);
    app.window_focused = Some(false);
    app.model
        .begin_tui_workspace_in(entry, root)
        .expect("the agent tab starts");
    app.model.ensure_workbench();
    let id = app.model.active_workspace_id().expect("workspace");
    app.pump_until(|app| {
        app.model
            .workspace(id)
            .and_then(Workbench::terminal)
            .is_some_and(made_app::TerminalPane::is_running)
    });
    (app, id)
}

fn home_file(name: &str) -> String {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = fs::read_to_string(home.join(name)) {
            if !text.trim().is_empty() {
                return text;
            }
        }
        assert!(Instant::now() < deadline, "{name} was never written");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn directory(parent: &Path, name: &str) -> PathBuf {
    let path = parent.join(name);
    fs::create_dir_all(&path).unwrap();
    path.canonicalize().unwrap()
}

fn followed(app: &AppHarness, id: WorkspaceId, directory: &Path) -> bool {
    app.model
        .workspace(id)
        .is_some_and(|workbench| workbench.explorer_root() == Some(directory))
}

#[test]
fn a_claude_code_follow_change_wakes_the_window() {
    if isolated_agents("a_claude_code_follow_change_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let start = directory(temp.path(), "start");
    let target = directory(temp.path(), "target");
    let (app, id) = agent_tab(made_app::integrations::CLAUDE_CODE, &start);
    let pid = home_file("claude-pid").trim().to_owned();
    let spool = home_file("claude-env.txt")
        .lines()
        .find_map(|line| line.strip_prefix("MADE_CLAUDE_SPOOL=").map(str::to_owned))
        .expect("the Claude Code tab bound a spool");
    let mut app = idle(app);
    assert!(!followed(&app.app, id, &target), "control");
    let record = format!(
        "{{\"at\":\"2026-01-01T00:00:00Z\",\"sessionId\":\"idle-wake\",\"cwd\":\"{}\",\"event\":\"SessionStart\",\"notification\":\"\",\"status\":\"idle\",\"title\":\"\",\"pids\":[{pid}]}}\n",
        target.display()
    );
    {
        use std::io::Write;
        fs::OpenOptions::new()
            .append(true)
            .open(spool)
            .unwrap()
            .write_all(record.as_bytes())
            .unwrap();
    }
    assert_woken(&mut app, "claude follow", FOLLOW, |app| {
        followed(app, id, &target)
    });
}

#[test]
fn a_grok_follow_change_wakes_the_window() {
    if isolated_agents("a_grok_follow_change_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let start = directory(temp.path(), "start");
    let target = directory(temp.path(), "target");
    let (app, id) = agent_tab(made_app::integrations::GROK, &start);
    let pid = app
        .workbench(id)
        .terminal()
        .and_then(made_app::TerminalPane::pid)
        .expect("grok terminal pid");
    let mut app = idle(app);
    assert!(!followed(&app.app, id, &target), "control");
    let home = PathBuf::from(std::env::var_os("HOME").unwrap()).join(".grok");
    fs::create_dir_all(&home).unwrap();
    let cwd = serde_json::to_string(&target.display().to_string()).unwrap();
    fs::write(
        home.join("active_sessions.json"),
        format!(
            "[{{\"pid\":{pid},\"session_id\":\"idle-wake\",\"cwd\":{cwd},\"opened_at\":\"2026-01-01T00:00:01Z\"}}]"
        ),
    )
    .unwrap();
    assert_woken(&mut app, "grok follow", FOLLOW, |app| {
        followed(app, id, &target)
    });
}

/// A fake OpenCode plugin connected to the bridge of the tab, as
/// `fake_integration.rs` connects one.
struct Plugin {
    socket: tungstenite::WebSocket<std::net::TcpStream>,
}

impl Plugin {
    fn connect(app: &AppHarness, id: WorkspaceId) -> Self {
        let options = app
            .workbench(id)
            .terminal()
            .expect("terminal")
            .options()
            .clone();
        let content = options
            .env
            .iter()
            .find(|(key, _)| key == made_bridge::config::CONFIG_CONTENT_ENV)
            .and_then(|(_, value)| value.to_str().map(str::to_owned))
            .expect("the OpenCode tab composed its configuration");
        let config: serde_json::Value = serde_json::from_str(&content).unwrap();
        let options = config["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|entry| entry.get("options")?.get("made").cloned())
            .expect("the composed configuration names the Made plugin");
        let url = options["bridgeUrl"].as_str().unwrap();
        let address = url
            .strip_prefix("ws://")
            .unwrap()
            .strip_suffix("/made")
            .unwrap();
        let stream = std::net::TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let (mut socket, _) = tungstenite::client(url, stream).unwrap();
        let hello = serde_json::json!({"type":"hello", "protocolVersion":1, "token":options["token"], "paneId":options["paneId"], "pluginVersion":"test", "opencodeVersion":"2.1.4", "pid":123, "cwd":"/"});
        socket
            .send(tungstenite::Message::Text(hello.to_string().into()))
            .unwrap();
        loop {
            if let tungstenite::Message::Text(text) = socket.read().unwrap() {
                let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                if value["type"] == "welcome" {
                    break;
                }
            }
        }
        Self { socket }
    }

    fn state(&mut self, revision: u32, directory: &Path) {
        let state = serde_json::json!({"type":"state", "revision":revision, "activeSessionID":"idle-wake", "tabsEnabled":true,
            "sessions":[{"sessionID":"idle-wake", "title":"Owned session", "active":true, "busy":false, "attention":false, "unread":false,
            "promptPulse":0, "renaming":false, "directory":directory, "subpath":null, "projectID":null}]});
        self.socket
            .send(tungstenite::Message::Text(state.to_string().into()))
            .unwrap();
    }
}

#[test]
fn a_bridge_snapshot_wakes_the_window() {
    if isolated_agents("a_bridge_snapshot_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let start = directory(temp.path(), "start");
    let target = directory(temp.path(), "target");
    let (mut app, id) = agent_tab(made_app::integrations::OPENCODE, &start);
    let mut plugin = Plugin::connect(&app, id);
    app.pump_until(|app| followed(app, id, &start));
    let mut app = idle(app);
    plugin.state(1, &target);
    assert_woken(&mut app, "bridge snapshot", FOLLOW, |app| {
        followed(app, id, &target)
    });
}

#[test]
fn a_bridge_connection_wakes_the_window() {
    if isolated_agents("a_bridge_connection_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let start = directory(temp.path(), "start");
    let (app, id) = agent_tab(made_app::integrations::OPENCODE, &start);
    let mut app = idle(app);
    assert!(!app.app.workbench(id).is_connected(), "control");
    let _plugin = Plugin::connect(&app.app, id);
    assert_woken(&mut app, "bridge connection", FOLLOW, |app| {
        app.workbench(id).is_connected()
    });
}

#[test]
fn a_bridge_disconnect_wakes_the_window() {
    if isolated_agents("a_bridge_disconnect_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let start = directory(temp.path(), "start");
    let target = directory(temp.path(), "target");
    let (mut app, id) = agent_tab(made_app::integrations::OPENCODE, &start);
    let mut plugin = Plugin::connect(&app, id);
    plugin.state(1, &target);
    app.pump_until(|app| followed(app, id, &target));
    let mut app = idle(app);
    drop(plugin);
    assert_woken(&mut app, "bridge disconnect", FOLLOW, |app| {
        !followed(app, id, &target)
    });
}

#[test]
fn a_claude_code_cd_listing_wakes_the_window() {
    if isolated_agents("a_claude_code_cd_listing_wakes_the_window") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let start = directory(temp.path(), "start");
    let target = directory(temp.path(), "target");
    let (app, id) = agent_tab(made_app::integrations::CLAUDE_CODE, &start);
    let pid = home_file("claude-pid").trim().to_owned();
    let spool = home_file("claude-env.txt")
        .lines()
        .find_map(|line| line.strip_prefix("MADE_CLAUDE_SPOOL=").map(str::to_owned))
        .expect("the Claude Code tab bound a spool");
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let listing = |directory: &Path| {
        format!(
            "[{{\"pid\":{pid},\"cwd\":{:?},\"kind\":\"interactive\",\"name\":\"host\"}}]",
            directory.display().to_string()
        )
    };
    fs::write(home.join("listing"), listing(&start)).unwrap();
    let mut app = idle(app);
    // A live owned session, known from its hook record; its start lists once
    // in a burst, which ends before the `/cd`.
    let record = format!(
        "{{\"at\":\"2026-01-01T00:00:00Z\",\"sessionId\":\"idle-wake\",\"cwd\":\"{}\",\"event\":\"SessionStart\",\"notification\":\"\",\"status\":\"idle\",\"title\":\"\",\"pids\":[{pid}]}}\n",
        start.display()
    );
    {
        use std::io::Write;
        fs::OpenOptions::new()
            .append(true)
            .open(spool)
            .unwrap()
            .write_all(record.as_bytes())
            .unwrap();
    }
    let session_live = |app: &AppHarness| {
        made_app::integrations::claude_code::tab(app.workbench(id))
            .is_some_and(|tab| tab.session_count() > 0)
    };
    let started = Instant::now();
    while !session_live(&app.app) {
        assert!(started.elapsed() < Duration::from_secs(5), "no session");
        app.run_idle(STEP);
    }
    app.run_idle(Duration::from_millis(3000));
    assert!(followed(&app.app, id, &start), "control");
    // `/cd` moves the listing and fires no hook; Enter lists it. The run
    // takes long enough for every frame of the input to be over before its
    // result lands, so only the result's own wake can show it.
    fs::write(home.join("agents-delay"), "0.3").unwrap();
    fs::write(home.join("listing"), listing(&target)).unwrap();
    app.app
        .model
        .workspace_mut(id)
        .and_then(Workbench::terminal_mut)
        .expect("terminal")
        .send_key(
            made_terminal::Key::Enter,
            made_terminal::Modifiers::default(),
            &mut made_app::DiagnosticLog::new(),
        );
    app.input(Vec::new());
    app.run_idle(Duration::from_millis(120));
    assert!(!followed(&app.app, id, &target), "listed too early");
    assert_woken(
        &mut app,
        "claude agents listing",
        Duration::from_secs(1),
        |app| followed(app, id, &target),
    );
}

// ---- the sessions side of the Open workspace screen ----

const SESSION_MARKER: &str = "XMARKERX";

/// Store one titled Claude Code conversation in the isolated home. All its
/// text but the title and the first prompt's start holds the marker.
fn store_conversation(home: &Path, id: &str, title: &str) {
    let project = home.join(".claude/projects/project");
    fs::create_dir_all(&project).unwrap();
    let message = |kind: &str, content: serde_json::Value| {
        serde_json::json!({
            "type": kind, "cwd": home, "gitBranch": "main", "entrypoint": "cli",
            "timestamp": "2026-12-22T12:00:00Z", "sessionId": id,
            "message": {"role": kind, "content": content},
        })
    };
    let lines = [
        message("user", SESSION_MARKER.into()),
        serde_json::json!({"type": "custom-title", "customTitle": title, "sessionId": id}),
        message("assistant", SESSION_MARKER.into()),
        message(
            "user",
            serde_json::json!([{"type": "tool_result", "content": SESSION_MARKER}]),
        ),
    ]
    .map(|line| line.to_string());
    fs::write(project.join(format!("{id}.jsonl")), lines.join("\n") + "\n").unwrap();
}

fn files_with_marker(root: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() && !path.ends_with(".claude") {
            files_with_marker(&path, found);
        } else if kind.is_file()
            && fs::read(&path).is_ok_and(|content| {
                content
                    .windows(SESSION_MARKER.len())
                    .any(|window| window == SESSION_MARKER.as_bytes())
            })
        {
            found.push(path);
        }
    }
}

fn shown_text(output: &egui::FullOutput) -> String {
    fn visit(shape: &egui::Shape, text: &mut String) {
        match shape {
            egui::Shape::Text(shape) => text.push_str(&shape.galley.job.text),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, text)),
            _ => {}
        }
        text.push('\n');
    }
    let mut text = String::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut text);
    }
    text
}

#[test]
fn a_session_read_wakes_the_window_and_brings_no_conversation() {
    if isolated_agents("a_session_read_wakes_the_window_and_brings_no_conversation") {
        return;
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    // Only `claude` is installed here.
    for program in ["opencode", "grok"] {
        fs::remove_file(home.join("bin").join(program)).unwrap();
    }
    store_conversation(&home, "first", "First title");
    fs::write(home.join(".claude/.credentials.json"), SESSION_MARKER).unwrap();
    let model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tui_detection(),
    );
    let mut app = AppHarness::new(model, 1200.0, 800.0);
    app.window_focused = Some(false);
    let listed = |app: &AppHarness| app.model.screen_sessions().map_or(0, |list| list.len());
    app.pump_until(|app| listed(app) == 1);
    let shown = shown_text(&app.render());
    assert!(shown.contains("First title"), "{shown}");
    assert!(!shown.contains(SESSION_MARKER), "{shown}");

    let mut app = idle(app);
    // Rows and their ages ask for no frame.
    assert_eq!(app.run_idle(Duration::from_secs(2)).frames, 0);
    store_conversation(&home, "second", "Second title");
    app.app.model.screen_sessions_mut().unwrap().refresh();
    // The frame the click on Refresh would have run starts the read.
    app.input(Vec::new());
    assert_woken(&mut app, "session read", SPAWNED, |app| listed(app) == 2);

    let mut app = app.app;
    let shown = shown_text(&app.render());
    assert!(shown.contains("Second title") && !shown.contains(SESSION_MARKER));
    app.model.close_picker();
    app.render();
    assert!(
        app.model.screen_sessions().is_none(),
        "kept with the screen only"
    );
    app.model.shutdown();
    let mut found = Vec::new();
    files_with_marker(&home, &mut found);
    assert!(found.is_empty(), "{found:?}");
}
