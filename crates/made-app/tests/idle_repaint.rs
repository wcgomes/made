//! RE-01, RE-03, RE-05: an idle Made runs no frames. Each test drives the
//! whole app the way eframe does (a frame only when the app asked for one)
//! and counts the frames over ten idle seconds after the first second.

#[allow(dead_code)] // shared by every app-level test binary; each uses a part
mod app_harness;
mod git_paths;
mod git_repo;
mod idle_harness;
mod private_home;
mod support;

use std::time::{Duration, Instant};

use app_harness::{isolated, AppHarness};
use idle_harness::IdleApp;
#[cfg(unix)]
use made_app::Workbench;

const SETTLE: Duration = Duration::from_secs(1);
/// Longest the startup work may take before the app counts as never idle.
const SETTLE_MAX: Duration = Duration::from_secs(15);
const IDLE: Duration = Duration::from_secs(10);

/// One local shell tab, ready, in an app driven by its own repaint requests.
fn local_tab(root: &std::path::Path, window_focused: bool) -> IdleApp {
    let mut app = AppHarness::empty(1200.0, 800.0);
    app.window_focused = Some(window_focused);
    let id = app.open_workspace(root);
    app.wait_ready(id);
    IdleApp::new(app)
}

#[test]
fn an_idle_local_tab_in_an_unfocused_window_runs_no_frames() {
    if isolated("an_idle_local_tab_in_an_unfocused_window_runs_no_frames") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut app = local_tab(temp.path(), false);
    assert!(app.settle(SETTLE, SETTLE_MAX), "the app never became idle");
    let report = app.run_idle(IDLE);
    assert_eq!(report.frames, 0, "{}", report.summary());
}

/// Pump the app with real renders for `duration`, as a busy window would, so
/// workers deliver their results before an idle run begins.
fn pump_for(app: &mut AppHarness, duration: Duration) {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        app.render();
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
fn type_command(app: &mut AppHarness, id: made_app::WorkspaceId, command: &str) {
    let mut log = made_app::DiagnosticLog::new();
    let terminal = app
        .model
        .workspace_mut(id)
        .and_then(Workbench::terminal_mut)
        .expect("a terminal");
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

/// The cursor style is set with `printf` in a POSIX shell.
#[test]
#[cfg(unix)]
fn a_focused_blinking_cursor_runs_one_frame_per_blink_phase() {
    if isolated("a_focused_blinking_cursor_runs_one_frame_per_blink_phase") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut app = AppHarness::empty(1200.0, 800.0);
    app.window_focused = Some(true);
    let id = app.open_workspace(temp.path());
    app.wait_ready(id);
    app.pump_until(|app| app.workbench(id).terminal().is_some_and(|t| t.is_focused()));
    // The shell's own prompt does not blink: ask for a blinking bar.
    type_command(&mut app, id, "printf '\\033[1 q'");
    pump_for(&mut app, Duration::from_millis(700));
    let mut app = IdleApp::new(app);
    // Blinking costs two frames a second; settle until nothing else runs.
    let deadline = std::time::Instant::now() + SETTLE_MAX;
    while app.run_idle(SETTLE).frames > 2 || app.startup_pending() {
        assert!(
            std::time::Instant::now() < deadline,
            "the app never became idle"
        );
    }
    let report = app.run_idle(IDLE);
    let summary = report.summary();
    assert!(
        (10..=20).contains(&report.frames),
        "a blinking cursor needs about 19 frames in ten seconds: {summary}"
    );
    let times: Vec<i128> = report
        .frame_times
        .iter()
        .map(|time| time.as_millis() as i128)
        .collect();
    assert!(
        times[0] <= 530 + 60,
        "the first frame is within one blink phase: {summary}"
    );
    for pair in times.windows(2) {
        assert!(
            (pair[1] - pair[0] - 530).abs() <= 60,
            "frames must land on 530 ms blink phase boundaries: {summary}"
        );
    }
}

#[test]
fn an_open_workspace_screen_runs_no_frames() {
    if isolated("an_open_workspace_screen_runs_no_frames") {
        return;
    }
    let mut app = AppHarness::empty(1200.0, 800.0);
    app.window_focused = Some(false);
    // The screen's git and list state load on workers.
    pump_for(&mut app, Duration::from_millis(1500));
    let mut app = IdleApp::new(app);
    assert!(app.settle(SETTLE, SETTLE_MAX), "the app never became idle");
    let report = app.run_idle(IDLE);
    assert_eq!(report.frames, 0, "{}", report.summary());
}

#[test]
fn a_notice_runs_one_frame_at_its_expiry() {
    if isolated("a_notice_runs_one_frame_at_its_expiry") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut app = local_tab(temp.path(), false);
    assert!(app.settle(SETTLE, SETTLE_MAX), "the app never became idle");
    let id = app.app.model.active_workspace_id().expect("workspace");
    app.app
        .model
        .workspace_mut(id)
        .expect("workspace")
        .set_notice("Link copied.");
    // The frame the event that set the notice would have run.
    app.input(Vec::new());
    let report = app.run_idle(Duration::from_secs(9));
    let summary = report.summary();
    assert_eq!(report.frames, 1, "{summary}");
    let at = report.frame_times[0].as_millis() as i128;
    assert!(
        (at - 8000).abs() <= 100,
        "the frame must land at the 8 s notice deadline: {summary}"
    );
}

// ---- Agent tabs: fake programs first on PATH ----

/// The fake agent programs are shell scripts, so these tests are Unix-only.
#[cfg(unix)]
mod agents {
    use super::*;

    use std::fs;
    use std::net::TcpStream;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use made_app::integrations::{IntegrationRef, CLAUDE_CODE, GROK, OPENCODE};
    use made_app::TerminalPane;
    use serde_json::{json, Value};
    use tungstenite::{Message, WebSocket};

    /// `PATH` is process-wide: one agent test sets it at a time.
    static PATH_LOCK: Mutex<()> = Mutex::new(());

    fn executable(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// [`isolated`] with fake `opencode`, `grok` and `claude` programs first on
    /// the child's `PATH`. The programs stay alive well past an idle run.
    fn isolated_agents(name: &str) -> bool {
        if std::env::var_os("MADE_UI_MODEL_CHILD").is_some() {
            return isolated(name);
        }
        let _guard = PATH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let bin = tempfile::tempdir().unwrap();
        for program in ["opencode", "grok"] {
            executable(&bin.path().join(program), "#!/bin/sh\nsleep 120\n");
        }
        executable(
            &bin.path().join("claude"),
            "#!/bin/sh\n[ \"$1\" = agents ] && exit 0\necho $$ > \"$HOME/claude-pid\"\nenv > \"$HOME/claude-env.txt\"\nsleep 120\n",
        );
        let original = std::env::var_os("PATH").unwrap_or_default();
        let host = std::env::split_paths(&original).filter(|dir| {
            !dir.join("claude").exists()
                && !dir.join("grok").exists()
                && !dir.join("opencode").exists()
        });
        let paths = std::iter::once(bin.path().to_owned()).chain(host);
        std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
        let ran = isolated(name);
        std::env::set_var("PATH", original);
        ran
    }

    /// An app whose only workspace is a tab running `tui`, unfocused window.
    fn tui_tab(tui: IntegrationRef, root: &Path) -> AppHarness {
        let mut app = AppHarness::empty(1200.0, 800.0);
        app.window_focused = Some(false);
        app.model
            .begin_tui_workspace_in(tui, root)
            .expect("the tab starts");
        app.pump_until(|app| {
            app.model
                .workbench()
                .and_then(Workbench::terminal)
                .is_some_and(TerminalPane::is_running)
        });
        app
    }

    fn home_file(name: &str) -> String {
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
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

    /// A fake OpenCode plugin connected to the bridge of the active tab, with one
    /// active session in `directory`, answering pings until dropped.
    struct Plugin {
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Plugin {
        fn connect(app: &AppHarness, directory: &Path, busy: bool) -> Self {
            let content = app
                .model
                .workbench()
                .and_then(Workbench::terminal)
                .expect("a terminal")
                .options()
                .env
                .iter()
                .find(|(key, _)| key == made_bridge::config::CONFIG_CONTENT_ENV)
                .and_then(|(_, value)| value.to_str().map(str::to_owned))
                .expect("the OpenCode tab composed its configuration");
            let config: Value = serde_json::from_str(&content).unwrap();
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
            let stream = TcpStream::connect(address).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let (mut socket, _) = tungstenite::client(url, stream).unwrap();
            let send = |socket: &mut WebSocket<TcpStream>, value: Value| {
                socket
                    .send(Message::Text(value.to_string().into()))
                    .unwrap();
            };
            send(
                &mut socket,
                json!({"type":"hello", "protocolVersion":1, "token":options["token"], "paneId":options["paneId"], "pluginVersion":"test", "opencodeVersion":"2.1.4", "pid":123, "cwd":"/"}),
            );
            loop {
                if let Message::Text(text) = socket.read().unwrap() {
                    let value: Value = serde_json::from_str(&text).unwrap();
                    if value["type"] == "welcome" {
                        break;
                    }
                }
            }
            send(
                &mut socket,
                json!({"type":"state", "revision":1, "activeSessionID":"idle-test", "tabsEnabled":true,
                "sessions":[{"sessionID":"idle-test", "title":"Owned session", "active":true, "busy":busy, "attention":false, "unread":false,
                "promptPulse":0, "renaming":false, "directory":directory, "subpath":null, "projectID":null}]}),
            );
            socket
                .get_ref()
                .set_read_timeout(Some(Duration::from_millis(100)))
                .unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&stop);
            let thread = std::thread::spawn(move || {
                let mut socket = socket;
                while !flag.load(Ordering::SeqCst) {
                    match socket.read() {
                        Ok(Message::Text(text)) => {
                            let Ok(value) = serde_json::from_str::<Value>(&text) else {
                                continue;
                            };
                            if value["type"] == "ping" {
                                let reply = json!({"type":"pong", "nonce":value["nonce"]});
                                if socket
                                    .send(Message::Text(reply.to_string().into()))
                                    .is_err()
                                {
                                    return;
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(tungstenite::Error::Io(error))
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) => {}
                        Err(_) => return,
                    }
                }
                let _ = socket.close(None);
            });
            Self {
                stop,
                thread: Some(thread),
            }
        }
    }

    impl Drop for Plugin {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    #[test]
    fn an_idle_connected_opencode_tab_runs_no_frames() {
        if isolated_agents("agents::an_idle_connected_opencode_tab_runs_no_frames") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let mut app = tui_tab(OPENCODE, &root);
        let _plugin = Plugin::connect(&app, &root, false);
        pump_for(&mut app, Duration::from_millis(1500));
        let mut app = IdleApp::new(app);
        assert!(app.settle(SETTLE, SETTLE_MAX), "the app never became idle");
        let report = app.run_idle(IDLE);
        assert_eq!(report.frames, 0, "{}", report.summary());
    }

    /// The pulse of its dot draws the whole window for as long as an agent
    /// works, which once took the display's full rate.
    #[test]
    fn a_busy_session_pulses_at_twenty_frames_a_second() {
        if isolated_agents("agents::a_busy_session_pulses_at_twenty_frames_a_second") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let mut app = tui_tab(OPENCODE, &root);
        let _plugin = Plugin::connect(&app, &root, true);
        pump_for(&mut app, Duration::from_millis(1500));
        let mut app = IdleApp::new(app);
        // Until the work of the start is over.
        app.run_idle(SETTLE);
        let report = app.run_idle(Duration::from_secs(3));
        assert!((15..=70).contains(&report.frames), "{}", report.summary());
    }

    #[test]
    fn an_idle_claude_code_session_runs_no_frames() {
        if isolated_agents("agents::an_idle_claude_code_session_runs_no_frames") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let mut app = tui_tab(CLAUDE_CODE, &root);
        // The live session announces itself in the tab's spool.
        let pid = home_file("claude-pid").trim().to_owned();
        let spool = home_file("claude-env.txt")
            .lines()
            .find_map(|line| line.strip_prefix("MADE_CLAUDE_SPOOL=").map(str::to_owned))
            .expect("the Claude Code tab bound a spool");
        let record = format!(
            "{{\"at\":\"2026-01-01T00:00:00Z\",\"sessionId\":\"idle-test\",\"cwd\":\"{}\",\"event\":\"SessionStart\",\"notification\":\"\",\"status\":\"idle\",\"title\":\"\",\"pids\":[{pid}]}}\n",
            root.display()
        );
        {
            use std::io::Write;
            let mut file = fs::OpenOptions::new().append(true).open(spool).unwrap();
            file.write_all(record.as_bytes()).unwrap();
        }
        pump_for(&mut app, Duration::from_millis(1500));
        let mut app = IdleApp::new(app);
        assert!(app.settle(SETTLE, SETTLE_MAX), "the app never became idle");
        let report = app.run_idle(IDLE);
        assert_eq!(report.frames, 0, "{}", report.summary());
    }

    #[test]
    fn an_idle_grok_tab_runs_no_frames() {
        if isolated_agents("agents::an_idle_grok_tab_runs_no_frames") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let mut app = tui_tab(GROK, &root);
        pump_for(&mut app, Duration::from_millis(500));
        let mut app = IdleApp::new(app);
        assert!(app.settle(SETTLE, SETTLE_MAX), "the app never became idle");
        let report = app.run_idle(IDLE);
        assert_eq!(report.frames, 0, "{}", report.summary());
    }
}

// ---- explorer-git-sync: Idle window stays idle -------------------------------

/// A repository whose `origin` is a bare repository on disk; the private home's
/// git configuration resets the credential helper, so no keychain dialog can
/// appear.
fn repository_with_remote(temp: &std::path::Path) -> std::path::PathBuf {
    let home = std::env::var_os("HOME").expect("the private home");
    std::fs::write(
        std::path::Path::new(&home).join(".gitconfig"),
        "[credential]\n\thelper =\n[user]\n\tname = Made Test\n\temail = made@example.invalid\n",
    )
    .unwrap();
    let seed = git_repo::repo(temp, &[("a.txt", b"one\n"), ("sub/b.txt", b"two\n")]);
    let origin = temp.join("origin.git");
    git_repo::git(
        temp,
        &[
            "clone",
            "-q",
            "--bare",
            &git_paths::git_path(&seed),
            &git_paths::git_path(&origin),
        ],
    );
    git_repo::git(
        temp,
        &["clone", "-q", &git_paths::file_url(&origin), "work"],
    );
    temp.join("work").canonicalize().unwrap()
}

/// Counts the operations a tab runs and runs them for real.
struct Counting {
    inner: made_app::git_sync::LocalSyncExecutor,
    count: std::sync::atomic::AtomicUsize,
}

impl made_app::git_sync::SyncExecutor for Counting {
    fn run(
        &self,
        job: &made_app::git_sync::SyncJob,
        abort: &std::sync::atomic::AtomicBool,
    ) -> made_app::git_sync::SyncRun {
        self.count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.run(job, abort)
    }
}

/// A shown tab on a repository with automatic fetch on every two seconds.
fn fetching_tab(
    root: &std::path::Path,
    window_focused: bool,
) -> (IdleApp, made_app::WorkspaceId, std::sync::Arc<Counting>) {
    use made_app::git_sync::{AutoFetch, SyncStore, SyncTiming, SystemClock};
    let mut app = AppHarness::empty(1200.0, 800.0);
    app.window_focused = Some(window_focused);
    let timing = SyncTiming {
        interval: Duration::from_secs(2),
        ..SyncTiming::default()
    };
    app.model.set_sync_backend(
        std::sync::Arc::new(SystemClock),
        SyncStore::in_memory(),
        timing,
    );
    let id = app.open_workspace(root);
    app.wait_ready(id);
    app.pump_until(|app| app.workbench(id).sync().state().counts.is_some());
    let counting = std::sync::Arc::new(Counting {
        inner: made_app::git_sync::LocalSyncExecutor::from_env(),
        count: std::sync::atomic::AtomicUsize::new(0),
    });
    app.model
        .workspace_mut(id)
        .unwrap()
        .sync_mut()
        .set_executor(counting.clone());
    app.workbench(id).sync().choose(AutoFetch::On);
    (IdleApp::new(app), id, counting)
}

#[test]
fn an_automatic_fetch_that_changes_nothing_runs_no_frame() {
    if isolated("an_automatic_fetch_that_changes_nothing_runs_no_frame") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let work = repository_with_remote(temp.path());
    // The tab's root is the repository top level, as in real use: the
    // explorer's watcher sees `.git`, and a fetch must write nothing it reports.
    let (mut app, id, counting) = fetching_tab(&work, true);
    // The first fetch runs right after turning it on; then the window idles
    // between deadlines.
    assert!(app.settle(SETTLE, SETTLE_MAX), "the app never became idle");
    let fetches = || counting.count.load(std::sync::atomic::Ordering::SeqCst);
    assert!(fetches() >= 1, "automatic fetch is on and runs");
    let before = fetches();
    let coordinator = app.app.model.sync_coordinator().clone();
    let due = coordinator
        .next_deadline()
        .expect("the next fetch has a deadline");
    let started = Instant::now();
    let report = app.run_idle(Duration::from_secs(7));
    let ran = fetches() - before;

    assert!(ran >= 2, "a fetch every two seconds ran {ran} times");
    // One frame per deadline, which starts the fetch; none because a fetch
    // ended, none before the first deadline.
    assert!(
        report.frames <= ran as u64,
        "{ran} fetches ran {} frames: {}",
        report.frames,
        report.summary()
    );
    let first = report.frame_times.first().copied().unwrap_or_default();
    assert!(
        first + Duration::from_millis(150) >= due.saturating_duration_since(started),
        "no frame before the deadline: {}",
        report.summary()
    );
    // Nothing visible changed: the question is not asked, no notice shows.
    let state = app.app.workbench(id).sync().state();
    assert_eq!(state.last_result, None);
    assert!(!state.question);
}

#[test]
fn an_unfocused_window_runs_no_automatic_fetch_and_no_frame() {
    if isolated("an_unfocused_window_runs_no_automatic_fetch_and_no_frame") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let work = repository_with_remote(temp.path());
    let (mut app, _id, counting) = fetching_tab(&work, false);
    assert!(app.settle(SETTLE, SETTLE_MAX), "the app never became idle");
    let report = app.run_idle(Duration::from_secs(6));
    assert_eq!(report.frames, 0, "{}", report.summary());
    assert_eq!(
        counting.count.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no fetch while the window has no focus"
    );
}
