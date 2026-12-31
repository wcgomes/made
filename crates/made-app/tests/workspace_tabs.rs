//! Real-process ownership and hidden-runtime regression tests.
mod private_home;
mod support;
use std::time::{Duration, Instant};

use eframe::egui;
use made_app::app::{AppModel, AppOptions};
use made_app::workbench::LeftSurface;
use made_app::workspace::{LaunchPlan, WorkspaceLaunch, WorkspaceSource};
use made_app::TerminalTarget;
use serde_json::{json, Value};
use std::net::TcpStream;
use std::path::PathBuf;
use tungstenite::{Message, WebSocket};

/// Set by the isolated-child helpers so helpers that persist app data can
/// prove they resolve their app-data directory under the test temp root.
const ISOLATED_TEST_HOME_ENV: &str = "MADE_WORKSPACE_TEST_HOME";

fn isolated(name: &str) -> bool {
    isolated_with_opencode_launches(name, 0)
}

/// Run `name` in an isolated child process with a fake `opencode` first on
/// `PATH`, then assert the fake ran exactly `expected_opencode_launches` times.
fn isolated_with_opencode_launches(name: &str, expected_opencode_launches: usize) -> bool {
    isolated_child(name, expected_opencode_launches, false)
}

/// Like [`isolated`], but the child runs from a copy of this test binary with
/// a fake packaged `made-askpass` beside it, so an SSH attempt gets past the
/// askpass preflight. The real test binary never gets a helper beside it.
#[cfg(unix)]
fn isolated_with_askpass(name: &str) -> bool {
    isolated_child(name, 0, true)
}

fn isolated_child(name: &str, expected_opencode_launches: usize, askpass: bool) -> bool {
    if std::env::var_os("MADE_WORKSPACE_TEST_CHILD").is_some() {
        private_home::require();
        return false;
    }
    let home = tempfile::tempdir().unwrap();
    let sentinel = home.path().join("opencode-launch");
    let config_capture = home.path().join("opencode-config");
    let cwd_capture = home.path().join("opencode-cwd");
    let bin = home.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let tmp = home.path().join("tmp");
    let runtime = home.path().join("runtime");
    let roaming = home.path().join("AppData").join("Roaming");
    let local = home.path().join("AppData").join("Local");
    for directory in [&tmp, &runtime, &roaming, &local] {
        std::fs::create_dir_all(directory).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut exe = std::env::current_exe().unwrap();
    #[cfg(unix)]
    if askpass {
        use std::os::unix::fs::PermissionsExt;
        let app = home.path().join("app");
        std::fs::create_dir(&app).unwrap();
        let copy = app.join(exe.file_name().unwrap());
        std::fs::copy(&exe, &copy).unwrap();
        let helper = app.join(made_platform::askpass_file_name());
        std::fs::write(&helper, "#!/bin/sh\nexit 0\n").unwrap();
        for file in [&copy, &helper] {
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        exe = copy;
    }
    #[cfg(not(unix))]
    let _ = askpass;
    let mut command = std::process::Command::new(exe);
    private_home::mark(&mut command, home.path());
    command
        .args(["--exact", name, "--nocapture"])
        .env("MADE_WORKSPACE_TEST_CHILD", "1")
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
    if made_platform::PlatformFamily::current() != made_platform::PlatformFamily::Windows {
        let executable = bin.join("opencode");
        std::fs::write(
            &executable,
            "#!/bin/sh\nprintf 'invoked\\n' >> \"$MADE_OPENCODE_SENTINEL\"\nprintf '%s' \"$OPENCODE_CLI_CONFIG_CONTENT\" > \"$MADE_OPENCODE_CONFIG_CAPTURE\"\npwd > \"$MADE_OPENCODE_CWD_CAPTURE\"\nprintf '1.9.0\\n'\n",
        )
        .unwrap();
        assert!(std::process::Command::new("chmod")
            .arg("+x")
            .arg(&executable)
            .status()
            .unwrap()
            .success());
        let path = std::env::var_os("PATH").unwrap_or_default();
        let paths = std::iter::once(bin).chain(std::env::split_paths(&path));
        command.env("PATH", std::env::join_paths(paths).unwrap());
        command.env("MADE_OPENCODE_SENTINEL", &sentinel);
        command.env("MADE_OPENCODE_CONFIG_CAPTURE", &config_capture);
        command.env("MADE_OPENCODE_CWD_CAPTURE", &cwd_capture);
        command.env("SHELL", "/bin/bash");
        // /bin/bash 3.2 readline drops 8-bit input (the "é" in `space café`)
        // outside a UTF-8 locale. LC_ALL so an inherited LC_ALL=C cannot win.
        command.env(
            "LC_ALL",
            if cfg!(target_os = "macos") {
                "en_US.UTF-8"
            } else {
                "C.UTF-8"
            },
        );
    }
    // Hand the child an explicit fixture plugin package staged inside the
    // install root, which release builds require the plugin override to
    // canonicalize into; cargo never packages a plugin beside the test
    // binary.
    let plugins = support::StagedPlugins::stage("workspace-tabs");
    command.env(
        made_platform::PLUGIN_DIR_ENV,
        plugins.package("opencode-made"),
    );
    let output = command.output().unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let launches = std::fs::read_to_string(&sentinel)
        .map(|content| content.lines().filter(|line| *line == "invoked").count())
        .unwrap_or(0);
    if expected_opencode_launches == 0 {
        assert_eq!(
            launches, 0,
            "normal workspace use must never invoke OpenCode, even for --version"
        );
    } else {
        assert_eq!(
            launches, expected_opencode_launches,
            "expected exactly {expected_opencode_launches} OpenCode launch(es)"
        );
    }
    true
}

/// Child process with fake `opencode` and `grok` binaries first on `PATH`.
#[cfg(unix)]
fn isolated_menu_launch(name: &str) -> bool {
    if std::env::var_os("MADE_WORKSPACE_TEST_CHILD").is_some() {
        private_home::require();
        return false;
    }
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let opencode_sentinel = home.path().join("opencode-launch");
    let opencode_config = home.path().join("opencode-config");
    let opencode_cwd = home.path().join("opencode-cwd");
    let grok_sentinel = home.path().join("grok-launch");
    let grok_argv0 = home.path().join("grok-argv0");
    let grok_config = home.path().join("grok-config");
    let grok_cwd = home.path().join("grok-cwd");
    let grok_bin = bin.join("grok");
    let opencode_bin = bin.join("opencode");
    std::fs::write(
        &opencode_bin,
        "#!/bin/sh\nprintf 'invoked\\n' >> \"$MADE_OPENCODE_SENTINEL\"\nprintf '%s' \"$OPENCODE_CLI_CONFIG_CONTENT\" > \"$MADE_OPENCODE_CONFIG_CAPTURE\"\npwd > \"$MADE_OPENCODE_CWD_CAPTURE\"\nprintf '1.9.0\\n'\n",
    )
    .unwrap();
    std::fs::write(
        &grok_bin,
        "#!/bin/sh\nprintf '%s\\n' \"$0\" > \"$MADE_GROK_ARGV0\"\nif [ -n \"${OPENCODE_CLI_CONFIG_CONTENT+x}\" ]; then printf '%s' \"$OPENCODE_CLI_CONFIG_CONTENT\" > \"$MADE_GROK_CONFIG\"; else printf unset > \"$MADE_GROK_CONFIG\"; fi\npwd > \"$MADE_GROK_CWD\"\nprintf 'invoked\\n' >> \"$MADE_GROK_SENTINEL\"\nsleep 30\n",
    )
    .unwrap();
    for executable in [&opencode_bin, &grok_bin] {
        assert!(std::process::Command::new("chmod")
            .arg("+x")
            .arg(executable)
            .status()
            .unwrap()
            .success());
    }
    let tmp = home.path().join("tmp");
    let runtime = home.path().join("runtime");
    let roaming = home.path().join("AppData").join("Roaming");
    let local = home.path().join("AppData").join("Local");
    for directory in [&tmp, &runtime, &roaming, &local] {
        std::fs::create_dir_all(directory).unwrap();
    }
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let paths = std::iter::once(bin).chain(std::env::split_paths(&path));
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    private_home::mark(&mut command, home.path());
    command
        .args(["--exact", name, "--nocapture"])
        .env("MADE_WORKSPACE_TEST_CHILD", "1")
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
        .env("LOCALAPPDATA", &local)
        .env("PATH", std::env::join_paths(paths).unwrap())
        .env("SHELL", "/bin/bash")
        .env("MADE_OPENCODE_SENTINEL", &opencode_sentinel)
        .env("MADE_OPENCODE_CONFIG_CAPTURE", &opencode_config)
        .env("MADE_OPENCODE_CWD_CAPTURE", &opencode_cwd)
        .env("MADE_GROK_SENTINEL", &grok_sentinel)
        .env("MADE_GROK_ARGV0", &grok_argv0)
        .env("MADE_GROK_CONFIG", &grok_config)
        .env("MADE_GROK_CWD", &grok_cwd)
        .env("MADE_GROK_BIN", &grok_bin);
    command.env_remove(made_bridge::config::CONFIG_CONTENT_ENV);
    command.env_remove(made_platform::SHELL_ENV);
    // Hand the child an explicit fixture plugin package staged inside the
    // install root, which release builds require the plugin override to
    // canonicalize into; cargo never packages a plugin beside the test
    // binary.
    let plugins = support::StagedPlugins::stage("workspace-menu");
    command.env(
        made_platform::PLUGIN_DIR_ENV,
        plugins.package("opencode-made"),
    );
    let output = command.output().unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let grok_launches = std::fs::read_to_string(&grok_sentinel)
        .map(|content| content.lines().filter(|line| *line == "invoked").count())
        .unwrap_or(0);
    let opencode_launches = std::fs::read_to_string(&opencode_sentinel)
        .map(|content| content.lines().filter(|line| *line == "invoked").count())
        .unwrap_or(0);
    assert_eq!(grok_launches, 1, "the menu test must launch grok once");
    assert_eq!(
        opencode_launches, 1,
        "the menu test must still launch OpenCode once"
    );
    true
}

#[cfg(unix)]
fn wait_for_capture(path: &std::path::Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match std::fs::read_to_string(path) {
            Ok(content) if !content.is_empty() => return content,
            _ if Instant::now() >= deadline => {
                return std::fs::read_to_string(path).unwrap_or_default();
            }
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn type_command(workbench: &mut made_app::Workbench, command: &str) {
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

fn isolated_opencode_config_path() -> PathBuf {
    use made_platform::Platform;
    made_platform::host_platform()
        .app_paths()
        .expect("isolated app paths")
        .opencode_config_path
}

fn credentials(workbench: &made_app::Workbench) -> Value {
    let content = workbench
        .terminal()
        .unwrap()
        .options()
        .env
        .iter()
        .find(|(key, _)| key == made_bridge::config::CONFIG_CONTENT_ENV)
        .unwrap()
        .1
        .to_str()
        .unwrap();
    let config: Value = serde_json::from_str(content).unwrap();
    config["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|entry| entry.get("options")?.get("made").cloned())
        .unwrap()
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
    let token = options["token"].as_str().unwrap();
    let pane_id = options["paneId"].as_str().unwrap();
    let mut socket = try_connect(options, token, pane_id);
    assert_eq!(read(&mut socket)["type"], "welcome");
    socket
}

fn try_connect(options: &Value, token: &str, pane_id: &str) -> WebSocket<TcpStream> {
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
        json!({"type":"hello", "protocolVersion":1, "token":token, "paneId":pane_id, "pluginVersion":"test", "opencodeVersion":"2.1.4", "pid":123, "cwd":"/"}),
    );
    socket
}

fn state(socket: &mut WebSocket<TcpStream>, revision: u64, directory: &std::path::Path) {
    send(
        socket,
        json!({"type":"state", "revision":revision, "activeSessionID":"shared-id", "tabsEnabled":true,
        "sessions":[{"sessionID":"shared-id", "title":"Owned session", "active":true, "busy":false, "attention":false, "unread":false,
        "promptPulse":0, "renaming":false, "directory":directory, "subpath":null, "projectID":null}]}),
    );
}

fn state_with_view(
    socket: &mut WebSocket<TcpStream>,
    revision: u64,
    view: Option<&std::path::Path>,
) {
    send(
        socket,
        json!({"type":"state", "revision":revision, "activeSessionID":null, "tabsEnabled":true,
        "sessions":[],
        "viewDirectory": view.map(|path| path.to_string_lossy().into_owned())}),
    );
}

fn pump_until(model: &mut AppModel, ctx: &egui::Context, predicate: impl Fn(&AppModel) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !predicate(model) && Instant::now() < deadline {
        model.logic(ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(predicate(model), "runtime did not reach expected state");
}

#[test]
fn real_bridges_keep_state_focus_epochs_and_late_deliveries_tab_local() {
    if isolated("real_bridges_keep_state_focus_epochs_and_late_deliveries_tab_local") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut options = AppOptions::new();
    options.started_at = Instant::now() - Duration::from_secs(30);
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), options);
    let ctx = egui::Context::default();
    for _ in 0..3 {
        open(&mut model, &root);
    }
    let ids: Vec<_> = model.workspace_ids().collect();
    let configs: Vec<_> = ids
        .iter()
        .map(|id| credentials(model.workspace(*id).unwrap()))
        .collect();
    assert_ne!(configs[0]["token"], configs[1]["token"]);
    assert_ne!(configs[0]["bridgeUrl"], configs[1]["bridgeUrl"]);
    let mut sockets: Vec<_> = configs.iter().map(connect).collect();
    let dirs: Vec<_> = ["agent-a", "agent-b", "agent-c"]
        .iter()
        .map(|name| {
            let path = root.join(name);
            std::fs::create_dir(&path).unwrap();
            path
        })
        .collect();
    for (socket, dir) in sockets.iter_mut().zip(&dirs) {
        state(socket, 99, dir);
    }
    pump_until(&mut model, &ctx, |model| {
        ids.iter()
            .zip(&dirs)
            .all(|(id, dir)| model.workspace(*id).unwrap().explorer_root() == Some(dir.as_path()))
    });
    for id in &ids {
        let owner = model.workspace(*id).unwrap();
        assert_eq!(
            owner.integration().report().connection_id,
            Some(1),
            "connection numbers are bridge-local"
        );
        assert_eq!(owner.session_map().active_session_id(), Some("shared-id"));
    }
    model.workspace_mut(ids[0]).unwrap().focus_session("next-a");
    model.workspace_mut(ids[1]).unwrap().focus_session("next-b");
    let a = read(&mut sockets[0]);
    let b = read(&mut sockets[1]);
    assert_eq!(a["type"], "focus");
    assert_eq!(b["type"], "focus");
    assert_eq!(
        a["requestID"], b["requestID"],
        "request ids are intentionally local, not global"
    );
    send(
        &mut sockets[0],
        json!({"type":"focus_result", "requestID":a["requestID"], "ok":true}),
    );
    pump_until(&mut model, &ctx, |model| {
        !model
            .workspace(ids[0])
            .unwrap()
            .focus_controller()
            .is_in_flight()
    });
    assert!(model
        .workspace(ids[1])
        .unwrap()
        .focus_controller()
        .is_in_flight());
    let mut replacement = connect(&configs[2]);
    state(&mut replacement, 1, &dirs[0]);
    pump_until(&mut model, &ctx, |model| {
        model.workspace(ids[2]).unwrap().explorer_root() == Some(dirs[0].as_path())
    });
    assert_eq!(
        model
            .workspace(ids[2])
            .unwrap()
            .integration()
            .last_revision(),
        Some(1)
    );
    assert_eq!(
        model.workspace(ids[1]).unwrap().explorer_root(),
        Some(dirs[1].as_path())
    );
    let _ = sockets[2].send(Message::Text(json!({"type":"state", "revision":1000, "activeSessionID":null, "tabsEnabled":true, "sessions":[]}).to_string().into()));
    model.logic(&ctx);
    assert_eq!(
        model.workspace(ids[2]).unwrap().explorer_root(),
        Some(dirs[0].as_path())
    );
    assert!(model.close_workspace(ids[0]));
    let _ = sockets[0].send(Message::Text(
        json!({"type":"focus_result", "requestID":a["requestID"], "ok":false, "error":"late"})
            .to_string()
            .into(),
    ));
    open(&mut model, &root);
    assert!(model.active_workspace_id().unwrap() > ids[2]);
    model.logic(&ctx);
    assert!(model
        .workspace(ids[1])
        .unwrap()
        .focus_controller()
        .is_in_flight());
    if made_platform::PlatformFamily::current() != made_platform::PlatformFamily::Windows {
        type_command(
            model.workspace_mut(ids[1]).unwrap(),
            &format!("cd '{}'", dirs[2].display()),
        );
        pump_until(&mut model, &ctx, |model| {
            model.workspace(ids[1]).unwrap().shell_cwd() == dirs[2]
        });
        assert_eq!(
            model.workspace(ids[1]).unwrap().explorer_root(),
            Some(dirs[1].as_path()),
            "connected agent keeps precedence over real shell cd"
        );
    }
    send(
        &mut sockets[1],
        json!({"type":"goodbye", "reason":"normal exit"}),
    );
    let fallback =
        if made_platform::PlatformFamily::current() != made_platform::PlatformFamily::Windows {
            dirs[2].as_path()
        } else {
            root.as_path()
        };
    pump_until(&mut model, &ctx, |model| {
        model.workspace(ids[1]).unwrap().explorer_root() == Some(fallback)
    });
    assert_eq!(
        model.workspace(ids[2]).unwrap().explorer_root(),
        Some(dirs[0].as_path())
    );
    assert!(model
        .workspace(ids[2])
        .unwrap()
        .terminal()
        .unwrap()
        .is_running());
}

fn open(model: &mut AppModel, path: &std::path::Path) {
    model.open_plan(LaunchPlan::open(path, WorkspaceSource::Picker).unwrap());
    model.ensure_workbench();
}

#[test]
fn view_directory_follow_switches_root_invalidates_preview_and_reports_source() {
    if isolated("view_directory_follow_switches_root_invalidates_preview_and_reports_source") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    let view = root.join("view");
    let missing = root.join("missing-view");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&view).unwrap();
    let preview_file = workspace.join("preview.txt");
    std::fs::write(&preview_file, "previewed content\n").unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    open(&mut model, &workspace);

    let config = credentials(model.workbench().unwrap());
    let mut socket = connect(&config);
    state(&mut socket, 1, &workspace);
    pump_until(&mut model, &ctx, |model| {
        model.workbench().unwrap().root_source() == "opencode"
    });
    assert_eq!(
        model.workbench().unwrap().explorer_root(),
        Some(workspace.as_path())
    );

    model
        .workbench_mut()
        .unwrap()
        .explorer_mut()
        .unwrap()
        .open_preview(preview_file);
    pump_until(&mut model, &ctx, |model| {
        model
            .workbench()
            .unwrap()
            .explorer()
            .unwrap()
            .preview_document()
            .is_some()
    });

    // A connected view directory replaces the shell root once the session is
    // gone and invalidates preview work for the previous root.
    state_with_view(&mut socket, 2, Some(&view));
    pump_until(&mut model, &ctx, |model| {
        model.workbench().unwrap().explorer_root() == Some(view.as_path())
    });
    {
        let workbench = model.workbench().unwrap();
        assert_eq!(workbench.root_source(), "opencode");
        assert!(
            workbench.explorer().unwrap().preview_document().is_none(),
            "the preview for the previous root is invalidated"
        );
        let diagnostics = workbench.diagnostics_snapshot();
        assert_eq!(diagnostics.status, made_app::IntegrationStatus::Connected);
        assert_eq!(diagnostics.status_label, "connected");
        assert_eq!(diagnostics.active_session_id, None);
        assert_eq!(diagnostics.active_session_title, None);
        assert_eq!(diagnostics.active_root.as_deref(), Some(view.as_path()));
        assert_eq!(diagnostics.root_source.as_deref(), Some("opencode"));
        assert_eq!(diagnostics.view_directory.as_deref(), Some(view.as_path()));
        assert_eq!(diagnostics.view_directory_available, Some(true));
        assert_eq!(diagnostics.view_directory_reason, None);
        assert!(diagnostics.tabs_enabled);
        assert_eq!(diagnostics.plugin_version.as_deref(), Some("test"));
        assert_eq!(diagnostics.opencode_version.as_deref(), Some("2.1.4"));
        assert_eq!(diagnostics.protocol_version, Some(1));
        let text = diagnostics.to_text();
        for expected in [
            "status: connected",
            "active session: none",
            "root source: opencode",
            "view directory available: yes",
            "opencode plugin version: test",
            "opencode version: 2.1.4",
            "opencode protocol version: 1",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in {text}");
        }
    }

    // An unavailable view directory falls back to the shell root without
    // presenting an unavailable-root tree, and keeps the reason.
    let shell_fallback = model.workbench().unwrap().shell_cwd().to_path_buf();
    state_with_view(&mut socket, 3, Some(&missing));
    pump_until(&mut model, &ctx, |model| {
        model.workbench().unwrap().explorer_root() == Some(shell_fallback.as_path())
    });
    {
        let workbench = model.workbench().unwrap();
        assert_eq!(workbench.root_source(), "shell");
        assert_eq!(workbench.explorer().unwrap().root_unavailable(), None);
        let diagnostics = workbench.workspace_diagnostics_context();
        assert_eq!(
            diagnostics.view_directory.as_deref(),
            Some(missing.as_path())
        );
        assert_eq!(diagnostics.view_directory_available, Some(false));
        assert!(diagnostics
            .view_directory_reason
            .as_deref()
            .is_some_and(|reason| !reason.is_empty()));
    }

    // Recovery switches to the view root again.
    state_with_view(&mut socket, 4, Some(&view));
    pump_until(&mut model, &ctx, |model| {
        model.workbench().unwrap().explorer_root() == Some(view.as_path())
    });

    send(
        &mut socket,
        json!({"type":"goodbye", "reason":"normal exit"}),
    );
    pump_until(&mut model, &ctx, |model| {
        model.workbench().unwrap().explorer_root() == Some(shell_fallback.as_path())
    });
    let workbench = model.workbench().unwrap();
    assert_eq!(workbench.root_source(), "shell");
    assert_eq!(
        workbench.workspace_diagnostics_context().view_directory,
        None
    );
}

#[test]
fn view_directories_stay_isolated_across_live_workspaces() {
    if isolated("view_directories_stay_isolated_across_live_workspaces") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let first = root.join("first");
    let second = root.join("second");
    let first_view = root.join("first-view");
    let second_view = root.join("second-view");
    for path in [&first, &second, &first_view, &second_view] {
        std::fs::create_dir(path).unwrap();
    }
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    open(&mut model, &first);
    let first_id = model.active_workspace_id().unwrap();
    open(&mut model, &second);
    let second_id = model.active_workspace_id().unwrap();
    assert_ne!(first_id, second_id);

    let first_config = credentials(model.workspace(first_id).unwrap());
    let second_config = credentials(model.workspace(second_id).unwrap());
    let mut first_socket = connect(&first_config);
    let mut second_socket = connect(&second_config);
    state_with_view(&mut first_socket, 1, Some(&first_view));
    state_with_view(&mut second_socket, 1, Some(&second_view));
    pump_until(&mut model, &ctx, |model| {
        model.workspace(first_id).unwrap().explorer_root() == Some(first_view.as_path())
            && model.workspace(second_id).unwrap().explorer_root() == Some(second_view.as_path())
    });

    for (id, view) in [
        (first_id, first_view.as_path()),
        (second_id, second_view.as_path()),
    ] {
        let workbench = model.workspace(id).unwrap();
        assert_eq!(workbench.root_source(), "opencode");
        let diagnostics = workbench.diagnostics_snapshot();
        assert_eq!(diagnostics.status_label, "connected");
        assert_eq!(diagnostics.active_session_id, None);
        assert_eq!(diagnostics.active_root.as_deref(), Some(view));
        assert_eq!(diagnostics.root_source.as_deref(), Some("opencode"));
        assert_eq!(diagnostics.view_directory.as_deref(), Some(view));
        assert_eq!(diagnostics.view_directory_available, Some(true));
    }

    // Closing one workbench must not clear or change the other's view state.
    assert!(model.close_workspace(first_id));
    assert!(model.workspace(first_id).is_none());
    {
        let workbench = model.workspace(second_id).unwrap();
        assert_eq!(
            workbench.explorer_root(),
            Some(second_view.as_path()),
            "the surviving workspace keeps its own view root"
        );
        assert_eq!(workbench.root_source(), "opencode");
        let diagnostics = workbench.diagnostics_snapshot();
        assert_eq!(
            diagnostics.view_directory.as_deref(),
            Some(second_view.as_path())
        );
        assert_eq!(diagnostics.view_directory_available, Some(true));
        assert_eq!(diagnostics.root_source.as_deref(), Some("opencode"));
    }

    // The surviving bridge connection still accepts its own view state.
    state_with_view(&mut second_socket, 2, Some(&second_view));
    pump_until(&mut model, &ctx, |model| {
        model.workspace(second_id).unwrap().explorer_root() == Some(second_view.as_path())
    });
    assert_eq!(
        model
            .workspace(second_id)
            .unwrap()
            .diagnostics_snapshot()
            .view_directory
            .as_deref(),
        Some(second_view.as_path())
    );
}

#[test]
fn three_live_tabs_keep_independent_resources_and_close_only_the_owner() {
    if isolated("three_live_tabs_keep_independent_resources_and_close_only_the_owner") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut options = AppOptions::new();
    options.started_at = Instant::now() - Duration::from_secs(30);
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), options);
    let ctx = egui::Context::default();
    let mut ids = Vec::new();
    let mut pids = Vec::new();
    let mut panes = Vec::new();
    let mut bootstraps = Vec::new();
    let mut configs = Vec::new();
    let first_spawn = Instant::now();
    for name in ["one", "two", "three"] {
        let path = root.join(name);
        std::fs::create_dir(&path).unwrap();
        open(&mut model, &path);
        ids.push(model.active_workspace_id().unwrap());
        let workbench = model.workbench().unwrap();
        pids.push(workbench.terminal().unwrap().pid().unwrap());
        panes.push(workbench.pane_id().to_owned());
        bootstraps.push(
            workbench
                .terminal()
                .unwrap()
                .bootstrap_directory()
                .map(std::path::Path::to_path_buf),
        );
        configs.push(workbench.terminal().unwrap().options().env.clone());
        assert_eq!(workbench.explorer_root(), Some(path.as_path()));
        assert_eq!(workbench.left_surface(), LeftSurface::Terminal);
        assert_eq!(
            workbench.integration().status(),
            made_app::IntegrationStatus::Unsupported
        );
        let diagnostics = workbench.diagnostics_snapshot();
        assert_eq!(diagnostics.status_label, "unsupported");
        assert_eq!(diagnostics.reason, "OpenCode is not on PATH.");
        assert_eq!(
            diagnostics.workspace_identity.as_deref(),
            Some(workbench.pane_id()),
            "diagnostics identify the selected workspace, not a global process"
        );
        assert_eq!(
            diagnostics.active_root.as_deref(),
            Some(path.as_path()),
            "diagnostics expose the effective root"
        );
        assert_eq!(diagnostics.root_source.as_deref(), Some("shell"));
        assert!(
            diagnostics.cwd_supported.is_some(),
            "diagnostics expose shell cwd capability"
        );
        assert!(
            diagnostics
                .cwd_reason
                .as_deref()
                .is_some_and(|reason| !reason.is_empty()),
            "diagnostics expose the cwd capability or fallback reason"
        );
    }
    assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(pids.windows(2).all(|pair| pair[0] != pair[1]));
    assert!(panes.windows(2).all(|pair| pair[0] != pair[1]));
    assert!(
        configs.windows(2).all(|pair| pair[0] != pair[1]),
        "each launch must inject distinct bridge credentials/endpoints"
    );
    assert!(model.switch_workspace(ids[0]));
    model.workbench_mut().unwrap().set_explorer_width(333.0);
    model.workbench_mut().unwrap().set_explorer_visible(false);
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    // A loaded host can start a shell or tick a tab later than the fixed
    // window above; wait on the condition, bounded, before asserting it.
    let settled = Instant::now() + Duration::from_secs(10);
    while ids.iter().any(|id| {
        let workbench = model.workspace(*id).unwrap();
        !workbench.terminal().unwrap().is_running() || workbench.tick_count() <= 1
    }) && Instant::now() < settled
    {
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    for (index, id) in ids.iter().enumerate() {
        let workbench = model.workspace(*id).unwrap();
        let terminal = workbench.terminal().unwrap();
        // Distinguish a shell that exited (exit status set) from one whose
        // monitor failed or that never produced output.
        assert!(
            terminal.is_running(),
            "workspace {index} ({}) shell is not running {:?} after the first spawn: \
             pid {:?} (spawned {:?}), exit {:?}, monitor error {:?}, status {:?}, \
             {} output bytes, {} ticks",
            ["one", "two", "three"][index],
            first_spawn.elapsed(),
            terminal.pid(),
            pids[index],
            terminal.exit_status(),
            terminal.monitor_error(),
            terminal.shell_status_label(),
            terminal.output_bytes(),
            workbench.tick_count(),
        );
        assert!(workbench.tick_count() > 1);
        assert_eq!(workbench.paint_count(), 0);
        assert_eq!(
            workbench.integration().status(),
            made_app::IntegrationStatus::Unsupported,
            "elapsed time must not replace the not-on-PATH row"
        );
    }
    assert!(model.close_workspace(ids[1]));
    if let Some(path) = &bootstraps[1] {
        assert!(!path.exists());
    }
    assert!(model.workspace(ids[1]).is_none());
    assert!(!model.switch_workspace(ids[1]));
    assert_eq!(model.workbench().unwrap().explorer_width(), 333.0);
    assert!(!model.workbench().unwrap().explorer_visible());
    assert!(model
        .workspace(ids[2])
        .unwrap()
        .terminal()
        .unwrap()
        .is_running());
    open(&mut model, &root);
    let newest = model.active_workspace_id().unwrap();
    assert!(newest > ids[2]);
    model.begin_new_workspace();
    assert!(model.is_picker());
    assert!(model.cancel_picker());
    assert_eq!(model.active_workspace_id(), Some(newest));
    for id in [ids[0], ids[2], newest] {
        assert!(model.close_workspace(id));
    }
    assert!(model.is_picker());
    assert!(model.workbench().is_none());
    assert_eq!(model.workspace_count(), 0);
    for path in bootstraps.into_iter().flatten() {
        assert!(!path.exists());
    }
}

#[test]
fn isolated_real_bash_cd_follows_hidden_tabs_without_painting() {
    if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
        return;
    }
    if isolated("isolated_real_bash_cd_follows_hidden_tabs_without_painting") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let target = root.join("space café");
    std::fs::create_dir(&target).unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    for _ in 0..3 {
        open(&mut model, &root);
    }
    let ids: Vec<_> = model.workspace_ids().collect();
    let ctx = egui::Context::default();
    let first_spawn = Instant::now();
    // Same per-shell report as the three-tab liveness check: distinguish a
    // shell that exited, lost its monitor, or never produced output.
    let report = |model: &AppModel, index: usize| {
        let workbench = model.workspace(ids[index]).unwrap();
        let terminal = workbench.terminal().unwrap();
        format!(
            "workspace {index} after {:?} since the first spawn: pid {:?}, exit {:?}, \
             monitor error {:?}, status {:?}, {} output bytes, {} ticks",
            first_spawn.elapsed(),
            terminal.pid(),
            terminal.exit_status(),
            terminal.monitor_error(),
            terminal.shell_status_label(),
            terminal.output_bytes(),
            workbench.tick_count(),
        )
    };
    // Bounded wait until every shell has drawn its first output (its prompt),
    // so the commands below are typed into a started shell on slow runners.
    let ready_deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < ready_deadline
        && !ids.iter().all(|id| {
            model
                .workspace(*id)
                .and_then(|workspace| workspace.terminal())
                .is_some_and(|terminal| terminal.output_bytes() > 0)
        })
    {
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(10));
    }
    let not_ready: Vec<_> = (0..ids.len())
        .filter(|index| {
            model
                .workspace(ids[*index])
                .unwrap()
                .terminal()
                .unwrap()
                .output_bytes()
                == 0
        })
        .map(|index| report(&model, index))
        .collect();
    assert!(
        not_ready.is_empty(),
        "shells produced no output within the 30s ready wait:\n{}",
        not_ready.join("\n")
    );
    for id in &ids {
        type_command(
            model.workspace_mut(*id).unwrap(),
            "for i in {1..2000}; do printf 'hidden output\\n'; done",
        );
    }
    type_command(
        model.workspace_mut(ids[0]).unwrap(),
        &format!("cd '{}'", target.display()),
    );
    // Hosted macOS arm64 runners can take longer to drain the 2000-line shell
    // command. The assertion still requires every hidden tab to produce the
    // output; only the observation window grows.
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        model.logic(&ctx);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 620.0),
                )),
                ..Default::default()
            },
            |ui| model.ui(ui),
        );
        output.textures_delta.clear();
        if model.workspace(ids[0]).unwrap().explorer_root() == Some(target.as_path())
            && ids.iter().all(|id| {
                model
                    .workspace(*id)
                    .unwrap()
                    .terminal()
                    .unwrap()
                    .output_bytes()
                    > 2000
            })
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        model.workspace(ids[0]).unwrap().explorer_root(),
        Some(target.as_path()),
        "cd did not reach the explorer: {}",
        report(&model, 0)
    );
    for (index, id) in ids[..2].iter().enumerate() {
        let terminal = model.workspace(*id).unwrap().terminal().unwrap();
        assert!(
            terminal.output_bytes() > 2000,
            "hidden output did not arrive: {}",
            report(&model, index)
        );
        assert_eq!(terminal.grid_paint_count(), 0, "{}", report(&model, index));
        assert!(!terminal.is_focused(), "{}", report(&model, index));
    }
    assert!(
        model
            .workbench()
            .unwrap()
            .terminal()
            .unwrap()
            .grid_paint_count()
            > 0
    );
    assert_eq!(
        model.workspace(ids[1]).unwrap().explorer_root(),
        Some(root.as_path())
    );
    let old_pid = model.workspace(ids[0]).unwrap().terminal().unwrap().pid();
    model.switch_workspace(ids[0]);
    model.logic(&ctx);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| model.ui(ui));
    output.textures_delta.clear();
    assert_eq!(
        model.workbench().unwrap().terminal().unwrap().pid(),
        old_pid
    );
    model
        .workbench_mut()
        .unwrap()
        .set_left_surface(LeftSurface::Preview);
    let paints = model
        .workbench()
        .unwrap()
        .terminal()
        .unwrap()
        .grid_paint_count();
    model.logic(&ctx);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| model.ui(ui));
    output.textures_delta.clear();
    assert_eq!(
        model
            .workbench()
            .unwrap()
            .terminal()
            .unwrap()
            .grid_paint_count(),
        paints
    );
    assert!(!model.workbench().unwrap().terminal().unwrap().is_focused());
    model.workbench_mut().unwrap().close_preview();
    model.close_workspace(ids[2]);
    let marker = root.join("sibling-alive");
    type_command(
        model.workbench_mut().unwrap(),
        &format!("printf alive > '{}'", marker.display()),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while std::fs::read_to_string(&marker).ok().as_deref() != Some("alive")
        && Instant::now() < deadline
    {
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "alive");
}

#[test]
fn rejected_bridge_clients_cannot_reset_a_healthy_workspace() {
    if isolated("rejected_bridge_clients_cannot_reset_a_healthy_workspace") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let agent = root.join("agent-root");
    std::fs::create_dir(&agent).unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    open(&mut model, &workspace);

    let config = credentials(model.workbench().unwrap());
    let mut healthy = connect(&config);
    state(&mut healthy, 1, &agent);
    pump_until(&mut model, &ctx, |model| {
        model.workbench().unwrap().explorer_root() == Some(agent.as_path())
    });
    model.workbench_mut().unwrap().focus_session("next-session");
    assert!(model.workbench().unwrap().focus_controller().is_in_flight());
    let focus = read(&mut healthy);
    assert_eq!(focus["type"], "focus");

    let wrong_token = "0".repeat(64);
    let pane = config["paneId"].as_str().unwrap();
    for _ in 0..4 {
        let mut rejected = try_connect(&config, &wrong_token, pane);
        let _ = rejected.close(None);
    }

    // Drain the rejection events (and let the bridge settle) before checking.
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }

    let owner = model.workbench().unwrap();
    assert_eq!(
        owner.integration().status(),
        made_app::IntegrationStatus::Connected,
        "rejected clients must not degrade a healthy authenticated workspace"
    );
    assert_eq!(owner.integration().reason().code.code(), "connected");
    assert_eq!(owner.explorer_root(), Some(agent.as_path()));
    assert_eq!(owner.session_map().active_session_id(), Some("shared-id"));
    assert!(
        owner.focus_controller().is_in_flight(),
        "a foreign rejection must not cancel the current workspace's focus request"
    );

    send(
        &mut healthy,
        json!({"type":"focus_result", "requestID":focus["requestID"], "ok":true}),
    );
    pump_until(&mut model, &ctx, |model| {
        !model.workbench().unwrap().focus_controller().is_in_flight()
    });
    assert_eq!(
        model.workbench().unwrap().integration().status(),
        made_app::IntegrationStatus::Connected
    );
}

#[test]
fn unavailable_authoritative_root_invalidates_preview_and_recovers() {
    if isolated("unavailable_authoritative_root_invalidates_preview_and_recovers") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let preview_file = workspace.join("preview.txt");
    std::fs::write(&preview_file, "previewed content\n").unwrap();
    let missing = root.join("removed-agent-root");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    open(&mut model, &workspace);

    let config = credentials(model.workbench().unwrap());
    let mut healthy = connect(&config);
    state(&mut healthy, 1, &workspace);
    pump_until(&mut model, &ctx, |model| {
        let workbench = model.workbench().unwrap();
        workbench
            .explorer()
            .is_some_and(|explorer| explorer.is_root_ready())
    });
    let generation = model.workbench().unwrap().explorer().unwrap().generation();
    model
        .workbench_mut()
        .unwrap()
        .explorer_mut()
        .unwrap()
        .open_preview(preview_file);
    pump_until(&mut model, &ctx, |model| {
        model
            .workbench()
            .unwrap()
            .explorer()
            .unwrap()
            .preview_document()
            .is_some()
    });

    state(&mut healthy, 2, &missing);
    pump_until(&mut model, &ctx, |model| {
        model
            .workbench()
            .unwrap()
            .explorer()
            .unwrap()
            .root_unavailable()
            .is_some()
    });
    {
        let workbench = model.workbench().unwrap();
        let explorer = workbench.explorer().unwrap();
        assert_eq!(
            workbench.explorer_root(),
            Some(workspace.as_path()),
            "the last usable root stays displayed"
        );
        assert!(
            explorer.generation() > generation,
            "the unavailable effective root advances the generation"
        );
        assert!(
            explorer.preview_document().is_none(),
            "the preview and pending reads for the previous root are invalidated"
        );
        assert_eq!(
            workbench.left_surface(),
            LeftSurface::Terminal,
            "invalidating the root returns to the terminal"
        );
    }

    // The same unavailable identity must not advance the generation again.
    let unavailable_generation = model.workbench().unwrap().explorer().unwrap().generation();
    state(&mut healthy, 3, &missing);
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        model.workbench().unwrap().explorer().unwrap().generation(),
        unavailable_generation
    );

    // A -> unavailable B -> disconnect -> A clears the banner even though the
    // pathname stayed the same.
    send(
        &mut healthy,
        json!({"type":"goodbye", "reason":"normal exit"}),
    );
    pump_until(&mut model, &ctx, |model| {
        model
            .workbench()
            .unwrap()
            .explorer()
            .unwrap()
            .root_unavailable()
            .is_none()
    });
    assert_eq!(
        model.workbench().unwrap().explorer_root(),
        Some(workspace.as_path())
    );
    assert_eq!(
        model.workbench().unwrap().explorer().unwrap().generation(),
        unavailable_generation,
        "falling back to the same path clears the marker without a new root identity"
    );

    // Recovery to the now-available authoritative directory switches normally.
    std::fs::create_dir(&missing).unwrap();
    let mut recovered = connect(&config);
    state(&mut recovered, 1, &missing);
    pump_until(&mut model, &ctx, |model| {
        model.workbench().unwrap().explorer_root() == Some(missing.as_path())
    });
    let workbench = model.workbench().unwrap();
    assert_eq!(workbench.explorer().unwrap().root_unavailable(), None);
    assert!(workbench.explorer().unwrap().generation() > unavailable_generation);
}

#[test]
fn deleting_the_last_usable_agent_root_clears_an_open_preview() {
    if isolated("deleting_the_last_usable_agent_root_clears_an_open_preview") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let agent = root.join("last-usable-agent-root");
    std::fs::create_dir(&agent).unwrap();
    let preview_file = agent.join("preview.txt");
    std::fs::write(&preview_file, "agent preview\n").unwrap();
    let missing = root.join("removed-agent-root");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    open(&mut model, &workspace);

    let config = credentials(model.workbench().unwrap());
    let mut healthy = connect(&config);
    state(&mut healthy, 1, &agent);
    pump_until(&mut model, &ctx, |model| {
        let workbench = model.workbench().unwrap();
        workbench.explorer_root() == Some(agent.as_path())
            && workbench
                .explorer()
                .is_some_and(|explorer| explorer.is_root_ready())
    });
    model
        .workbench_mut()
        .unwrap()
        .explorer_mut()
        .unwrap()
        .open_preview(preview_file);
    let preview_deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < preview_deadline {
        model.logic(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| model.ui(ui));
        output.textures_delta.clear();
        model.logic(&ctx);
        if model.workbench().unwrap().left_surface() == LeftSurface::Preview
            && model
                .workbench()
                .unwrap()
                .explorer()
                .unwrap()
                .preview_document()
                .is_some()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        model.workbench().unwrap().left_surface(),
        LeftSurface::Preview
    );

    // The loaded preview's root is the last usable tree. Remove it before the
    // active session reports a different unavailable directory.
    #[cfg(windows)]
    {
        // Windows can refuse recursive deletion while a handle under the
        // watched root is still open, even though notify opens the directory
        // watch with delete sharing. Renaming removes the root from its watched
        // path without losing the unavailable-root scenario; the tempdir owns
        // cleanup.
        std::fs::rename(&agent, root.join("deleted-agent-root")).unwrap();
    }
    #[cfg(not(windows))]
    std::fs::remove_dir_all(&agent).unwrap();
    state(&mut healthy, 2, &missing);
    pump_until(&mut model, &ctx, |model| {
        model
            .workbench()
            .unwrap()
            .explorer()
            .unwrap()
            .root_unavailable()
            .is_some()
    });
    {
        let workbench = model.workbench().unwrap();
        let explorer = workbench.explorer().unwrap();
        assert_eq!(
            workbench.explorer_root(),
            Some(agent.as_path()),
            "the deleted last usable root remains the displayed identity"
        );
        assert!(
            explorer.preview_document().is_none(),
            "keep-cached-tree unavailability must clear the preview document"
        );
        assert!(
            explorer.preview_path().is_none(),
            "pending preview reads for the deleted tree are invalidated"
        );
        assert_eq!(workbench.left_surface(), LeftSurface::Terminal);
        assert!(workbench.terminal().unwrap().is_running());
    }

    // Root recovery switches normally and never restores the stale preview.
    std::fs::create_dir(&missing).unwrap();
    state(&mut healthy, 3, &missing);
    pump_until(&mut model, &ctx, |model| {
        model.workbench().unwrap().explorer_root() == Some(missing.as_path())
    });
    let workbench = model.workbench().unwrap();
    assert!(workbench.explorer().unwrap().root_unavailable().is_none());
    assert!(workbench.explorer().unwrap().preview_document().is_none());
    assert_eq!(workbench.left_surface(), LeftSurface::Terminal);
}

/// The root goes and is back between two looks of the worker, which saw it
/// there both times. Windows keeps the folder a shell is in.
#[cfg(unix)]
fn root_gone_and_back_between_two_looks(shell_error: bool) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    open(&mut model, &workspace);
    let id = model.active_workspace_id().unwrap();
    let unavailable = |model: &AppModel| {
        let explorer = model.workbench().unwrap().explorer().unwrap();
        explorer.root_unavailable().is_some()
    };
    model
        .workspace_mut(id)
        .unwrap()
        .set_shell_root_revalidation_interval(Duration::from_secs(2));
    if shell_error {
        // The sleep keeps back the prompt, which reports the right folder.
        type_command(
            model.workspace_mut(id).unwrap(),
            "printf '\\033]7;file:///made-no-such-folder\\007'; sleep 60",
        );
        pump_until(&mut model, &ctx, |model| {
            model.workbench().unwrap().shell_cwd_error().is_some()
        });
        assert!(unavailable(&model));
    }
    // The first report takes back the mark that the error itself made.
    let config = credentials(model.workbench().unwrap());
    let mut bridge = connect(&config);
    state_with_view(&mut bridge, 1, None);
    pump_until(&mut model, &ctx, |model| !unavailable(model));
    // The worker's first look finds the root.
    let looked = Instant::now() + Duration::from_millis(500);
    pump_until(&mut model, &ctx, |_| Instant::now() >= looked);
    assert_eq!(
        model.workbench().unwrap().explorer_root(),
        Some(workspace.as_path())
    );

    std::fs::remove_dir_all(&workspace).unwrap();
    state_with_view(&mut bridge, 2, None);
    pump_until(&mut model, &ctx, unavailable);
    std::fs::create_dir(&workspace).unwrap();
    let back = Instant::now();
    pump_until(&mut model, &ctx, |model| !unavailable(model));
    assert!(
        back.elapsed() < Duration::from_secs(10),
        "shown again only after {:?}",
        back.elapsed()
    );
}

#[cfg(unix)]
#[test]
fn a_root_back_before_the_next_look_is_shown_again() {
    if isolated("a_root_back_before_the_next_look_is_shown_again") {
        return;
    }
    root_gone_and_back_between_two_looks(false);
}

#[cfg(unix)]
#[test]
fn a_root_that_is_back_is_shown_again_after_a_shell_error() {
    if isolated("a_root_that_is_back_is_shown_again_after_a_shell_error") {
        return;
    }
    root_gone_and_back_between_two_looks(true);
}

#[test]
fn releasing_an_agent_root_with_no_usable_fallback_clears_the_preview() {
    if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
        return;
    }
    if isolated("releasing_an_agent_root_with_no_usable_fallback_clears_the_preview") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let agent = root.join("agent-root");
    std::fs::create_dir(&agent).unwrap();
    let preview_file = agent.join("preview.txt");
    std::fs::write(&preview_file, "preview\n").unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    open(&mut model, &workspace);
    let id = model.active_workspace_id().unwrap();
    model
        .workspace_mut(id)
        .unwrap()
        .set_shell_root_revalidation_interval(Duration::from_millis(25));

    let config = credentials(model.workbench().unwrap());
    let mut healthy = connect(&config);
    state(&mut healthy, 1, &agent);
    pump_until(&mut model, &ctx, |model| {
        model.workbench().unwrap().explorer_root() == Some(agent.as_path())
    });
    model
        .workbench_mut()
        .unwrap()
        .explorer_mut()
        .unwrap()
        .open_preview(preview_file);
    let preview_deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < preview_deadline {
        model.logic(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| model.ui(ui));
        output.textures_delta.clear();
        model.logic(&ctx);
        if model.workbench().unwrap().left_surface() == LeftSurface::Preview
            && model
                .workbench()
                .unwrap()
                .explorer()
                .unwrap()
                .preview_document()
                .is_some()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        model.workbench().unwrap().left_surface(),
        LeftSurface::Preview
    );

    // Remove both the agent root and the fallback workspace before release.
    std::fs::remove_dir_all(&agent).unwrap();
    std::fs::remove_dir_all(&workspace).unwrap();
    send(
        &mut healthy,
        json!({"type":"goodbye", "reason":"normal exit"}),
    );
    pump_until(&mut model, &ctx, |model| {
        model
            .workbench()
            .unwrap()
            .explorer()
            .unwrap()
            .root_unavailable()
            .is_some()
    });
    let displayed_root = {
        let workbench = model.workbench().unwrap();
        assert_eq!(workbench.left_surface(), LeftSurface::Terminal);
        assert!(workbench.explorer().unwrap().preview_document().is_none());
        assert!(workbench.explorer().unwrap().preview_path().is_none());
        assert!(workbench.terminal().unwrap().is_running());
        workbench.explorer_root().unwrap().to_path_buf()
    };

    // Recovering the displayed root clears the marker without reviving the
    // preview or the hidden terminal input path.
    std::fs::create_dir(&displayed_root).unwrap();
    pump_until(&mut model, &ctx, |model| {
        model
            .workbench()
            .unwrap()
            .explorer()
            .unwrap()
            .root_unavailable()
            .is_none()
    });
    let workbench = model.workbench().unwrap();
    assert_eq!(workbench.left_surface(), LeftSurface::Terminal);
    assert!(workbench.explorer().unwrap().preview_document().is_none());
}

#[test]
fn bad_shell_cwd_does_not_mark_an_authoritative_agent_root_unavailable() {
    if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
        return;
    }
    if isolated("bad_shell_cwd_does_not_mark_an_authoritative_agent_root_unavailable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let agent = root.join("agent-root");
    std::fs::create_dir(&agent).unwrap();
    let bad_shell = root.join("missing-shell-cwd");
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    open(&mut model, &workspace);

    let config = credentials(model.workbench().unwrap());
    let mut healthy = connect(&config);
    state(&mut healthy, 1, &agent);
    pump_until(&mut model, &ctx, |model| {
        model.workbench().unwrap().explorer_root() == Some(agent.as_path())
    });
    type_command(
        model.workbench_mut().unwrap(),
        &format!(
            "printf '\\033]7;file://localhost{}\\007'; exec sleep 2",
            bad_shell.display()
        ),
    );

    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && model.workbench().unwrap().shell_cwd_error().is_none() {
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    let workbench = model.workbench().unwrap();
    assert!(
        workbench.shell_cwd_error().is_some(),
        "the bad shell report should be tracked separately"
    );
    assert_eq!(workbench.explorer_root(), Some(agent.as_path()));
    assert_eq!(
        workbench.explorer().unwrap().root_unavailable(),
        None,
        "a bad shell cwd must not mark the authoritative agent root unavailable"
    );
    assert_eq!(
        workbench.integration().status(),
        made_app::IntegrationStatus::Connected
    );
}

#[test]
fn shutdown_diagnostics_preserve_workspace_capability_versions_and_metrics() {
    if isolated("shutdown_diagnostics_preserve_workspace_capability_versions_and_metrics") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("diagnostics-workspace");
    std::fs::create_dir(&workspace).unwrap();
    let plan = LaunchPlan::open(&workspace, WorkspaceSource::Picker).unwrap();
    let cwd = plan.terminal_cwd().to_path_buf();
    let mut workbench =
        made_app::Workbench::start(Some(plan), None, cwd, TerminalTarget::Shell, Instant::now());

    let identity = workbench.pane_id().to_owned();
    let shell_cwd = workbench.shell_cwd().to_path_buf();
    let capability = workbench
        .shell_cwd_capability()
        .expect("the isolated bash launch exposes a cwd capability");
    let supported = capability.is_supported();
    let reason = capability.reason.clone();
    let token = credentials(&workbench)["token"]
        .as_str()
        .expect("bridge token")
        .to_owned();
    let log_path = workbench.diagnostics().log_location().to_path_buf();
    assert!(!log_path.as_os_str().is_empty(), "diagnostics log path");

    workbench.shutdown();

    let view = workbench.diagnostics_snapshot();
    assert_eq!(view.workspace_identity.as_deref(), Some(identity.as_str()));
    assert_eq!(view.shell_cwd.as_ref(), Some(&shell_cwd));
    assert_eq!(view.cwd_supported, Some(supported));
    assert_eq!(view.cwd_reason.as_deref(), Some(reason.as_str()));
    assert_eq!(view.root_source.as_deref(), Some("shell"));
    assert!(view.active_root.is_some());
    assert!(view.watcher.is_some());
    assert!(!view.app_version.is_empty());
    assert_eq!(
        workbench
            .shell_cwd_capability()
            .map(made_platform::ShellCwdCapability::is_supported),
        Some(supported),
        "the capability survives terminal shutdown for both diagnostics paths"
    );

    let text = std::fs::read_to_string(&log_path).unwrap();
    for expected in [
        format!("workspace identity: {identity}"),
        format!("shell cwd: {}", shell_cwd.display()),
        format!(
            "cwd reporting: {}",
            if supported {
                "supported"
            } else {
                "unsupported"
            }
        ),
        format!("cwd reason: {reason}"),
        "root source: shell".to_owned(),
        "effective root:".to_owned(),
        "watcher:".to_owned(),
        "status: inactive".to_owned(),
        "app version:".to_owned(),
        "frame_time:".to_owned(),
        "cwd_to_root:".to_owned(),
        "hidden_output_bytes=".to_owned(),
        "bridge_dropped_events=".to_owned(),
    ] {
        assert!(text.contains(&expected), "missing {expected:?} in {text}");
    }
    assert!(
        !text.contains(&token),
        "shutdown log leaked the bridge token"
    );
    let copied = workbench.sanitized_diagnostics_text();
    for expected in [
        format!("workspace identity: {identity}"),
        "cwd reporting:".to_owned(),
        "cwd reason:".to_owned(),
        "root source: shell".to_owned(),
        "effective root:".to_owned(),
        "performance:".to_owned(),
        "frame_time:".to_owned(),
        "counters: hidden_output_bytes=".to_owned(),
    ] {
        assert!(
            copied.contains(&expected),
            "copied diagnostics missing {expected:?} in {copied}"
        );
    }
    assert!(
        !copied.contains(token.as_str()),
        "copied diagnostics after shutdown leaked the bridge token"
    );
}

#[test]
fn deleted_in_place_shell_root_is_marked_unavailable_once_and_recovers() {
    if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
        return;
    }
    if isolated("deleted_in_place_shell_root_is_marked_unavailable_once_and_recovers") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    let target = workspace.join("deleted-in-place");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("kept.txt"), "tree row\n").unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    open(&mut model, &workspace);
    let id = model.active_workspace_id().unwrap();
    model
        .workspace_mut(id)
        .unwrap()
        .set_shell_root_revalidation_interval(Duration::from_millis(25));
    type_command(
        model.workspace_mut(id).unwrap(),
        &format!("cd '{}'", target.display()),
    );
    pump_until(&mut model, &ctx, |model| {
        model.workspace(id).unwrap().explorer_root() == Some(target.as_path())
    });
    pump_until(&mut model, &ctx, |model| {
        model
            .workspace(id)
            .unwrap()
            .explorer()
            .is_some_and(|explorer| explorer.is_root_ready())
    });
    assert!(
        model
            .workspace(id)
            .unwrap()
            .metrics()
            .cwd_to_root()
            .is_none(),
        "cwd-to-root finishes at the first explorer paint, not during logic"
    );
    model.logic(&ctx);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| model.ui(ui));
    output.textures_delta.clear();
    model.logic(&ctx);
    assert!(
        model
            .workspace(id)
            .unwrap()
            .metrics()
            .cwd_to_root()
            .is_some_and(|latency| latency > Duration::ZERO),
        "shell cwd report to the first painted explorer state is measured"
    );
    let rows_before = model
        .workspace_mut(id)
        .unwrap()
        .explorer_mut()
        .unwrap()
        .visible_row_count();
    assert!(rows_before > 0, "the target tree has a visible row");

    model
        .workspace_mut(id)
        .unwrap()
        .explorer_mut()
        .unwrap()
        .open_preview(target.join("kept.txt"));
    let preview_deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < preview_deadline {
        model.logic(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| model.ui(ui));
        output.textures_delta.clear();
        model.logic(&ctx);
        if model.workspace(id).unwrap().left_surface() == LeftSurface::Preview
            && model
                .workspace(id)
                .unwrap()
                .explorer()
                .unwrap()
                .preview_document()
                .is_some()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        model.workspace(id).unwrap().left_surface(),
        LeftSurface::Preview,
        "preview is open before the shell root is deleted"
    );

    std::fs::remove_dir_all(&target).unwrap();
    pump_until(&mut model, &ctx, |model| {
        model
            .workspace(id)
            .unwrap()
            .explorer()
            .unwrap()
            .root_unavailable()
            .is_some()
    });

    let workbench = model.workspace(id).unwrap();
    assert_eq!(
        workbench.explorer_root(),
        Some(target.as_path()),
        "the deleted path is still the honest effective root"
    );
    assert_eq!(
        workbench.shell_root_unavailable(),
        workbench.explorer().unwrap().root_unavailable(),
        "the coordinator and explorer agree on the unavailability detail"
    );
    assert!(
        workbench.explorer().unwrap().preview_document().is_none(),
        "the deleted root's preview document is cleared"
    );
    assert!(
        workbench.explorer().unwrap().preview_path().is_none(),
        "pending preview reads for the deleted root are invalidated"
    );
    assert_eq!(
        workbench.left_surface(),
        LeftSurface::Terminal,
        "the stale preview returns the left surface to the terminal"
    );
    assert!(
        workbench.terminal().unwrap().is_running(),
        "the shell remains usable in its deleted cwd"
    );
    let unavailable_logs = |workbench: &made_app::Workbench| {
        workbench
            .diagnostics()
            .log()
            .entries()
            .filter(|entry| entry.message.contains("shell directory unavailable at"))
            .count()
    };
    assert_eq!(unavailable_logs(workbench), 1);
    let rows_after = model
        .workspace_mut(id)
        .unwrap()
        .explorer_mut()
        .unwrap()
        .visible_row_count();
    assert_eq!(
        rows_after, rows_before,
        "the last usable tree is preserved while the root is unavailable"
    );

    // Several revalidation intervals must not flap or spam the log.
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        unavailable_logs(model.workspace(id).unwrap()),
        1,
        "repeated checks of the same unavailable path log once"
    );
    assert!(model
        .workspace(id)
        .unwrap()
        .explorer()
        .unwrap()
        .root_unavailable()
        .is_some());

    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("recovered.txt"), "back\n").unwrap();
    pump_until(&mut model, &ctx, |model| {
        model
            .workspace(id)
            .unwrap()
            .explorer()
            .unwrap()
            .root_unavailable()
            .is_none()
    });
    let workbench = model.workspace(id).unwrap();
    assert_eq!(workbench.explorer_root(), Some(target.as_path()));
    assert!(workbench.shell_root_unavailable().is_none());
    assert!(workbench.explorer().unwrap().preview_document().is_none());
    assert_eq!(workbench.left_surface(), LeftSurface::Terminal);
    assert_eq!(
        workbench
            .diagnostics()
            .log()
            .entries()
            .filter(|entry| entry.message.contains("shell directory available again at"))
            .count(),
        1,
        "recovery is reported once"
    );

    assert!(model.close_workspace(id));
    assert!(model.workbench().is_none());
}

#[test]
fn runtime_instrumentation_records_activation_layout_preview_and_hidden_work() {
    if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
        return;
    }
    if isolated("runtime_instrumentation_records_activation_layout_preview_and_hidden_work") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("metrics-workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("preview.txt"), "preview\n").unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    open(&mut model, &workspace);
    let id = model.active_workspace_id().unwrap();
    let paint = |model: &mut AppModel, ctx: &egui::Context| {
        model.logic(ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| model.ui(ui));
        output.textures_delta.clear();
        // Paint metrics are finalized from the end-of-pass timestamp on the
        // next tick; this is the same one-frame accounting real frames use.
        model.logic(ctx);
    };
    paint(&mut model, &ctx);
    assert!(
        model
            .workspace(id)
            .unwrap()
            .metrics()
            .activation()
            .is_some(),
        "activation is measured through the first visible paint"
    );
    for _ in 0..3 {
        paint(&mut model, &ctx);
    }
    assert_eq!(
        model
            .workspace(id)
            .unwrap()
            .metrics()
            .counters()
            .hidden_grid_paints,
        0,
        "a single visible terminal must not report a transition frame as hidden work"
    );

    model.workspace_mut(id).unwrap().set_explorer_width(380.0);
    paint(&mut model, &ctx);
    assert!(model
        .workspace(id)
        .unwrap()
        .metrics()
        .explorer_layout()
        .is_some());
    model.workspace_mut(id).unwrap().set_explorer_visible(false);
    paint(&mut model, &ctx);
    assert!(
        model
            .workspace(id)
            .unwrap()
            .metrics()
            .counters()
            .explorer_layout_changes
            >= 2
    );

    model
        .workspace_mut(id)
        .unwrap()
        .explorer_mut()
        .unwrap()
        .open_preview(workspace.join("preview.txt"));
    let preview_deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < preview_deadline {
        paint(&mut model, &ctx);
        if model.workspace(id).unwrap().left_surface() == LeftSurface::Preview
            && model
                .workspace(id)
                .unwrap()
                .explorer()
                .and_then(|explorer| explorer.preview_document().map(|_| ()))
                .is_some()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        model.workspace(id).unwrap().left_surface(),
        LeftSurface::Preview
    );
    model.workspace_mut(id).unwrap().close_preview();
    paint(&mut model, &ctx);
    assert!(model
        .workspace(id)
        .unwrap()
        .metrics()
        .preview_roundtrip()
        .is_some());
    assert_eq!(
        model
            .workspace(id)
            .unwrap()
            .metrics()
            .counters()
            .preview_roundtrips,
        1
    );

    // A hidden workspace keeps consuming output without painting a grid.
    let second = temp.path().join("second");
    std::fs::create_dir(&second).unwrap();
    open(&mut model, &second);
    let second_id = model.active_workspace_id().unwrap();
    assert_ne!(second_id, id);
    let paints_before_hidden = model
        .workspace(id)
        .unwrap()
        .terminal()
        .unwrap()
        .grid_paint_count();
    type_command(
        model.workspace_mut(id).unwrap(),
        "for i in {1..2000}; do printf 'hidden metrics\\n'; done",
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        model.logic(&ctx);
        let counters = *model.workspace(id).unwrap().metrics().counters();
        if counters.hidden_output_bytes > 2_000 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let metrics = model.workspace(id).unwrap().metrics();
    assert!(
        metrics.counters().hidden_output_bytes > 2_000,
        "hidden output is counted: {:?}",
        metrics.counters()
    );
    assert_eq!(metrics.counters().hidden_grid_paints, 0);
    assert_eq!(
        model
            .workspace(id)
            .unwrap()
            .terminal()
            .unwrap()
            .grid_paint_count(),
        paints_before_hidden,
        "hidden work must never paint the grid"
    );
}

#[test]
fn deleted_shell_root_does_not_mark_an_agent_authoritative_root_unavailable() {
    if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
        return;
    }
    if isolated("deleted_shell_root_does_not_mark_an_agent_authoritative_root_unavailable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let agent = root.join("agent-root");
    std::fs::create_dir(&agent).unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    open(&mut model, &workspace);
    let id = model.active_workspace_id().unwrap();
    model
        .workspace_mut(id)
        .unwrap()
        .set_shell_root_revalidation_interval(Duration::from_millis(20));

    let config = credentials(model.workbench().unwrap());
    let mut healthy = connect(&config);
    state(&mut healthy, 1, &agent);
    pump_until(&mut model, &ctx, |model| {
        model.workspace(id).unwrap().explorer_root() == Some(agent.as_path())
    });

    std::fs::remove_dir_all(&workspace).unwrap();
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    let workbench = model.workspace(id).unwrap();
    assert_eq!(workbench.explorer_root(), Some(agent.as_path()));
    assert_eq!(workbench.explorer().unwrap().root_unavailable(), None);
    assert!(workbench.shell_root_unavailable().is_none());
    assert!(
        !workbench
            .diagnostics()
            .log()
            .entries()
            .any(|entry| entry.message.contains("shell directory unavailable at")),
        "the shell root is not authoritative while an agent session owns the root"
    );
    assert!(workbench.terminal().unwrap().is_running());
}

#[test]
fn workspace_preparation_is_backgrounded_and_cancellable() {
    if isolated("workspace_preparation_is_backgrounded_and_cancellable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    open(&mut model, &first);
    let first_id = model.active_workspace_id().unwrap();
    let first_ticks = model.workspace(first_id).unwrap().tick_count();

    model.open_plan(LaunchPlan::open(&second, WorkspaceSource::Picker).unwrap());
    let frame_started = Instant::now();
    model.logic(&ctx);
    assert!(
        frame_started.elapsed() < Duration::from_secs(2),
        "starting a workspace must not run shell/config preparation on the frame"
    );
    assert!(
        model.preparation_in_flight(),
        "the second workspace should be prepared in the background"
    );
    assert!(
        model.workspace(first_id).unwrap().tick_count() > first_ticks,
        "an existing tab must keep ticking while another workspace prepares"
    );

    // Cancel before the next poll can insert the late preparation.
    model.begin_new_workspace();
    assert!(!model.preparation_in_flight());
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        model.workspace_count(),
        1,
        "a cancelled preparation must never be inserted"
    );
    assert!(model.workspace(first_id).is_some());
    assert!(model.cancel_picker());
    assert_eq!(model.active_workspace_id(), Some(first_id));
}

#[test]
fn later_workspace_startup_uses_its_own_preparation_timestamp() {
    if isolated("later_workspace_startup_uses_its_own_preparation_timestamp") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut options = AppOptions::new();
    options.started_at = Instant::now() - Duration::from_secs(30);
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), options);
    let ctx = egui::Context::default();

    open(&mut model, temp.path());
    let first_id = model.active_workspace_id().unwrap();
    pump_until(&mut model, &ctx, |model| {
        model
            .workspace(first_id)
            .unwrap()
            .metrics()
            .startup()
            .is_some()
    });
    let first_startup = model
        .workspace(first_id)
        .unwrap()
        .metrics()
        .startup()
        .unwrap();
    assert!(
        first_startup < Duration::from_secs(5),
        "first workspace startup must not use the 30s-old process launch: {first_startup:?}"
    );

    let second = temp.path().join("second");
    std::fs::create_dir(&second).unwrap();
    open(&mut model, &second);
    let second_id = model.active_workspace_id().unwrap();
    assert_ne!(second_id, first_id);
    pump_until(&mut model, &ctx, |model| {
        model
            .workspace(second_id)
            .unwrap()
            .metrics()
            .startup()
            .is_some()
    });
    let second_startup = model
        .workspace(second_id)
        .unwrap()
        .metrics()
        .startup()
        .unwrap();
    assert!(
        second_startup < Duration::from_secs(5),
        "a later tab must report its own preparation time, not app launch: {second_startup:?}"
    );
}

#[test]
fn oversized_user_config_is_skipped_without_blocking_workspace_start() {
    if isolated("oversized_user_config_is_skipped_without_blocking_workspace_start") {
        return;
    }
    let config = isolated_opencode_config_path();
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(
        &config,
        vec![b'{'; made_app::integrations::opencode::MAX_USER_CONFIG_BYTES as usize + 1],
    )
    .unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let plan = LaunchPlan::open(workspace.path(), WorkspaceSource::Picker).unwrap();
    let started = Instant::now();
    let mut workbench = made_app::Workbench::start(
        Some(plan),
        None,
        workspace.path().to_path_buf(),
        TerminalTarget::Shell,
        Instant::now(),
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "an oversized config must not be read on the preparation path"
    );
    let failure = workbench.config_failure().unwrap_or_default();
    assert!(failure.contains("above the"), "{failure}");
    assert!(failure.contains("skipped without reading"), "{failure}");
    assert!(workbench.terminal().is_some(), "the shell stays usable");
    workbench.shutdown();
}

#[test]
fn special_user_config_is_rejected_without_blocking_workspace_start() {
    if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
        return;
    }
    if isolated("special_user_config_is_rejected_without_blocking_workspace_start") {
        return;
    }
    let config = isolated_opencode_config_path();
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    let created = std::process::Command::new("mkfifo")
        .arg(&config)
        .status()
        .is_ok_and(|status| status.success());
    if !created {
        eprintln!("skipping special-file assertion: mkfifo is unavailable");
        return;
    }
    let workspace = tempfile::tempdir().unwrap();
    let plan = LaunchPlan::open(workspace.path(), WorkspaceSource::Picker).unwrap();
    let cwd = workspace.path().to_path_buf();
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let workbench = made_app::Workbench::start(
            Some(plan),
            None,
            cwd,
            TerminalTarget::Shell,
            Instant::now(),
        );
        let _ = sender.send(workbench);
    });
    let mut workbench = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("workspace start blocked on the special config file");
    let failure = workbench.config_failure().unwrap_or_default();
    assert!(failure.contains("not a regular file"), "{failure}");
    assert!(failure.contains("skipped without reading"), "{failure}");
    assert!(workbench.terminal().is_some(), "the shell stays usable");
    workbench.shutdown();
}

#[cfg(unix)]
#[test]
fn tui_terminal_target_spawns_opencode_with_composed_config_in_the_isolated_home() {
    if isolated_with_opencode_launches(
        "tui_terminal_target_spawns_opencode_with_composed_config_in_the_isolated_home",
        1,
    ) {
        return;
    }
    use made_platform::Platform;

    let home = made_platform::host_platform()
        .home_dir()
        .expect("test home")
        .canonicalize()
        .expect("canonical test home");
    let config_capture = PathBuf::from(
        std::env::var_os("MADE_OPENCODE_CONFIG_CAPTURE").expect("config capture path"),
    );
    let cwd_capture =
        PathBuf::from(std::env::var_os("MADE_OPENCODE_CWD_CAPTURE").expect("cwd capture path"));

    let mut workbench = made_app::Workbench::start(
        None,
        None,
        home.clone(),
        TerminalTarget::Tui(made_app::integrations::OPENCODE),
        Instant::now(),
    );
    assert_eq!(
        workbench.terminal_target(),
        TerminalTarget::Tui(made_app::integrations::OPENCODE)
    );

    let config = wait_for_capture(&config_capture);
    let config: Value = serde_json::from_str(&config).expect("captured config must be JSON");
    let options = config["plugins"]
        .as_array()
        .expect("composed config must contain a plugins array")
        .iter()
        .find_map(|entry| entry.get("options")?.get("made").cloned())
        .expect("composed config must contain Made plugin options");
    let options = options
        .as_object()
        .expect("Made plugin options must be an object");
    assert!(
        !options.is_empty(),
        "Made plugin options must be a non-empty object"
    );
    assert!(
        options.get("bridgeUrl").is_some_and(Value::is_string),
        "missing bridgeUrl"
    );
    assert!(
        options.get("token").is_some_and(Value::is_string),
        "missing token"
    );
    assert!(
        options.get("paneId").is_some_and(Value::is_string),
        "missing paneId"
    );

    let cwd = wait_for_capture(&cwd_capture);
    assert_eq!(
        std::fs::canonicalize(cwd.trim()).expect("captured cwd must exist"),
        home,
        "the TUI child must start in the isolated home"
    );

    workbench.shutdown();
}

#[cfg(unix)]
fn grok_state_dir() -> PathBuf {
    let dir = PathBuf::from(std::env::var_os("HOME").expect("isolated home")).join(".grok");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(unix)]
fn write_grok_inventory(rows: &[Value]) {
    std::fs::write(
        grok_state_dir().join("active_sessions.json"),
        serde_json::to_string(rows).unwrap(),
    )
    .unwrap();
}

#[cfg(unix)]
fn append_grok_hook(line: &Value) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(grok_state_dir().join("made-grok-status.jsonl"))
        .unwrap();
    writeln!(file, "{}", serde_json::to_string(line).unwrap()).unwrap();
}

#[cfg(unix)]
fn tick_until_root(
    workbench: &mut made_app::Workbench,
    ctx: &egui::Context,
    expected: &std::path::Path,
    timeout: Duration,
) -> PathBuf {
    let deadline = Instant::now() + timeout;
    loop {
        workbench.tick(ctx);
        let root = workbench
            .explorer_root()
            .expect("explorer root")
            .to_path_buf();
        if root == expected || Instant::now() >= deadline {
            return root;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Like [`tick_until_root`], but also returns the instant the returning tick
/// began.
#[cfg(unix)]
fn tick_until_root_from(
    workbench: &mut made_app::Workbench,
    ctx: &egui::Context,
    expected: &std::path::Path,
    timeout: Duration,
) -> (PathBuf, Instant) {
    let deadline = Instant::now() + timeout;
    loop {
        let tick_began = Instant::now();
        workbench.tick(ctx);
        let root = workbench
            .explorer_root()
            .expect("explorer root")
            .to_path_buf();
        if root == expected || Instant::now() >= deadline {
            return (root, tick_began);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Inventory, hook history, prompt priority, focus, and shell restore.
///
/// The refresh decision lives in the workbench, not `session_follow`: a prompt
/// moves immediately, and a later inventory pass does not call follow again
/// while the newest attachment id is unchanged.
#[cfg(unix)]
#[test]
fn grok_follow_moves_on_attach_and_prompt_without_inventory_stealing_back() {
    if isolated("grok_follow_moves_on_attach_and_prompt_without_inventory_stealing_back") {
        return;
    }

    let workspace = tempfile::tempdir().unwrap();
    let mk = |name: &str| {
        let path = workspace.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path.canonicalize().unwrap()
    };
    let root = mk("root");
    let stale = mk("stale");
    let older = mk("older");
    let newer = mk("newer");
    let attached = mk("attached");
    let plan = LaunchPlan::open(&root, WorkspaceSource::Picker).unwrap();
    let mut workbench = made_app::Workbench::start(
        Some(plan),
        None,
        root.clone(),
        TerminalTarget::Shell,
        Instant::now(),
    );
    let pid = workbench
        .terminal()
        .and_then(made_app::TerminalPane::pid)
        .expect("shell pid");
    let ctx = egui::Context::default();

    append_grok_hook(&json!({
        "sessionId": "stale",
        "cwd": stale,
        "event": "UserPromptSubmit",
        "status": "working"
    }));
    workbench.tick(&ctx);
    assert_ne!(
        workbench.explorer_root(),
        Some(stale.as_path()),
        "a hook line already in the log when Made starts must not move the explorer"
    );

    let row = |id: &str, cwd: &std::path::Path, opened_at: &str| {
        json!({
            "pid": pid,
            "session_id": id,
            "cwd": cwd,
            "opened_at": opened_at
        })
    };
    write_grok_inventory(&[
        row("older", &older, "2024-01-01T00:00:01Z"),
        row("newer", &newer, "2024-01-01T00:00:02Z"),
    ]);
    let (newer_root, newer_adopted_tick) =
        tick_until_root_from(&mut workbench, &ctx, &newer, Duration::from_secs(20));
    assert_eq!(
        newer_root, newer,
        "the newest attachment moves the explorer"
    );

    let attach_written = Instant::now();
    write_grok_inventory(&[
        row("older", &older, "2024-01-01T00:00:01Z"),
        row("newer", &newer, "2024-01-01T00:00:02Z"),
        row("attached", &attached, "2024-01-01T00:00:03Z"),
    ]);
    let (attached_root, attached_adopted_tick) =
        tick_until_root_from(&mut workbench, &ctx, &attached, Duration::from_secs(20));
    assert_eq!(
        attached_root, attached,
        "a newly attached session moves the explorer on the next refresh"
    );
    // The inventory is read off the UI thread when Grok's files change and
    // about once a second meanwhile: a new attachment is adopted at once, not
    // only at the next once-a-second poll.
    assert!(
        attached_adopted_tick.saturating_duration_since(attach_written) < Duration::from_secs(2),
        "a new attachment is adopted within the refresh interval"
    );
    assert!(
        attached_adopted_tick > newer_adopted_tick,
        "the attachment came after the first"
    );

    append_grok_hook(&json!({
        "sessionId": "older",
        "cwd": older,
        "event": "UserPromptSubmit",
        "status": "working"
    }));
    // A prompt moves the explorer in the very next hook read, without waiting
    // for the inventory poll; the bound only covers observation, not
    // scheduling.
    assert_eq!(
        tick_until_root(&mut workbench, &ctx, &older, Duration::from_secs(20)),
        older,
        "a prompt moves the explorer without waiting for inventory"
    );

    // Same attachment times, file order reversed: focus does not change
    // opened_at, so the refresh must not yank the explorer back to `attached`.
    write_grok_inventory(&[
        row("attached", &attached, "2024-01-01T00:00:03Z"),
        row("newer", &newer, "2024-01-01T00:00:02Z"),
        row("older", &older, "2024-01-01T00:00:01Z"),
    ]);
    std::thread::sleep(Duration::from_millis(1100));
    for _ in 0..8 {
        workbench.tick(&ctx);
    }
    assert_eq!(
        workbench.explorer_root(),
        Some(older.as_path()),
        "inventory must not steal the explorer back from the prompted session"
    );

    write_grok_inventory(&[]);
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(
        tick_until_root(&mut workbench, &ctx, &root, Duration::from_secs(20)),
        root,
        "no remaining Grok session returns the explorer to the shell"
    );
    workbench.shutdown();
}

#[cfg(unix)]
#[test]
fn grok_session_start_moves_the_explorer_immediately() {
    if isolated("grok_session_start_moves_the_explorer_immediately") {
        return;
    }
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().join("root");
    let stale = workspace.path().join("stale");
    let started = workspace.path().join("started");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::create_dir_all(&started).unwrap();
    let root = root.canonicalize().unwrap();
    let stale = stale.canonicalize().unwrap();
    let started = started.canonicalize().unwrap();
    let plan = LaunchPlan::open(&root, WorkspaceSource::Picker).unwrap();
    let mut workbench = made_app::Workbench::start(
        Some(plan),
        None,
        root.clone(),
        TerminalTarget::Shell,
        Instant::now(),
    );
    let ctx = egui::Context::default();
    append_grok_hook(&json!({
        "sessionId": "history",
        "cwd": stale,
        "event": "SessionStart",
        "status": "idle"
    }));
    workbench.tick(&ctx);
    assert_ne!(
        workbench.explorer_root(),
        Some(stale.as_path()),
        "a session-start line already on disk must not move the explorer"
    );
    append_grok_hook(&json!({
        "sessionId": "live",
        "cwd": started,
        "event": "SessionStart",
        "status": "idle"
    }));
    // The move happens in the tick that reads the hook line — not on the
    // one-second inventory cadence. A tick can stall past that debounce under
    // load, and the same tick's empty-inventory pass would then release the
    // unconfirmed session back to the shell; a revert is itself a poll, so
    // re-driving the hook line moves again inside a fresh debounce window.
    let mut started_immediately = false;
    for attempt in 0..4 {
        if attempt > 0 {
            append_grok_hook(&json!({
                "sessionId": "live",
                "cwd": started,
                "event": "SessionStart",
                "status": "idle"
            }));
        }
        workbench.tick(&ctx);
        if workbench.explorer_root() == Some(started.as_path()) {
            started_immediately = true;
            break;
        }
    }
    assert!(
        started_immediately,
        "session start moves the explorer immediately and shows idle"
    );
    workbench.shutdown();
}

/// A Grok that is killed leaves its row in `active_sessions.json`: no file
/// changes, and the tab is still given back to the shell, because the row's
/// process is checked about once a second off the UI thread.
#[cfg(unix)]
#[test]
fn a_grok_that_exits_without_a_file_change_gives_the_explorer_back() {
    if isolated("a_grok_that_exits_without_a_file_change_gives_the_explorer_back") {
        return;
    }
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().join("root");
    let session = workspace.path().join("session");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    let root = root.canonicalize().unwrap();
    let session = session.canonicalize().unwrap();
    let plan = LaunchPlan::open(&root, WorkspaceSource::Picker).unwrap();
    let mut workbench = made_app::Workbench::start(
        Some(plan),
        None,
        root.clone(),
        TerminalTarget::Shell,
        Instant::now(),
    );
    let pid = workbench
        .terminal()
        .and_then(made_app::TerminalPane::pid)
        .expect("shell pid");
    let ctx = egui::Context::default();
    // A process below the shell, typed into it as a user would start `grok`.
    let mut log = made_app::DiagnosticLog::new();
    for ch in "sleep 60 &".chars() {
        workbench.terminal_mut().unwrap().send_key(
            made_terminal::Key::Char(ch),
            made_terminal::Modifiers::default(),
            &mut log,
        );
    }
    workbench.terminal_mut().unwrap().send_key(
        made_terminal::Key::Enter,
        made_terminal::Modifiers::default(),
        &mut log,
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let child = loop {
        workbench.tick(&ctx);
        let found = std::process::Command::new("pgrep")
            .args(["-P", &pid.to_string(), "sleep"])
            .output()
            .ok()
            .and_then(|out| {
                String::from_utf8_lossy(&out.stdout)
                    .trim()
                    .parse::<u32>()
                    .ok()
            });
        if let Some(found) = found {
            break found;
        }
        assert!(Instant::now() < deadline, "the shell never ran the sleep");
        std::thread::sleep(Duration::from_millis(20));
    };
    write_grok_inventory(&[json!({
        "pid": child,
        "session_id": "gone",
        "cwd": session,
        "opened_at": "2024-01-01T00:00:01Z"
    })]);
    assert_eq!(
        tick_until_root(&mut workbench, &ctx, &session, Duration::from_secs(20)),
        session,
        "the session of a process below the shell is followed"
    );
    // Killed: its row stays, the file does not change.
    let before = std::fs::metadata(grok_state_dir().join("active_sessions.json"))
        .unwrap()
        .modified()
        .unwrap();
    let _ = std::process::Command::new("kill")
        .arg(child.to_string())
        .status();
    assert_eq!(
        tick_until_root(&mut workbench, &ctx, &root, Duration::from_secs(4)),
        root,
        "the explorer goes back to the shell once the process is gone"
    );
    assert_eq!(
        std::fs::metadata(grok_state_dir().join("active_sessions.json"))
            .unwrap()
            .modified()
            .unwrap(),
        before,
        "the inventory file was not touched"
    );
    workbench.shutdown();
}

#[cfg(unix)]
#[test]
fn a_later_owned_prompt_survives_release_of_an_earlier_provisional_move() {
    if isolated("a_later_owned_prompt_survives_release_of_an_earlier_provisional_move") {
        return;
    }
    let workspace = tempfile::tempdir().unwrap();
    let mk = |name: &str| {
        let path = workspace.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path.canonicalize().unwrap()
    };
    let root = mk("root");
    let older = mk("older");
    let newest = mk("newest");
    let foreign = mk("foreign");
    let plan = LaunchPlan::open(&root, WorkspaceSource::Picker).unwrap();
    let mut workbench = made_app::Workbench::start(
        Some(plan),
        None,
        root.clone(),
        TerminalTarget::Shell,
        Instant::now(),
    );
    let pid = workbench
        .terminal()
        .and_then(made_app::TerminalPane::pid)
        .expect("shell pid");
    let ctx = egui::Context::default();
    std::fs::create_dir_all(grok_state_dir()).unwrap();
    std::fs::write(grok_state_dir().join("made-grok-status.jsonl"), "").unwrap();
    workbench.tick(&ctx);

    let row = |id: &str, cwd: &std::path::Path, opened_at: &str| {
        json!({
            "pid": pid,
            "session_id": id,
            "cwd": cwd,
            "opened_at": opened_at
        })
    };
    write_grok_inventory(&[
        row("older", &older, "2024-01-01T00:00:01Z"),
        row("newest", &newest, "2024-01-01T00:00:02Z"),
    ]);
    assert_eq!(
        tick_until_root(&mut workbench, &ctx, &newest, Duration::from_secs(20)),
        newest,
        "the newest owned attachment is where the provisional slot will be filled"
    );

    append_grok_hook(&json!({
        "sessionId": "foreign-new",
        "cwd": foreign,
        "event": "SessionStart",
        "status": "idle"
    }));
    // The provisional move is observable only while no inventory poll reverts
    // it, and a tick can outlast the one-second debounce under load — the
    // same tick's pass then releases the unconfirmed session back to the
    // adopted root. A revert is itself a poll, so re-driving the hook line
    // moves again inside a fresh debounce window and the retry converges.
    let mut provisional = false;
    for attempt in 0..4 {
        if attempt > 0 {
            append_grok_hook(&json!({
                "sessionId": "foreign-new",
                "cwd": foreign,
                "event": "SessionStart",
                "status": "idle"
            }));
        }
        workbench.tick(&ctx);
        if workbench.explorer_root() == Some(foreign.as_path()) {
            provisional = true;
            break;
        }
    }
    assert!(
        provisional,
        "a session not yet in the inventory moves the explorer provisionally"
    );

    append_grok_hook(&json!({
        "sessionId": "older",
        "cwd": older,
        "event": "UserPromptSubmit",
        "status": "working"
    }));
    // One tick reads the appended hook line; the inventory poll cannot have
    // fired in the same tick's directory pass (its newest row is unchanged),
    // so this proves the prompt moved without waiting for inventory.
    workbench.tick(&ctx);
    assert_eq!(
        workbench.explorer_root(),
        Some(older.as_path()),
        "a prompt in the older owned session moves the explorer there immediately"
    );

    std::thread::sleep(Duration::from_millis(1100));
    for _ in 0..8 {
        workbench.tick(&ctx);
    }
    assert_ne!(
        workbench.explorer_root(),
        Some(newest.as_path()),
        "inventory must not restore the directory saved when the provisional slot was filled"
    );
    assert_ne!(
        workbench.explorer_root(),
        Some(foreign.as_path()),
        "the foreign session must not keep the explorer"
    );
    assert_eq!(
        workbench.explorer_root(),
        Some(older.as_path()),
        "the explorer stays on the prompted session"
    );
    workbench.shutdown();
}

#[cfg(unix)]
#[test]
fn a_foreign_hook_does_not_keep_or_yank_this_tabs_explorer() {
    if isolated("a_foreign_hook_does_not_keep_or_yank_this_tabs_explorer") {
        return;
    }
    let workspace = tempfile::tempdir().unwrap();
    let mk = |name: &str| {
        let path = workspace.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path.canonicalize().unwrap()
    };
    let root = mk("root");
    let own = mk("own");
    let other = mk("other");
    let foreign = mk("foreign");
    let plan = LaunchPlan::open(&root, WorkspaceSource::Picker).unwrap();
    let mut workbench = made_app::Workbench::start(
        Some(plan),
        None,
        root.clone(),
        TerminalTarget::Shell,
        Instant::now(),
    );
    let pid = workbench
        .terminal()
        .and_then(made_app::TerminalPane::pid)
        .expect("shell pid");
    let ctx = egui::Context::default();
    // An empty log is the first observation, so later lines are live.
    std::fs::create_dir_all(grok_state_dir()).unwrap();
    std::fs::write(grok_state_dir().join("made-grok-status.jsonl"), "").unwrap();
    workbench.tick(&ctx);

    let row = |id: &str, cwd: &std::path::Path, opened_at: &str, pid: u32| {
        json!({
            "pid": pid,
            "session_id": id,
            "cwd": cwd,
            "opened_at": opened_at
        })
    };
    write_grok_inventory(&[
        row("own", &own, "2024-01-01T00:00:01Z", pid),
        row("other", &other, "2024-01-01T00:00:02Z", pid),
        row("foreign-known", &foreign, "2024-01-01T00:00:03Z", 1),
    ]);
    assert_eq!(
        tick_until_root(&mut workbench, &ctx, &other, Duration::from_secs(20)),
        other,
        "the owned newest attachment still moves the explorer"
    );

    append_grok_hook(&json!({
        "sessionId": "own",
        "cwd": own,
        "event": "UserPromptSubmit",
        "status": "working"
    }));
    // One tick reads the appended hook line; the inventory poll cannot have
    // moved the root in the same tick's directory pass (its newest row is
    // unchanged), so this proves the prompt moved without waiting for it.
    workbench.tick(&ctx);
    assert_eq!(
        workbench.explorer_root(),
        Some(own.as_path()),
        "a prompt for a session this terminal owns moves immediately"
    );

    append_grok_hook(&json!({
        "sessionId": "foreign-known",
        "cwd": foreign,
        "event": "UserPromptSubmit",
        "status": "working"
    }));
    for _ in 0..5 {
        workbench.tick(&ctx);
    }
    assert_eq!(
        workbench.explorer_root(),
        Some(own.as_path()),
        "a hook for another process must not yank the explorer off this tab's prompted session"
    );

    append_grok_hook(&json!({
        "sessionId": "foreign-new",
        "cwd": foreign,
        "event": "SessionStart",
        "status": "idle"
    }));
    // The move stays provisional for a second, which is how long Grok has to
    // list the session; then it is undone.
    let deadline = Instant::now() + Duration::from_secs(20);
    while workbench.explorer_root() != Some(foreign.as_path()) && Instant::now() < deadline {
        workbench.tick(&ctx);
    }
    while workbench.explorer_root() == Some(foreign.as_path()) && Instant::now() < deadline {
        workbench.tick(&ctx);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_ne!(
        workbench.explorer_root(),
        Some(foreign.as_path()),
        "a session this terminal does not own must not leave the explorer on its directory"
    );
    assert_ne!(
        workbench.explorer_root(),
        Some(other.as_path()),
        "dropping that session must not jump to a different open session"
    );
    assert_eq!(
        workbench.explorer_root(),
        Some(own.as_path()),
        "the explorer returns to the directory this tab was following"
    );
    workbench.shutdown();
}

#[cfg(unix)]
#[test]
fn menu_launched_grok_gets_no_plugin_config_and_opencode_still_does() {
    if isolated_menu_launch("menu_launched_grok_gets_no_plugin_config_and_opencode_still_does") {
        return;
    }
    use made_platform::Platform;

    let home = made_platform::host_platform()
        .home_dir()
        .expect("test home")
        .canonicalize()
        .expect("canonical test home");
    let grok_config_dir = home.join(".grok");
    let before = grok_config_dir.exists();

    let mut grok = made_app::Workbench::start(
        None,
        None,
        home.clone(),
        TerminalTarget::Tui(made_app::integrations::GROK),
        Instant::now(),
    );
    {
        let grok_terminal = grok.terminal().expect("grok child");
        assert!(
            grok_terminal
                .options()
                .env
                .iter()
                .all(|(key, _)| key != made_bridge::config::CONFIG_CONTENT_ENV),
            "a Grok child must not receive OpenCode plugin configuration"
        );
        assert_eq!(
            grok_terminal.options().args,
            Vec::<std::ffi::OsString>::new(),
            "a menu-launched Grok child is the absolute path alone"
        );
    }
    let argv0 = wait_for_capture(&PathBuf::from(
        std::env::var_os("MADE_GROK_ARGV0").expect("argv capture"),
    ));
    let config = wait_for_capture(&PathBuf::from(
        std::env::var_os("MADE_GROK_CONFIG").expect("config capture"),
    ));
    let cwd = wait_for_capture(&PathBuf::from(
        std::env::var_os("MADE_GROK_CWD").expect("cwd capture"),
    ));
    assert_eq!(
        argv0.trim(),
        std::env::var("MADE_GROK_BIN").unwrap(),
        "grok must be the absolute path, with no shell first"
    );
    assert_eq!(config.trim(), "unset");
    assert_eq!(
        std::fs::canonicalize(cwd.trim()).unwrap(),
        home,
        "grok must start in the home directory"
    );
    assert_eq!(
        grok_config_dir.exists(),
        before,
        "Made must not write the user's Grok config"
    );
    grok.shutdown();

    let mut opencode = made_app::Workbench::start(
        None,
        None,
        home.clone(),
        TerminalTarget::Tui(made_app::integrations::OPENCODE),
        Instant::now(),
    );
    assert!(
        opencode
            .terminal()
            .expect("opencode child")
            .options()
            .args
            .is_empty(),
        "a menu-launched OpenCode child keeps an empty argument list"
    );
    let captured = wait_for_capture(&PathBuf::from(
        std::env::var_os("MADE_OPENCODE_CONFIG_CAPTURE").expect("opencode config"),
    ));
    let captured: Value = serde_json::from_str(&captured).expect("composed config");
    assert!(
        captured["plugins"]
            .as_array()
            .expect("plugins")
            .iter()
            .any(|entry| entry
                .get("options")
                .and_then(|options| options.get("made"))
                .is_some()),
        "OpenCode must still receive its composed plugin configuration"
    );
    let opencode_cwd = wait_for_capture(&PathBuf::from(
        std::env::var_os("MADE_OPENCODE_CWD_CAPTURE").expect("opencode cwd"),
    ));
    assert_eq!(std::fs::canonicalize(opencode_cwd.trim()).unwrap(), home);
    opencode.shutdown();
}

/// Child with a fake grok that blocks in `plugin install` until released, then
/// exits non-zero. `GROK_HOME` is the temporary home, never the user's `~/.grok`.
#[cfg(unix)]
fn isolated_failed_plugin_install(name: &str) -> bool {
    if std::env::var_os("MADE_WORKSPACE_TEST_CHILD").is_some() {
        private_home::require();
        return false;
    }
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    let grok_home = home.path().join("grok-home");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&grok_home).unwrap();
    let grok_bin = bin.join("grok");
    std::fs::write(
        &grok_bin,
        "#!/bin/sh\n\
if [ \"$1\" = plugin ] && [ \"$2\" = install ]; then\n\
  printf '%s\\n' \"$0\" > \"$MADE_GROK_INSTALL_ARGV0\"\n\
  printf '%s\\n' \"$*\" > \"$MADE_GROK_INSTALL_ARGS\"\n\
  if [ -n \"${OPENCODE_CLI_CONFIG_CONTENT+x}\" ]; then printf set > \"$MADE_GROK_OPENCODE_ENV\"; else printf unset > \"$MADE_GROK_OPENCODE_ENV\"; fi\n\
  printf start > \"$MADE_GROK_INSTALL_PHASE\"\n\
  i=0\n\
  while [ ! -f \"$MADE_GROK_INSTALL_RELEASE\" ] && [ \"$i\" -lt 200 ]; do\n\
    sleep 0.05\n\
    i=$((i + 1))\n\
  done\n\
  exit 1\n\
fi\n\
printf 'args:%s\\n' \"$*\" >> \"$MADE_GROK_LAUNCH_ARGS\"\n\
sleep 30\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&grok_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let tmp = home.path().join("tmp");
    let runtime = home.path().join("runtime");
    let roaming = home.path().join("AppData").join("Roaming");
    let local = home.path().join("AppData").join("Local");
    for directory in [&tmp, &runtime, &roaming, &local] {
        std::fs::create_dir_all(directory).unwrap();
    }
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let paths = std::iter::once(bin).chain(std::env::split_paths(&path));
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    private_home::mark(&mut command, home.path());
    command
        .args(["--exact", name, "--nocapture"])
        .env("MADE_WORKSPACE_TEST_CHILD", "1")
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("GROK_HOME", &grok_home)
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .env("TMPDIR", &tmp)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("APPDATA", &roaming)
        .env("LOCALAPPDATA", &local)
        .env("PATH", std::env::join_paths(paths).unwrap())
        .env("SHELL", "/bin/bash")
        .env("MADE_GROK_BIN", &grok_bin)
        .env("MADE_GROK_INSTALL_ARGV0", home.path().join("install-argv0"))
        .env("MADE_GROK_INSTALL_ARGS", home.path().join("install-args"))
        .env("MADE_GROK_INSTALL_PHASE", home.path().join("install-phase"))
        .env(
            "MADE_GROK_INSTALL_RELEASE",
            home.path().join("install-release"),
        )
        .env("MADE_GROK_OPENCODE_ENV", home.path().join("opencode-env"))
        .env("MADE_GROK_LAUNCH_ARGS", home.path().join("launch-args"));
    command.env_remove(made_bridge::config::CONFIG_CONTENT_ENV);
    command.env_remove(made_platform::SHELL_ENV);
    // Hand the child an explicit fixture plugin package staged inside the
    // install root, which release builds require the plugin override to
    // canonicalize into; cargo never packages a plugin beside the test
    // binary.
    let plugins = support::StagedPlugins::stage("workspace-install");
    command.env(
        made_platform::PLUGIN_DIR_ENV,
        plugins.package("opencode-made"),
    );
    // The shipped grok-made package is the staged copy beside the install root.
    support::stage_shipped_grok_plugin();
    // The shipped claude-code-made hook is the staged copy beside the install root.
    support::stage_shipped_claude_plugin();
    let output = command.output().unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

#[cfg(unix)]
#[test]
fn failed_plugin_install_still_starts_grok_and_records_hooks_unavailable() {
    if isolated_failed_plugin_install(
        "failed_plugin_install_still_starts_grok_and_records_hooks_unavailable",
    ) {
        return;
    }
    std::env::set_var(
        made_bridge::config::CONFIG_CONTENT_ENV,
        "leaked-plugin-config",
    );
    let release = PathBuf::from(std::env::var_os("MADE_GROK_INSTALL_RELEASE").unwrap());
    let config = PathBuf::from(std::env::var_os("GROK_HOME").unwrap()).join("config.toml");
    std::fs::write(&config, "made-must-not-edit = true\n").unwrap();
    let config_before = std::fs::read(&config).unwrap();
    let mut model = AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        AppOptions::new().with_compatible_tui_detection(),
    );
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path()).unwrap();
    model.open_plan(LaunchPlan::open(root.path(), WorkspaceSource::Picker).unwrap());
    model.ensure_workbench();
    let shell_id = model.active_workspace_id().unwrap();
    assert!(
        model
            .workspace(shell_id)
            .and_then(made_app::Workbench::terminal)
            .is_some(),
        "the shell must start before plugin install is polled"
    );
    let ctx = egui::Context::default();
    // The install holds for ten seconds: an app that waited for it is later.
    let limit = Duration::from_secs(8);
    let install_started = Instant::now();
    while !std::fs::read_to_string(std::env::var_os("MADE_GROK_INSTALL_PHASE").unwrap())
        .ok()
        .is_some_and(|text| text.trim() == "start")
    {
        assert!(
            install_started.elapsed() < limit,
            "detected grok did not run plugin install, or startup waited for it"
        );
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        install_started.elapsed() < limit && !release.exists(),
        "the shell must be up before plugin install finishes"
    );
    assert!(model
        .workspace(shell_id)
        .and_then(made_app::Workbench::terminal)
        .is_some());
    model
        .begin_tui_workspace_in(made_app::integrations::GROK, &{
            use made_platform::Platform;
            made_platform::host_platform()
                .home_dir()
                .expect("home directory")
        })
        .expect("grok launches in the home folder");
    let grok_deadline = Instant::now() + Duration::from_secs(6);
    let grok_id = loop {
        model.logic(&ctx);
        if let Some(id) = model.workspace_ids().find(|id| *id != shell_id) {
            if model
                .workspace(id)
                .and_then(made_app::Workbench::terminal)
                .is_some_and(|terminal| terminal.is_running())
            {
                break id;
            }
        }
        assert!(
            Instant::now() < grok_deadline && !release.exists(),
            "menu-launched Grok waited on the failed plugin install"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let terminal = model
        .workspace(grok_id)
        .unwrap()
        .terminal()
        .expect("grok child");
    assert_eq!(
        terminal.options().args,
        Vec::<std::ffi::OsString>::new(),
        "a menu-launched Grok child is the absolute path alone"
    );
    assert!(
        terminal
            .options()
            .env
            .iter()
            .all(|(key, _)| key != made_bridge::config::CONFIG_CONTENT_ENV),
        "Grok must not receive OpenCode's plugin environment"
    );
    assert!(
        terminal
            .options()
            .shell
            .as_ref()
            .is_some_and(|program| PathBuf::from(program).is_absolute()),
        "menu-launched Grok must be the absolute detected path"
    );
    assert!(
        !hooks_unavailable(&model),
        "hooks stay available until the install command fails"
    );
    type_command(model.workspace_mut(shell_id).unwrap(), "grok");
    let launch_deadline = Instant::now() + Duration::from_secs(20);
    let launch_path = PathBuf::from(std::env::var_os("MADE_GROK_LAUNCH_ARGS").unwrap());
    loop {
        model.logic(&ctx);
        let text = std::fs::read_to_string(&launch_path).unwrap_or_default();
        if text.lines().filter(|line| *line == "args:").count() == 2 {
            break;
        }
        assert!(
            Instant::now() < launch_deadline,
            "a shell-typed grok did not start: {text}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let launches = std::fs::read_to_string(&launch_path).unwrap();
    let starts: Vec<_> = launches
        .lines()
        .filter(|line| line.starts_with("args:"))
        .collect();
    assert_eq!(
        starts,
        ["args:", "args:"],
        "the menu's grok and the typed one get no argument: {launches}"
    );
    std::fs::write(&release, b"release").unwrap();
    let failed = Instant::now() + Duration::from_secs(6);
    while !hooks_unavailable(&model) {
        assert!(
            Instant::now() < failed,
            "a failed plugin install must record that session-status hooks are unavailable"
        );
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        std::fs::read_to_string(std::env::var_os("MADE_GROK_OPENCODE_ENV").unwrap())
            .expect("opencode env capture")
            .trim(),
        "unset"
    );
    assert_eq!(
        std::fs::read(&config).unwrap(),
        config_before,
        "Made must not hand-edit config.toml"
    );
    model.shutdown();
}

#[cfg(unix)]
fn hooks_unavailable(model: &AppModel) -> bool {
    model.workspace_ids().any(|id| {
        model
            .workspace(id)
            .unwrap()
            .diagnostics()
            .log()
            .entries()
            .any(|entry| {
                entry
                    .message
                    .contains("session-status hooks are unavailable")
            })
    })
}

#[test]
fn grok_ssh_requires_detection_and_launches_remote_grok_directly() {
    if isolated("grok_ssh_requires_detection_and_launches_remote_grok_directly") {
        return;
    }
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{Capabilities, Identity, RemotePath, RemoteTarget, TabCapability};

    let grok_capabilities = Capabilities {
        grok: true,
        ..Capabilities::new(RemoteTarget::LinuxX64, "probe")
    };
    let no_grok_capabilities = Capabilities {
        grok: false,
        ..grok_capabilities.clone()
    };
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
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
        .hold_ssh_probe_result(with_grok, Ok(grok_capabilities))
        .expect("probe result records");
    model
        .hold_ssh_probe_result(without_grok, Ok(no_grok_capabilities))
        .expect("probe result records");

    // The row exists only where that server's own probe detected grok.
    assert!(model.remote_grok_detected_on(with_grok).unwrap());
    assert!(!model.remote_grok_detected_on(without_grok).unwrap());

    // The current tab keeps running: open a local shell tab first.
    model.open_plan(LaunchPlan::open(&root, WorkspaceSource::Picker).unwrap());
    model.ensure_workbench();
    let local_id = model.active_workspace_id().expect("local tab");

    // The launch is immediate: no folder picker step, no SSH panel draft.
    let slash = || RemotePath::new(b"/".to_vec()).unwrap();
    model
        .begin_remote_workspace_in(
            TerminalTarget::RemoteGrok {
                authority: with_grok,
            },
            slash(),
        )
        .expect("grok ssh starts");
    let grok_id = model.active_workspace_id().expect("remote grok tab");
    assert_ne!(grok_id, local_id, "the launch opens a new tab");
    assert!(
        !model.is_picker(),
        "a direct Grok SSH launch must not open a folder picker"
    );
    assert_eq!(
        model.workspace(grok_id).unwrap().terminal_target(),
        TerminalTarget::RemoteGrok {
            authority: with_grok
        },
        "the new tab owns the remote Grok target"
    );
    assert!(
        model
            .workspace(local_id)
            .and_then(made_app::Workbench::terminal)
            .is_some_and(made_app::TerminalPane::is_running),
        "the current tab keeps running across the Grok SSH launch"
    );

    // An undetected server never starts a launch, locally or remotely.
    let before = model.workspace_count();
    assert!(
        model
            .begin_remote_workspace_in(
                TerminalTarget::RemoteGrok {
                    authority: without_grok
                },
                slash(),
            )
            .is_err(),
        "Grok SSH must refuse a server whose probe did not detect grok"
    );
    assert_eq!(
        model.workspace_count(),
        before,
        "a refused launch must not create a tab"
    );
    assert!(
        model.workspace(grok_id).unwrap().terminal_target()
            == TerminalTarget::RemoteGrok {
                authority: with_grok
            },
        "the refused attempt must not retarget an existing tab"
    );

    // The remote model binding path mirrors the launch target for tests.
    let identity = Identity {
        authority: with_grok,
        tab: TabCapability::random().unwrap(),
        epoch: 1,
        generation: 1,
    };
    let workspace =
        RemoteWorkspace::new(identity, RemotePath::new(b"/project".to_vec()).unwrap()).unwrap();
    model
        .attach_remote_grok_model(with_grok, workspace)
        .expect("remote model attaches");
    assert_eq!(
        model.active_workspace_id(),
        Some(grok_id.max(model.active_workspace_id().unwrap())),
        "attaching keeps a live tab selected"
    );
}

/// A grok-capable saved server whose own probe detected grok.
fn grok_server(model: &mut AppModel, name: &str, grok: bool) -> made_remote::protocol::AuthorityId {
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{Capabilities, RemoteTarget};

    let id = model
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
        .hold_ssh_probe_result(
            id,
            Ok(Capabilities {
                grok,
                ..Capabilities::new(RemoteTarget::LinuxX64, "probe")
            }),
        )
        .expect("probe result records");
    id
}

#[test]
fn grok_install_starts_automatically_once_per_staged_or_reused_companion() {
    if isolated("grok_install_starts_automatically_once_per_staged_or_reused_companion") {
        return;
    }
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = grok_server(&mut model, "grok-server", true);
    let plain = grok_server(&mut model, "plain-server", false);

    let ctx = egui::Context::default();
    let poll_until = |model: &mut AppModel, ready: &dyn Fn(&AppModel) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            model.logic(&ctx);
            if ready(model) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the model did not reach the expected state");
    };

    // Nothing is installed and no attempt runs before a companion exists:
    // a refused or cancelled staging consent never provisions one.
    for _ in 0..3 {
        model.logic(&ctx);
    }
    assert_eq!(model.remote_grok_install_requests(id), 0);
    assert!(model.remote_grok_install_state(id).is_none());
    assert!(!model.remote_grok_install_running(id));

    // A staged or reused companion plus detected grok starts the bounded
    // attempt by itself: no approval, no stored consent, no card. In this
    // environment it fails closed (no packaged askpass), honestly.
    model.hold_remote_companion_provisioned(id, true);
    assert_eq!(model.remote_grok_install_requests(id), 1);
    assert!(model.remote_grok_install_running(id));
    assert!(matches!(
        model.remote_grok_install_state(id),
        Some(made_app::app::RemoteGrokInstallState::Running)
    ));
    poll_until(&mut model, &|model: &AppModel| {
        !model.remote_grok_install_running(id)
    });
    assert!(
        matches!(
            model.remote_grok_install_state(id),
            Some(made_app::app::RemoteGrokInstallState::Failed { .. })
        ),
        "the attempt fails closed without the packaged helper: {:?}",
        model.remote_grok_install_state(id)
    );

    // The failure is not retried in a loop: frames and repeated verification
    // of the same provisioned companion start nothing.
    for _ in 0..5 {
        model.logic(&ctx);
    }
    model.hold_remote_companion_provisioned(id, true);
    assert_eq!(model.remote_grok_install_requests(id), 1);
    assert!(!model.remote_grok_install_running(id));

    // Only a later explicit attach or verification, after the companion was
    // not provisioned (for example an awaiting update), may run it again.
    model.hold_remote_companion_provisioned(id, false);
    model.logic(&ctx);
    assert_eq!(model.remote_grok_install_requests(id), 1);
    model.hold_remote_companion_provisioned(id, true);
    assert_eq!(model.remote_grok_install_requests(id), 2);
    poll_until(&mut model, &|model: &AppModel| {
        !model.remote_grok_install_running(id)
    });

    // No detected grok means nothing to install into.
    model.hold_remote_companion_provisioned(plain, true);
    model.logic(&ctx);
    assert_eq!(model.remote_grok_install_requests(plain), 0);
    assert!(model.remote_grok_install_state(plain).is_none());
    assert!(!model.remote_grok_install_running(plain));
}

#[test]
fn grok_install_attempts_stay_independent_across_servers() {
    if isolated("grok_install_attempts_stay_independent_across_servers") {
        return;
    }
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let server_a = grok_server(&mut model, "grok-a", true);
    let server_b = grok_server(&mut model, "grok-b", true);

    let ctx = egui::Context::default();
    let poll_until = |model: &mut AppModel, ready: &dyn Fn(&AppModel) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            model.logic(&ctx);
            if ready(model) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the model did not reach the expected state");
    };

    // Each server's own companion starts its own bounded attempt.
    model.hold_remote_companion_provisioned(server_a, true);
    assert!(model.remote_grok_install_running(server_a));

    // Provisioning B must not cancel or overwrite A's in-flight attempt: SSH
    // tabs are independent servers.
    model.hold_remote_companion_provisioned(server_b, true);
    assert!(
        model.remote_grok_install_running(server_a),
        "B's install must not cancel A's in-flight attempt"
    );
    assert!(model.remote_grok_install_running(server_b));
    assert!(
        matches!(
            model.remote_grok_install_state(server_a),
            Some(made_app::app::RemoteGrokInstallState::Running)
        ),
        "A's record stays honest while B starts: {:?}",
        model.remote_grok_install_state(server_a)
    );

    // Both attempts finish on their own, each result recorded against its
    // own authority. In this environment both fail closed (no packaged
    // askpass).
    poll_until(&mut model, &|model: &AppModel| {
        !model.remote_grok_install_running(server_a) && !model.remote_grok_install_running(server_b)
    });
    for (server, name) in [(server_a, "A"), (server_b, "B")] {
        assert!(
            matches!(
                model.remote_grok_install_state(server),
                Some(made_app::app::RemoteGrokInstallState::Failed { .. })
            ),
            "{name}'s attempt fails closed without the packaged helper: {:?}",
            model.remote_grok_install_state(server)
        );
        assert_eq!(model.remote_grok_install_requests(server), 1);
    }

    // Re-verifying B alone runs B's attempt again and leaves A's outcome.
    model.hold_remote_companion_provisioned(server_b, false);
    model.hold_remote_companion_provisioned(server_b, true);
    assert!(model.remote_grok_install_running(server_b));
    assert!(!model.remote_grok_install_running(server_a));
    assert_eq!(model.remote_grok_install_requests(server_a), 1);
    assert_eq!(model.remote_grok_install_requests(server_b), 2);
    assert!(matches!(
        model.remote_grok_install_state(server_a),
        Some(made_app::app::RemoteGrokInstallState::Failed { .. })
    ));
    poll_until(&mut model, &|model: &AppModel| {
        !model.remote_grok_install_running(server_b)
    });
}

fn remote_update_model(
    name: &str,
) -> (
    AppModel,
    made_remote::protocol::AuthorityId,
    made_app::app::WorkspaceId,
) {
    remote_update_model_for(name, false, false)
}

fn remote_update_model_for(
    name: &str,
    claude: bool,
    grok: bool,
) -> (
    AppModel,
    made_remote::protocol::AuthorityId,
    made_app::app::WorkspaceId,
) {
    use made_app::remote_workspace::RemoteWorkspace;
    use made_app::ssh_servers::ServerMetadata;
    use made_platform::Platform;
    use made_remote::protocol::{Identity, RemotePath, TabCapability};

    // `add_ssh_metadata` persists immediately. Refuse to build this model
    // unless the resolved app-data directory is provably under the temp root
    // supplied by an isolated-child helper, so a future direct caller cannot
    // write the user's real ssh-servers.json.
    let test_root = std::env::var_os(ISOLATED_TEST_HOME_ENV)
        .expect("remote_update_model requires an isolated temporary HOME");
    let app_data = made_platform::host_platform()
        .app_paths()
        .expect("test app paths")
        .data_dir;
    assert!(
        app_data.starts_with(&test_root),
        "remote_update_model would write the host app-data registry at {}",
        app_data.display()
    );

    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let id = model
        .add_ssh_metadata(ServerMetadata {
            display_name: name.into(),
            host: format!("{name}.example"),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .expect("server metadata saves");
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
    if claude || grok {
        model
            .hold_ssh_probe_result(
                id,
                Ok(made_remote::protocol::Capabilities {
                    grok,
                    ..made_remote::protocol::Capabilities::new(
                        made_remote::protocol::RemoteTarget::LinuxX64,
                        "probe",
                    )
                }),
            )
            .expect("probe result records");
    }
    if claude {
        model
            .hold_ssh_claude_detection(id, true)
            .expect("detection records");
        model
            .attach_remote_claude_model(id, workspace)
            .expect("remote claude model");
    } else {
        model
            .attach_remote_model(id, workspace, false)
            .expect("remote model");
    }
    let remote_id = model.active_workspace_id().expect("remote tab");
    model
        .workspace_mut(remote_id)
        .unwrap()
        .hold_remote_target("x86_64-unknown-linux-gnu");
    (model, id, remote_id)
}

fn update_required_error() -> made_app::ssh_servers::AttemptError {
    made_app::ssh_servers::AttemptError {
        class: made_app::remote_session::SshFailureClass::UpdateRequired,
        detail: "the installed companion must be updated with explicit approval".to_owned(),
        fingerprint: None,
    }
}

#[test]
fn same_version_update_waits_for_separate_approval_and_reports_the_real_reason() {
    if isolated("same_version_update_waits_for_separate_approval_and_reports_the_real_reason") {
        return;
    }
    let (mut model, authority, remote_id) = remote_update_model_for("update-boundary", false, true);
    assert!(model.remote_grok_detected_on(authority).unwrap());
    assert_eq!(model.remote_grok_install_requests(authority), 0);
    model
        .workspace_mut(remote_id)
        .unwrap()
        .deliver_stage_result(Err(update_required_error()));
    let ctx = egui::Context::default();
    model.logic(&ctx);

    let workbench = model.workspace(remote_id).unwrap();
    assert!(workbench.remote_needs_update());
    assert!(
        !workbench.companion_spawn_requested(),
        "a same-version mismatch must not spawn the companion before approval"
    );
    assert!(!workbench.remote_update_approved());
    assert_eq!(
        workbench.remote_update_target(),
        Some("x86_64-unknown-linux-gnu")
    );
    assert!(
        workbench
            .remote_detail()
            .unwrap()
            .contains("installed companion must be updated"),
        "the actual companion update reason must survive: {:?}",
        workbench.remote_detail()
    );
    // The staged package is not trusted while the update is unapproved, so
    // the automatic Grok install has not been requested.
    assert_eq!(model.remote_grok_install_requests(authority), 0);
    assert!(model.remote_grok_install_state(authority).is_none());

    // A pre-attach stage failure has no tree to show and must not spin.
    let projection = workbench.remote_workspace().unwrap().projection();
    assert!(matches!(
        projection.root_state,
        made_app::remote_workspace::Freshness::Unavailable(_)
    ));
    assert!(projection.directories.is_empty());

    // The initial provisioning consent is not granted or implied.
    assert!(!model
        .remote_provision_consent_granted(authority)
        .expect("consent state"));

    // The copied report keeps the actual reason, version and honest failure
    // classification, with no path/hash/secret.
    let report = model
        .workspace(remote_id)
        .unwrap()
        .sanitized_diagnostics_text();
    assert!(
        report.contains("installed companion must be updated"),
        "the copied report must preserve the companion update reason: {report}"
    );
    assert!(
        report.contains(&format!("remote version: {}", made_app::APP_VERSION)),
        "{report}"
    );
    assert!(!report.contains("ssh connection failed"), "{report}");
    assert!(
        !report
            .split_whitespace()
            .any(|word| word.len() >= 32 && word.chars().all(|ch| ch.is_ascii_hexdigit())),
        "the copied report must not add a hash: {report}"
    );

    // Approval starts only this attempt's update stage; the companion still
    // waits for a successful stage result.
    model
        .approve_remote_companion_update()
        .expect("update approval");
    let workbench = model.workspace(remote_id).unwrap();
    assert!(workbench.remote_update_approved());
    assert!(workbench.remote_update_in_progress());
    assert!(!workbench.companion_spawn_requested());

    // Approved update success continues the normal companion launch.
    model
        .workspace_mut(remote_id)
        .unwrap()
        .deliver_stage_result(Ok(()));
    let workbench = model.workspace(remote_id).unwrap();
    assert!(workbench.companion_spawn_requested());
    assert!(!workbench.remote_needs_update());
    assert!(!workbench.remote_update_approved());
    // The stage success also starts an asynchronous companion attach. Its
    // failure would clear install readiness, so publish the diagnostics
    // snapshot without ticking the remote tab: that reads this tab's
    // post-stage provisioning while the attach result is still queued.
    made_app::integrations::grok::hold_diagnostics(
        &mut model,
        made_app::integrations::grok::GrokDiagnosticsHold::NotOnPath,
    );
    assert_eq!(
        model.remote_grok_install_requests(authority),
        1,
        "the approved update, once swapped and verified, requests the install once"
    );
    assert!(model.remote_grok_install_running(authority));
    // Release the queued attach result now that the stage-success transition
    // has been observed; the frame loop consumes it and the thread exits.
    model.logic(&ctx);

    // A later exact staging reuse succeeds without another update prompt.
    model
        .workspace_mut(remote_id)
        .unwrap()
        .deliver_stage_result(Ok(()));
    let workbench = model.workspace(remote_id).unwrap();
    assert!(!workbench.remote_needs_update());
    assert!(!workbench.remote_update_approved());
    assert!(workbench.companion_spawn_requested());
    drop(model);
}

#[test]
fn staged_or_reused_companion_requests_the_grok_install_only_when_grok_was_detected() {
    if isolated("staged_or_reused_companion_requests_the_grok_install_only_when_grok_was_detected")
    {
        return;
    }
    use made_app::integrations::grok::{hold_diagnostics, GrokDiagnosticsHold};

    // Staged (or exactly reused: the stage reports the same success) with
    // detected grok: one request, with no approval anywhere.
    let (mut model, authority, remote_id) = remote_update_model_for("grok-staged", false, true);
    assert!(model.remote_grok_detected_on(authority).unwrap());
    hold_diagnostics(&mut model, GrokDiagnosticsHold::NotOnPath);
    assert_eq!(
        model.remote_grok_install_requests(authority),
        0,
        "nothing is installed before the companion is staged or verified"
    );
    model
        .workspace_mut(remote_id)
        .unwrap()
        .deliver_stage_result(Ok(()));
    hold_diagnostics(&mut model, GrokDiagnosticsHold::NotOnPath);
    assert_eq!(model.remote_grok_install_requests(authority), 1);
    assert!(model.remote_grok_install_running(authority));
    // Further frames with the same provisioned companion never re-request.
    hold_diagnostics(&mut model, GrokDiagnosticsHold::NotOnPath);
    assert_eq!(model.remote_grok_install_requests(authority), 1);
    drop(model);

    // Refused or cancelled staging consent: no companion, no request.
    let (mut model, authority, _remote_id) = remote_update_model_for("grok-refused", false, true);
    model.deny_remote_provision();
    hold_diagnostics(&mut model, GrokDiagnosticsHold::NotOnPath);
    assert_eq!(model.remote_grok_install_requests(authority), 0);
    assert!(model.remote_grok_install_state(authority).is_none());
    assert!(!model.remote_grok_install_running(authority));
    drop(model);

    // No detected grok: a staged companion has nothing to install into.
    let (mut model, authority, remote_id) = remote_update_model("grok-absent");
    assert!(!model.remote_grok_detected_on(authority).unwrap_or(false));
    model
        .workspace_mut(remote_id)
        .unwrap()
        .deliver_stage_result(Ok(()));
    hold_diagnostics(&mut model, GrokDiagnosticsHold::NotOnPath);
    assert_eq!(model.remote_grok_install_requests(authority), 0);
    assert!(model.remote_grok_install_state(authority).is_none());
    drop(model);
}

#[test]
fn update_refusal_writes_nothing_and_failed_update_keeps_retry_actionable() {
    if isolated("update_refusal_writes_nothing_and_failed_update_keeps_retry_actionable") {
        return;
    }
    let (mut model, authority, remote_id) = remote_update_model_for("update-refusal", false, true);
    model
        .workspace_mut(remote_id)
        .unwrap()
        .deliver_stage_result(Err(update_required_error()));
    model.refuse_remote_companion_update();

    let workbench = model.workspace(remote_id).unwrap();
    assert!(!workbench.remote_needs_update());
    assert!(!workbench.remote_update_approved());
    assert!(!workbench.companion_spawn_requested());
    assert_eq!(model.remote_grok_install_requests(authority), 0);
    assert!(
        workbench
            .remote_detail()
            .unwrap()
            .contains("Nothing was written or deleted"),
        "{:?}",
        workbench.remote_detail()
    );

    let (mut model, _authority, remote_id) = remote_update_model("update-retry");
    model
        .workspace_mut(remote_id)
        .unwrap()
        .deliver_stage_result(Err(update_required_error()));
    model
        .approve_remote_companion_update()
        .expect("update approval");
    model
        .workspace_mut(remote_id)
        .unwrap()
        .deliver_stage_result(Err(made_app::ssh_servers::AttemptError {
            class: made_app::remote_session::SshFailureClass::Timeout,
            detail: "ssh connection timed out".to_owned(),
            fingerprint: None,
        }));
    let workbench = model.workspace(remote_id).unwrap();
    assert!(workbench.remote_needs_update());
    assert!(workbench.remote_update_failed());
    assert!(
        !workbench.companion_spawn_requested(),
        "a failed update stage must not fall through to the companion"
    );
    assert!(workbench
        .remote_detail()
        .unwrap()
        .contains("ssh connection timed out"));
    model.retry_remote_companion_update().expect("update retry");
    let workbench = model.workspace(remote_id).unwrap();
    assert!(workbench.remote_update_approved());
    assert!(workbench.remote_update_in_progress());
    assert!(
        !workbench.remote_update_failed(),
        "a new retry attempt clears the previous update failure"
    );
    assert!(!workbench.companion_spawn_requested());
}

#[test]
fn terminal_update_failures_clear_consent_before_a_later_normal_stage() {
    if isolated("terminal_update_failures_clear_consent_before_a_later_normal_stage") {
        return;
    }
    use made_app::remote_session::SshFailureClass;
    for class in [
        SshFailureClass::AuthFailed,
        SshFailureClass::Cancelled,
        SshFailureClass::MissingCapability,
        SshFailureClass::ChangedHostKey,
    ] {
        let (mut model, _authority, remote_id) =
            remote_update_model(&format!("terminal-update-{class:?}"));
        model
            .workspace_mut(remote_id)
            .unwrap()
            .deliver_stage_result(Err(update_required_error()));
        model
            .approve_remote_companion_update()
            .expect("update approval");
        assert!(model.workspace(remote_id).unwrap().remote_update_approved());

        model
            .workspace_mut(remote_id)
            .unwrap()
            .deliver_stage_result(Err(made_app::ssh_servers::AttemptError {
                class,
                detail: format!("terminal {class:?}"),
                fingerprint: None,
            }));
        let workbench = model.workspace(remote_id).unwrap();
        assert!(
            !workbench.remote_update_approved(),
            "{class:?} must clear this attempt's update consent"
        );
        assert!(
            !workbench.remote_update_failed(),
            "{class:?} must not leave an update retry card"
        );
        assert!(!workbench.remote_needs_update(), "{class:?}");
        assert!(
            workbench.remote_update_target().is_none(),
            "{class:?} must clear the update target"
        );

        // A later ordinary stage failure must stay an ordinary open failure;
        // it must not inherit update consent or an update retry state.
        model
            .workspace_mut(remote_id)
            .unwrap()
            .deliver_stage_result(Err(made_app::ssh_servers::AttemptError {
                class: SshFailureClass::Timeout,
                detail: "ssh connection timed out".to_owned(),
                fingerprint: None,
            }));
        let workbench = model.workspace(remote_id).unwrap();
        assert!(
            !workbench.remote_needs_update(),
            "{class:?} let a later stage inherit update consent"
        );
        assert!(!workbench.remote_update_failed(), "{class:?}");
        assert!(!workbench.remote_update_approved(), "{class:?}");
    }
}

fn registry_file_exists(root: &std::path::Path) -> bool {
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

/// Run the update tests with an outer temporary HOME/XDG. Each test must
/// isolate itself in a nested temp HOME, so the outer root never receives the
/// private SSH registry that `add_ssh_metadata` persists immediately.
#[test]
fn update_tests_never_write_the_host_app_data_registry() {
    if std::env::var_os("MADE_WORKSPACE_TEST_CHILD").is_some() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let tmp = home.path().join("tmp");
    let runtime = home.path().join("runtime");
    let roaming = home.path().join("AppData").join("Roaming");
    let local = home.path().join("AppData").join("Local");
    for directory in [&tmp, &runtime, &roaming, &local] {
        std::fs::create_dir_all(directory).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    for name in [
        "same_version_update_waits_for_separate_approval_and_reports_the_real_reason",
        "update_refusal_writes_nothing_and_failed_update_keeps_retry_actionable",
        "terminal_update_failures_clear_consent_before_a_later_normal_stage",
        "claude_ssh_against_an_out_of_date_companion_requires_the_ssh_06_update",
    ] {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", name, "--nocapture"])
            .env_remove("MADE_WORKSPACE_TEST_CHILD")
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
        let output = command.output().unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{name} failed in the canary HOME:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !registry_file_exists(home.path()),
            "{name} wrote {} under the host app-data root",
            made_app::ssh_servers::REGISTRY_FILE
        );
    }
}

/// CV-02, CV-20: an agent on a server asks for the mode as one here does, and
/// opens in the mode that was chosen then.
#[test]
fn an_agent_on_a_server_opens_in_the_chosen_mode() {
    if isolated("an_agent_on_a_server_opens_in_the_chosen_mode") {
        return;
    }
    use made_app::ssh_servers::ServerMetadata;
    use made_app::tab_mode::{TabMode, TabModes};
    use made_remote::protocol::{Capabilities, RemotePath, RemoteTarget};

    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    model.set_tab_modes(TabModes::stored(None));
    let authority = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "claude-server".into(),
            host: "claude-server.example".into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .unwrap();
    let probe = Capabilities::new(RemoteTarget::LinuxX64, "probe");
    model.hold_ssh_probe_result(authority, Ok(probe)).unwrap();
    model.hold_ssh_claude_detection(authority, true).unwrap();
    let launch = |model: &mut AppModel| {
        let target = TerminalTarget::RemoteClaude { authority };
        let folder = RemotePath::new(b"/srv".to_vec()).unwrap();
        model.begin_remote_workspace_in(target, folder).unwrap();
    };

    launch(&mut model);
    assert_eq!(model.mode_question(), Some("Claude Code"));
    model.answer_mode_question(None);
    assert_eq!(model.workspace_count(), 0);
    launch(&mut model);
    model.answer_mode_question(Some(TabMode::Chat));
    launch(&mut model);
    assert_eq!(model.mode_question(), None, "it is remembered");
    assert_eq!(model.workspace_count(), 2);
    let tab = model.active_workspace_id().unwrap();
    assert_eq!(model.workspace(tab).unwrap().mode(), TabMode::Chat);

    // A shell has no mode.
    let folder = RemotePath::new(b"/srv".to_vec()).unwrap();
    let shell = TerminalTarget::RemoteShell { authority };
    model.set_tab_modes(TabModes::stored(None));
    model.begin_remote_workspace_in(shell, folder).unwrap();
    assert_eq!(model.mode_question(), None);
    let tab = model.active_workspace_id().unwrap();
    assert_eq!(model.workspace(tab).unwrap().mode(), TabMode::Terminal);
    model.shutdown();
}

#[test]
fn claude_ssh_requires_detection_and_launches_remote_claude_directly() {
    if isolated("claude_ssh_requires_detection_and_launches_remote_claude_directly") {
        return;
    }
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{Capabilities, RemoteTarget};

    let capabilities = Capabilities::new(RemoteTarget::LinuxX64, "probe");
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let mut add = |name: &str| {
        model
            .add_ssh_metadata(ServerMetadata {
                display_name: name.into(),
                host: format!("{name}.example"),
                user: None,
                port: None,
                key_file: None,
                initial_directory: None,
            })
            .expect("server metadata saves")
    };
    let with_claude = add("claude-server");
    let without_claude = add("plain-server");
    for id in [with_claude, without_claude] {
        model
            .hold_ssh_probe_result(id, Ok(capabilities.clone()))
            .expect("probe result records");
    }
    model
        .hold_ssh_claude_detection(with_claude, true)
        .expect("detection records");

    // The row exists only where that server's own probe detected claude.
    assert!(model.remote_claude_detected_on(with_claude).unwrap());
    assert!(!model.remote_claude_detected_on(without_claude).unwrap());

    // The current tab keeps running: open a local shell tab first.
    model.open_plan(LaunchPlan::open(&root, WorkspaceSource::Picker).unwrap());
    model.ensure_workbench();
    let local_id = model.active_workspace_id().expect("local tab");

    let slash = || made_remote::protocol::RemotePath::new(b"/".to_vec()).unwrap();
    model
        .begin_remote_workspace_in(
            TerminalTarget::RemoteClaude {
                authority: with_claude,
            },
            slash(),
        )
        .expect("claude ssh starts");
    let claude_id = model.active_workspace_id().expect("remote claude tab");
    assert_ne!(claude_id, local_id, "the launch opens a new tab");
    assert!(
        !model.is_picker(),
        "a direct Claude Code SSH launch must not open a folder picker"
    );
    assert_eq!(
        model.workspace(claude_id).unwrap().terminal_target(),
        TerminalTarget::RemoteClaude {
            authority: with_claude
        },
    );
    assert!(
        model
            .workspace(local_id)
            .and_then(made_app::Workbench::terminal)
            .is_some_and(made_app::TerminalPane::is_running),
        "the current tab keeps running across the Claude Code SSH launch"
    );

    // An undetected server never starts a launch, locally or remotely.
    let before = model.workspace_count();
    assert!(model
        .begin_remote_workspace_in(
            TerminalTarget::RemoteClaude {
                authority: without_claude
            },
            slash(),
        )
        .is_err());
    assert_eq!(model.workspace_count(), before);
}

#[test]
fn claude_ssh_against_an_out_of_date_companion_requires_the_ssh_06_update() {
    if isolated("claude_ssh_against_an_out_of_date_companion_requires_the_ssh_06_update") {
        return;
    }
    let (mut model, authority, remote_id) = remote_update_model_for("claude-update", true, false);
    assert_eq!(
        model.workspace(remote_id).unwrap().terminal_target(),
        TerminalTarget::RemoteClaude { authority },
    );
    // The staged companion predates the Claude target: the fixed stage
    // reports the same-version mismatch before any companion is spawned.
    model
        .workspace_mut(remote_id)
        .unwrap()
        .deliver_stage_result(Err(update_required_error()));
    let ctx = egui::Context::default();
    model.logic(&ctx);

    let workbench = model.workspace(remote_id).unwrap();
    assert!(workbench.remote_needs_update(), "SSH-06 update-required");
    assert!(
        !workbench.companion_spawn_requested(),
        "no companion, so no remote shell or other program, starts"
    );
    assert!(!workbench.remote_update_approved());
    assert_eq!(
        workbench.terminal_target(),
        TerminalTarget::RemoteClaude { authority },
        "the tab does not fall back to a shell"
    );
    assert!(
        workbench.terminal().is_none(),
        "no local shell or process backs the tab"
    );
    assert!(workbench
        .remote_detail()
        .unwrap()
        .contains("installed companion must be updated"));

    // Refusing leaves everything untouched: nothing written, nothing started.
    model.refuse_remote_companion_update();
    let workbench = model.workspace(remote_id).unwrap();
    assert!(!workbench.remote_needs_update());
    assert!(!workbench.companion_spawn_requested());
    assert!(workbench
        .remote_detail()
        .unwrap()
        .contains("Nothing was written or deleted"));
    assert!(workbench.terminal().is_none());
}

// ---- Characterization: tab presentation by precedence (agent-integration-modules phase 0) ----

/// Tab presentation (label, mark, dots, tooltip title, accessible name) for
/// every combination of OpenCode active, Claude Code present and Grok open, in
/// a local shell tab, and for OpenCode and Grok in a remote shell tab, written
/// against the code before the integration-module refactor. The expected
/// records below do not change during the refactor; only the adapter block
/// does.
///
/// Not reachable from an external test: a remote tab that presents Claude Code,
/// because its presence arrives only through the remote terminal stream. The
/// remote precedence of Grok Build over Claude Code (SSH-10) is therefore not
/// pinned here.
#[cfg(unix)]
mod tab_presentation_characterization {
    use std::net::TcpStream;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use eframe::egui;
    use made_app::app::{AppModel, AppOptions, WorkspaceId};
    use made_app::ui::workspace_tab_id;
    use made_app::workspace::WorkspaceLaunch;
    use serde_json::json;
    use tungstenite::WebSocket;

    use super::{connect, credentials, isolated, open, state, type_command, write_grok_inventory};

    // BEGIN characterization adapter
    use made_app::explorer_icons;
    use made_remote::protocol::{
        ClaudeActivity, ClaudeSessionInfo, ClaudeSessionSnapshot, GrokActivity, GrokSessionInfo,
        GrokSessionSnapshot, Identity, Operation, RemotePath, TabCapability, WireEnvelope,
    };

    /// The marks a tab can show, with the SVG they are painted from.
    fn marks(ctx: &egui::Context, px: u32) -> Vec<(&'static str, egui::TextureId)> {
        let opencode = explorer_icons::icon_by_file_name("opencode.svg").expect("vendored icon");
        ctx.include_bytes(opencode.uri(), opencode.bytes());
        let hint = egui::load::SizeHint::Size {
            width: px,
            height: px,
            maintain_aspect_ratio: false,
        };
        let opencode_texture =
            match ctx.try_load_texture(opencode.uri(), egui::TextureOptions::default(), hint) {
                Ok(egui::load::TexturePoll::Ready { texture }) => texture.id,
                _ => panic!("opencode.svg did not load"),
            };
        vec![
            ("opencode", opencode_texture),
            (
                "grok",
                embedded_svg(
                    ctx,
                    "bytes://grok.svg",
                    include_bytes!("../assets/grok.svg"),
                    px,
                ),
            ),
            (
                "claude-code",
                embedded_svg(
                    ctx,
                    "bytes://claude-code.svg",
                    include_bytes!("../assets/claude-code.svg"),
                    px,
                ),
            ),
        ]
    }

    /// Make Claude Code present in the shell tab through the status protocol,
    /// with a window title. A foreground `tail` child of the shell keeps it
    /// off its prompt and relays `emit` from its first byte, so the sequences
    /// are read whether they are appended before or after `tail` opens the
    /// file. They are appended only once `tail` runs: the shell's prompt
    /// report, written to the terminal before `tail` started, is drawn in an
    /// earlier frame and cannot clear the status.
    fn make_claude_present(lite: &mut Lite, id: WorkspaceId, emit: &Path) {
        let workbench = lite.model.workspace_mut(id).unwrap();
        let shell = workbench
            .terminal()
            .and_then(made_app::TerminalPane::pid)
            .expect("shell pid");
        type_command(workbench, &format!("tail -c +1 -f '{}'", emit.display()));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            lite.render();
            let started = std::process::Command::new("pgrep")
                .args(["-P", &shell.to_string(), "tail"])
                .output()
                .is_ok_and(|out| !out.stdout.is_empty());
            if started {
                break;
            }
            assert!(Instant::now() < deadline, "tail did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        lite.render();
        {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new().append(true).open(emit).unwrap();
            file.write_all(b"]0;Window title").unwrap();
            file.write_all(b"]7501;state=working:app=claude-code")
                .unwrap();
        }
        lite.pump_until("claude present", |model| {
            model
                .workspace(id)
                .and_then(made_app::integrations::claude_code::tab)
                .is_some_and(|tab| tab.present())
        });
    }

    /// Open one Grok session owned by the shell tab. Its attachment alone is
    /// observed, so the dot is idle whatever the hook timing.
    fn make_grok_open(lite: &mut Lite, id: WorkspaceId, root: &Path) {
        let pid = lite
            .model
            .workspace(id)
            .and_then(made_app::Workbench::terminal)
            .and_then(made_app::TerminalPane::pid)
            .expect("shell pid");
        write_grok_inventory(&[json!({
            "pid": pid,
            "session_id": "grok-session",
            "cwd": root,
            "opened_at": "2024-01-01T00:00:01Z",
        })]);
    }

    /// Connect OpenCode to the tab's bridge with one idle session.
    fn make_opencode_active(lite: &mut Lite, id: WorkspaceId, root: &Path) -> WebSocket<TcpStream> {
        let options = credentials(lite.model.workspace(id).unwrap());
        let mut socket = connect(&options);
        state(&mut socket, 1, root);
        lite.pump_until("opencode connected", |model| {
            model.workspace(id).unwrap().is_connected()
        });
        socket
    }

    /// A remote shell tab on a saved server.
    fn remote_tab(lite_model: &mut AppModel, name: &str) -> WorkspaceId {
        use made_app::remote_workspace::RemoteWorkspace;
        use made_app::ssh_servers::ServerMetadata;
        let authority = lite_model
            .add_ssh_metadata(ServerMetadata {
                display_name: name.into(),
                host: name.into(),
                user: None,
                port: None,
                key_file: None,
                initial_directory: None,
            })
            .expect("server metadata saves");
        lite_model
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
        lite_model.active_workspace_id().unwrap()
    }

    /// Open Grok on the remote tab, working.
    fn remote_grok_open(lite: &mut Lite, id: WorkspaceId) {
        let workbench = lite.model.workspace_mut(id).unwrap();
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
                            session_id: "remote-grok".to_owned(),
                            cwd: Some(RemotePath::new(b"/project".to_vec()).unwrap()),
                            opened_at: 1,
                            activity: GrokActivity::Working,
                        }],
                    },
                },
            ))
            .expect("the current-attach Grok snapshot applies");
    }

    /// Relay one owned busy remote Claude Code session (or none, releasing
    /// it) at `revision`, in `directory`, and let the tab apply it.
    fn remote_claude_sessions(
        lite: &mut Lite,
        id: WorkspaceId,
        revision: u64,
        directory: Option<&str>,
    ) {
        let workbench = lite.model.workspace_mut(id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let identity = remote.identity().clone();
        let sessions: Vec<ClaudeSessionInfo> = directory
            .map(|directory| ClaudeSessionInfo {
                session_id: "remote-claude".to_owned(),
                pid: 4242,
                cwd: Some(RemotePath::new(directory.as_bytes().to_vec()).unwrap()),
                activity: ClaudeActivity::Busy,
                title: "Remote session".to_owned(),
                recency: 1,
                nested: false,
            })
            .into_iter()
            .collect();
        let owned = sessions.len();
        remote
            .accept_claude(WireEnvelope::new(
                identity,
                1,
                Operation::ClaudeEvent {
                    snapshot: ClaudeSessionSnapshot {
                        revision,
                        hooks_available: true,
                        sessions,
                    },
                },
            ))
            .expect("the current-attach Claude Code event applies");
        lite.pump_until("remote claude sessions", |model| {
            model
                .workspace(id)
                .and_then(made_app::integrations::claude_code::tab)
                .is_some_and(|tab| tab.session_count() == owned)
        });
    }

    /// Connect OpenCode on the remote tab with one busy session.
    fn remote_opencode_active(lite: &mut Lite, id: WorkspaceId) {
        let snapshot: made_bridge::state::SessionSnapshot = serde_json::from_value(json!({
            "revision": 1,
            "activeSessionID": "remote-opencode",
            "tabsEnabled": true,
            "sessions": [{
                "sessionID": "remote-opencode",
                "title": "Remote",
                "active": true,
                "busy": true,
                "directory": "/project"
            }]
        }))
        .unwrap();
        let workbench = lite.model.workspace_mut(id).unwrap();
        let remote = workbench.remote_workspace_mut().unwrap();
        let identity = remote.identity().clone();
        remote
            .accept_session_event(WireEnvelope::new(
                identity,
                1,
                Operation::SessionSnapshot { snapshot },
            ))
            .expect("the current-attach session snapshot applies");
        lite.pump_until("remote sessions", |model| {
            model.workspace(id).unwrap().session_map().rows().len() == 1
        });
    }
    // END characterization adapter

    /// Minimal headless frame driver for the tab strip.
    struct Lite {
        ctx: egui::Context,
        model: AppModel,
        started: Instant,
        last_time: f64,
    }

    impl Lite {
        fn new(model: AppModel) -> Self {
            let ctx = egui::Context::default();
            made_app::theme::install(&ctx);
            ctx.enable_accesskit();
            ctx.style_mut_of(egui::Theme::Dark, |style| {
                style.interaction.tooltip_delay = 0.0
            });
            Self {
                ctx,
                model,
                started: Instant::now(),
                last_time: 0.0,
            }
        }

        fn render_events(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            self.model.logic(&self.ctx);
            let time = self.started.elapsed().as_secs_f64().max(self.last_time);
            self.last_time = time;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut output = self.ctx.run_ui(raw, |ui| self.model.ui(ui));
            output.textures_delta.clear();
            output
        }

        fn render(&mut self) -> egui::FullOutput {
            self.render_events(Vec::new())
        }

        fn pump_until(&mut self, what: &str, mut predicate: impl FnMut(&AppModel) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !predicate(&self.model) && Instant::now() < deadline {
                self.render();
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                predicate(&self.model),
                "runtime did not reach expected state: {what}"
            );
        }

        /// Render until the tab strip paints `label` inside the tab.
        fn render_until_label(&mut self, id: WorkspaceId, label: &str) -> egui::FullOutput {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let output = self.render();
                let tab = self.ctx.read_response(workspace_tab_id(id)).map(|r| r.rect);
                if tab.is_some_and(|tab| {
                    text_rects(&output, label)
                        .iter()
                        .any(|rect| tab.contains_rect(*rect))
                }) {
                    return output;
                }
                assert!(
                    Instant::now() < deadline,
                    "tab strip did not paint `{label}` within 10s"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        /// Hover the tab and return the tooltip lines that appear.
        fn hover_lines(&mut self, id: WorkspaceId) -> Vec<String> {
            let corner = egui::pos2(4.0, 796.0);
            self.render_events(vec![egui::Event::PointerMoved(corner)]);
            self.render();
            let before = output_lines(&self.render());
            let position = self
                .ctx
                .read_response(workspace_tab_id(id))
                .expect("tab")
                .rect
                .center();
            self.render_events(vec![egui::Event::PointerMoved(position)]);
            self.render_events(vec![egui::Event::PointerMoved(position)]);
            // Tooltip areas appear a pass or more after hover begins: take the
            // text once it has been the same for several passes.
            let mut after = output_lines(&self.render());
            let mut same = 0;
            let deadline = Instant::now() + Duration::from_secs(10);
            // The tab's close button, one line, comes before it.
            while after.len() <= before.len() + 1 || same < 5 {
                assert!(
                    Instant::now() < deadline,
                    "tooltip did not settle within 10s"
                );
                std::thread::sleep(Duration::from_millis(20));
                let next = output_lines(&self.render());
                same = if next == after { same + 1 } else { 0 };
                after = next;
            }
            // Count-aware difference: a line the screen already paints once
            // (the folder path, for one) can appear a second time as the tooltip.
            let mut remaining = before;
            after.retain(
                |line| match remaining.iter().position(|seen| seen == line) {
                    Some(index) => {
                        remaining.remove(index);
                        false
                    }
                    None => true,
                },
            );
            after
        }
    }

    impl Drop for Lite {
        fn drop(&mut self) {
            self.model.shutdown();
        }
    }

    fn embedded_svg(
        ctx: &egui::Context,
        uri: &'static str,
        bytes: &'static [u8],
        px: u32,
    ) -> egui::TextureId {
        ctx.include_bytes(uri, bytes);
        let hint = egui::load::SizeHint::Size {
            width: px,
            height: px,
            maintain_aspect_ratio: false,
        };
        match ctx.try_load_texture(uri, egui::TextureOptions::default(), hint) {
            Ok(egui::load::TexturePoll::Ready { texture }) => texture.id,
            _ => panic!("{uri} did not load"),
        }
    }

    fn walk(output: &egui::FullOutput, mut visit: impl FnMut(&egui::Shape)) {
        fn go(shape: &egui::Shape, visit: &mut impl FnMut(&egui::Shape)) {
            match shape {
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        go(shape, visit);
                    }
                }
                other => visit(other),
            }
        }
        for clipped in &output.shapes {
            go(&clipped.shape, &mut visit);
        }
    }

    fn output_lines(output: &egui::FullOutput) -> Vec<String> {
        let mut lines = Vec::new();
        walk(output, |shape| {
            if let egui::Shape::Text(text) = shape {
                lines.push(text.galley.job.text.clone());
            }
        });
        lines
    }

    fn text_rects(output: &egui::FullOutput, needle: &str) -> Vec<egui::Rect> {
        let mut rects = Vec::new();
        walk(output, |shape| {
            if let egui::Shape::Text(text) = shape {
                if text.pos.y <= 55.0 && text.galley.job.text.contains(needle) {
                    rects.push(egui::Rect::from_min_size(text.pos, text.galley.size()));
                }
            }
        });
        rects
    }

    /// The tab strip label: the text painted in the tab above the title bar
    /// line that is not a dot or an icon.
    fn tab_label(output: &egui::FullOutput, tab: egui::Rect) -> String {
        let mut labels = Vec::new();
        walk(output, |shape| {
            if let egui::Shape::Text(text) = shape {
                let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                if text.pos.y <= 55.0 && tab.contains_rect(rect) {
                    labels.push((text.pos.x, text.galley.job.text.clone()));
                }
            }
        });
        labels.sort_by(|a, b| a.0.total_cmp(&b.0));
        labels
            .into_iter()
            .map(|(_, text)| text)
            .collect::<Vec<_>>()
            .join("|")
    }

    fn tab_mark(ctx: &egui::Context, output: &egui::FullOutput, tab: egui::Rect) -> &'static str {
        let px = (output.pixels_per_point * 16.0).round() as u32;
        let known = marks(ctx, px);
        let mut found = "none";
        walk(output, |shape| {
            if let egui::Shape::Rect(rect) = shape {
                let texture = rect.fill_texture_id();
                if texture != egui::TextureId::default()
                    && (rect.rect.width() - 16.0).abs() < 0.75
                    && (rect.rect.height() - 16.0).abs() < 0.75
                    && tab.contains_rect(rect.rect)
                {
                    found = known
                        .iter()
                        .find(|(_, id)| *id == texture)
                        .map_or("unknown", |(name, _)| name);
                }
            }
        });
        found
    }

    fn tab_dots(output: &egui::FullOutput, tab: egui::Rect) -> Vec<String> {
        let corner = egui::pos2(tab.right() - 10.0, tab.center().y);
        let mut dots = Vec::new();
        walk(output, |shape| {
            if let egui::Shape::Circle(circle) = shape {
                if (circle.radius - 2.0).abs() < 0.1
                    && (circle.center.y - corner.y).abs() < 0.75
                    && circle.center.x <= corner.x + 0.75
                    && circle.center.x >= corner.x - 7.0 * 7.0 - 0.75
                {
                    dots.push((circle.center.x, dot_tone(circle.fill)));
                }
            }
        });
        dots.sort_by(|a, b| a.0.total_cmp(&b.0));
        dots.into_iter().map(|(_, color)| color).collect()
    }

    /// The documented tone a status dot is painted with. The busy dot pulses,
    /// so its exact color varies by a few units between frames.
    fn dot_tone(fill: egui::Color32) -> String {
        let near = |tone: egui::Color32| {
            let [r, g, b, _] = fill.to_srgba_unmultiplied();
            let [tr, tg, tb, _] = tone.to_srgba_unmultiplied();
            (i32::from(r) - i32::from(tr)).abs() <= 3
                && (i32::from(g) - i32::from(tg)).abs() <= 3
                && (i32::from(b) - i32::from(tb)).abs() <= 3
        };
        if near(made_app::theme::ACCENT) {
            "busy".to_owned()
        } else if near(made_app::theme::WARNING) {
            "attention".to_owned()
        } else if near(made_app::theme::TEXT_TERTIARY) {
            "idle".to_owned()
        } else {
            format!("other {fill:?}")
        }
    }

    fn accessible_name(output: &egui::FullOutput, id: WorkspaceId) -> String {
        let update = output
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit update was produced");
        let (_, node) = update
            .nodes
            .iter()
            .find(|(node_id, _)| *node_id == workspace_tab_id(id).accesskit_id())
            .expect("the tab has an accessible node");
        format!(
            "{:?}: {}",
            node.role(),
            node.label().unwrap_or("<no label>")
        )
    }

    /// One tab's presentation as a record.
    fn presentation(lite: &mut Lite, id: WorkspaceId, label: &str, root: &str) -> String {
        let output = lite.render_until_label(id, label);
        let output = {
            // One more pass settles geometry after a branding switch.
            drop(output);
            lite.render()
        };
        let tab = lite
            .ctx
            .read_response(workspace_tab_id(id))
            .expect("tab")
            .rect;
        let record = format!(
            "label={}\nmark={}\ndots={:?}\naccessible={}\n",
            tab_label(&output, tab),
            tab_mark(&lite.ctx, &output, tab),
            tab_dots(&output, tab),
            accessible_name(&output, id),
        );
        let tooltip: Vec<String> = lite
            .hover_lines(id)
            .into_iter()
            .map(|line| line.replace(root, "<root>"))
            .collect();
        format!("{record}tooltip={tooltip:?}\n")
    }

    fn local_record(opencode: bool, claude: bool, grok: bool, claude_first: bool) -> String {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("project-alpha");
        std::fs::create_dir(&root).unwrap();
        write_grok_inventory(&[]);
        let mut model =
            AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
        open(&mut model, &root);
        let id = model.active_workspace_id().unwrap();
        let mut lite = Lite::new(model);
        lite.pump_until("shell pid", |model| {
            model
                .workspace(id)
                .and_then(made_app::Workbench::terminal)
                .is_some_and(|terminal| terminal.pid().is_some())
        });
        // The tooltip is read as what hovering adds to the screen, so the
        // shell's startup output (its prompt) must be on screen before then;
        // painted while the tooltip settles, it read as tooltip text.
        let output_bytes = |model: &AppModel| {
            model
                .workspace(id)
                .and_then(made_app::Workbench::terminal)
                .map_or(0, |terminal| terminal.output_bytes())
        };
        lite.pump_until("shell output", |model| output_bytes(model) > 0);
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut seen = output_bytes(&lite.model);
        let mut quiet_since = Instant::now();
        while quiet_since.elapsed() < Duration::from_millis(500) {
            assert!(Instant::now() < deadline, "the shell never went quiet");
            lite.render();
            std::thread::sleep(Duration::from_millis(10));
            let now = output_bytes(&lite.model);
            if now != seen {
                seen = now;
                quiet_since = Instant::now();
            }
        }
        let folder = root.file_name().unwrap().to_string_lossy().into_owned();
        // Grok first so its label is observable, then Claude Code, then
        // OpenCode; or Claude Code first and Grok second.
        let emit = temp.path().join("emit.bin");
        std::fs::write(&emit, b"").unwrap();
        if claude_first {
            if claude {
                make_claude_present(&mut lite, id, &emit);
            }
            if grok {
                make_grok_open(&mut lite, id, &root);
                // The attachment inventory is read about once a second.
                let until = Instant::now() + Duration::from_millis(2500);
                while Instant::now() < until {
                    lite.render();
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        } else {
            if grok {
                make_grok_open(&mut lite, id, &root);
                lite.render_until_label(id, "Grok Build");
            }
            if claude {
                make_claude_present(&mut lite, id, &emit);
            }
        }
        let socket = opencode.then(|| make_opencode_active(&mut lite, id, &root));
        // Program tabs are labeled with their session title.
        let expected_label = if opencode {
            "Owned session".to_owned()
        } else if claude {
            "Window title".to_owned()
        } else if grok {
            "Grok Build".to_owned()
        } else {
            folder
        };
        let record = presentation(&mut lite, id, &expected_label, &root.to_string_lossy());
        drop(socket);
        record
    }

    fn remote_record(opencode: bool, claude: bool, grok: bool) -> String {
        let mut model =
            AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
        let name = "remote-server";
        let id = remote_tab(&mut model, name);
        let mut lite = Lite::new(model);
        lite.render();
        if grok {
            remote_grok_open(&mut lite, id);
        }
        if claude {
            remote_claude_sessions(&mut lite, id, 1, Some("/project"));
        }
        if opencode {
            remote_opencode_active(&mut lite, id);
        }
        // Program tabs are labeled with their session title; a shell tab
        // with its remote cwd.
        let expected_label = if opencode {
            "Remote"
        } else if claude {
            "Remote session"
        } else if grok {
            "Grok Build"
        } else {
            "project"
        };
        presentation(&mut lite, id, expected_label, "<no host root>")
    }

    /// The expected record of one tab.
    fn expect(
        label: &str,
        mark: &str,
        dots: &[&str],
        accessible: &str,
        tooltip: &[&str],
    ) -> String {
        format!(
            "label={label}\nmark={mark}\ndots={dots:?}\naccessible={accessible}\ntooltip={tooltip:?}\n"
        )
    }

    fn folder() -> String {
        expect(
            "project-alpha",
            "none",
            &[],
            "Tab: project-alpha",
            &["×", "project-alpha", "<root>"],
        )
    }

    fn grok_local() -> String {
        expect(
            "Grok Build",
            "grok",
            &["idle"],
            "Tab: Grok Build — Idle",
            &["×", "Grok Build", "Idle", "<root>"],
        )
    }

    fn claude_local() -> String {
        expect(
            "Window title",
            "claude-code",
            &["busy"],
            "Tab: Claude Code — Window title — Running",
            &["×", "Window title", "Running · Claude Code", "<root>"],
        )
    }

    fn opencode_local() -> String {
        expect(
            "Owned session",
            "opencode",
            &["idle"],
            "Tab: OpenCode — Owned session — Idle",
            &["×", "Owned session", "Idle · OpenCode", "<root>"],
        )
    }

    #[test]
    fn local_tabs_present_the_highest_precedence_integration() {
        if isolated("tab_presentation_characterization::local_tabs_present_the_highest_precedence_integration") {
            return;
        }
        // (OpenCode active, Claude Code present, Grok open): OpenCode, then
        // Claude Code, then Grok Build, else the folder.
        let table: [((bool, bool, bool), String); 8] = [
            ((false, false, false), folder()),
            ((false, false, true), grok_local()),
            ((false, true, false), claude_local()),
            ((false, true, true), claude_local()),
            ((true, false, false), opencode_local()),
            ((true, false, true), opencode_local()),
            ((true, true, false), opencode_local()),
            ((true, true, true), opencode_local()),
        ];
        for ((opencode, claude, grok), expected) in table {
            if claude && !cfg!(target_os = "linux") {
                // Claude Code is made present through a foreground `tail`,
                // which only Linux relays unbuffered (as for the Claude Code
                // fixture of `ui_model.rs`).
                continue;
            }
            assert_eq!(
                local_record(opencode, claude, grok, false),
                expected,
                "opencode={opencode} claude={claude} grok={grok}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn claude_code_wins_over_grok_whichever_arrives_first() {
        if isolated(
            "tab_presentation_characterization::claude_code_wins_over_grok_whichever_arrives_first",
        ) {
            return;
        }
        assert_eq!(local_record(false, true, true, false), claude_local());
        assert_eq!(local_record(false, true, true, true), claude_local());
    }

    #[test]
    fn remote_tabs_present_opencode_then_grok_else_the_server_name() {
        if isolated("tab_presentation_characterization::remote_tabs_present_opencode_then_grok_else_the_server_name") {
            return;
        }
        // SSH-11/AIA-05: a deliberate contract change, not a reorganization
        // step. The remote order equals the local order: OpenCode, then
        // Claude Code, then Grok Build, else the server name.
        // Every SSH tab names its host first (7.10).
        let server = expect(
            "project",
            "none",
            &[],
            "Tab: project on SSH host remote-server",
            &[
                "×",
                "project",
                "/project",
                "SSH: remote-server (remote-server)",
            ],
        );
        let grok = expect(
            "Grok Build",
            "grok",
            &["busy"],
            "Tab: Grok Build on SSH host remote-server — Running",
            &[
                "×",
                "Grok Build",
                "Running",
                "/project",
                "SSH: remote-server (remote-server)",
            ],
        );
        let opencode = expect(
            "Remote",
            "opencode",
            &["busy"],
            "Tab: OpenCode — Remote on SSH host remote-server — Running",
            &[
                "×",
                "Remote",
                "Running · OpenCode",
                "/project",
                "SSH: remote-server (remote-server)",
            ],
        );
        let claude = expect(
            "Remote session",
            "claude-code",
            &["busy"],
            "Tab: Claude Code — Remote session on SSH host remote-server — Running",
            &[
                "×",
                "Remote session",
                "Running · Claude Code",
                "/project",
                "SSH: remote-server (remote-server)",
            ],
        );
        // (OpenCode active, Claude Code present, Grok open).
        let table: [((bool, bool, bool), &String); 8] = [
            ((false, false, false), &server),
            ((false, false, true), &grok),
            ((false, true, false), &claude),
            ((false, true, true), &claude),
            ((true, false, false), &opencode),
            ((true, false, true), &opencode),
            ((true, true, false), &opencode),
            ((true, true, true), &opencode),
        ];
        for ((opencode_active, claude_present, grok_open), expected) in table {
            assert_eq!(
                &remote_record(opencode_active, claude_present, grok_open),
                expected,
                "remote opencode={opencode_active} claude={claude_present} grok={grok_open}"
            );
        }
    }

    /// AIA-05 `Remote order equals local order`: with remote OpenCode, Claude
    /// Code and Grok each holding a usable remote directory, releasing them
    /// one at a time always leaves the root and the presentation with the
    /// highest-ranked remaining holder, then the shell fallback and the
    /// server name.
    #[test]
    fn remote_release_order_matches_the_local_order() {
        use made_app::remote_workspace::{IntegrationState, RootSource};

        if isolated(
            "tab_presentation_characterization::remote_release_order_matches_the_local_order",
        ) {
            return;
        }
        #[derive(Clone, Copy, Debug)]
        enum Holder {
            OpenCode,
            Claude,
            Grok,
        }
        let label = |holder: Option<Holder>| match holder {
            Some(Holder::OpenCode) => "Remote",
            Some(Holder::Claude) => "Remote session",
            Some(Holder::Grok) => "Grok Build",
            None => "project",
        };
        let source = |holder: Option<Holder>| match holder {
            Some(Holder::OpenCode) => RootSource::Session,
            Some(Holder::Claude) => RootSource::Claude,
            Some(Holder::Grok) => RootSource::Grok,
            None => RootSource::Launch,
        };
        for order in [
            [Holder::OpenCode, Holder::Claude, Holder::Grok],
            [Holder::OpenCode, Holder::Grok, Holder::Claude],
        ] {
            let mut model =
                AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
            let id = remote_tab(&mut model, "remote-server");
            let mut lite = Lite::new(model);
            lite.render();
            remote_grok_open(&mut lite, id);
            remote_claude_sessions(&mut lite, id, 1, Some("/project/claude"));
            remote_opencode_active(&mut lite, id);
            let mut held = vec![Holder::OpenCode, Holder::Claude, Holder::Grok];
            let check = |lite: &mut Lite, held: &[Holder]| {
                let top = held.first().copied();
                lite.render_until_label(id, label(top));
                let workbench = lite.model.workspace(id).unwrap();
                let projection = workbench.remote_workspace().unwrap().projection();
                assert_eq!(
                    projection.source,
                    source(top),
                    "order {order:?}, held {held:?}"
                );
            };
            check(&mut lite, &held);
            for release in order {
                let workbench = lite.model.workspace_mut(id).unwrap();
                let remote = workbench.remote_workspace_mut().unwrap();
                let identity = remote.identity().clone();
                match release {
                    Holder::OpenCode => remote
                        .integration_changed(&identity, IntegrationState::Unavailable)
                        .unwrap(),
                    Holder::Claude => remote_claude_sessions(&mut lite, id, 2, None),
                    Holder::Grok => remote
                        .accept_grok_push(WireEnvelope::new(
                            identity,
                            1,
                            Operation::GrokSnapshot {
                                snapshot: GrokSessionSnapshot {
                                    revision: 2,
                                    running: false,
                                    hooks_ready: false,
                                    sessions: Vec::new(),
                                },
                            },
                        ))
                        .unwrap(),
                }
                held.retain(|holder| {
                    !matches!(
                        (holder, release),
                        (Holder::OpenCode, Holder::OpenCode)
                            | (Holder::Claude, Holder::Claude)
                            | (Holder::Grok, Holder::Grok)
                    )
                });
                check(&mut lite, &held);
            }
        }
    }
}

/// Window-side IME state as egui-winit 0.37 drives it: `State` toggles
/// `set_ime_allowed` only when `platform_output.ime.is_some()` changes, and a
/// direct `ViewportCommand::IMEAllowed` sets the window regardless. winit on
/// macOS composes dead keys (´ + a) only while the window allows IME.
#[derive(Default)]
struct WindowIme {
    integration_allows: bool,
    window_allows: bool,
    ime_commands: usize,
    purpose: Option<egui::IMEPurpose>,
}

impl WindowIme {
    fn apply(&mut self, output: &egui::FullOutput) {
        let wants = output.platform_output.ime.is_some();
        self.purpose = output.platform_output.ime.as_ref().map(|ime| ime.purpose);
        if self.integration_allows != wants {
            self.integration_allows = wants;
            self.window_allows = wants;
        }
        if let Some(viewport) = output.viewport_output.get(&egui::ViewportId::ROOT) {
            for command in &viewport.commands {
                match command {
                    egui::ViewportCommand::IMEAllowed(allowed) => {
                        self.window_allows = *allowed;
                        self.ime_commands += 1;
                    }
                    egui::ViewportCommand::IMEPurpose(_) => self.ime_commands += 1,
                    _ => {}
                }
            }
        }
    }
}

fn ime_frame(
    model: &mut AppModel,
    ctx: &egui::Context,
    window: &mut WindowIme,
    window_focused: bool,
    events: Vec<egui::Event>,
) {
    let mut raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 800.0),
        )),
        events,
        ..Default::default()
    };
    raw.viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .focused = Some(window_focused);
    let mut output = ctx.run_ui(raw, |ui| {
        model.logic(ui.ctx());
        model.ui(ui);
    });
    output.textures_delta.clear();
    window.apply(&output);
}

/// Hover, press and release the primary button at `pos`, one frame each.
fn ime_click(model: &mut AppModel, ctx: &egui::Context, window: &mut WindowIme, pos: egui::Pos2) {
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::default(),
    };
    ime_frame(
        model,
        ctx,
        window,
        true,
        vec![egui::Event::PointerMoved(pos)],
    );
    ime_frame(model, ctx, window, true, vec![button(true)]);
    ime_frame(model, ctx, window, true, vec![button(false)]);
}

#[test]
fn clicking_another_workspace_tab_keeps_terminal_ime_allowed() {
    if isolated("clicking_another_workspace_tab_keeps_terminal_ime_allowed") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    let mut ids = Vec::new();
    for name in ["a", "b"] {
        let path = root.join(name);
        std::fs::create_dir(&path).unwrap();
        open(&mut model, &path);
        ids.push(model.active_workspace_id().unwrap());
    }
    let mut window = WindowIme::default();
    for _ in 0..4 {
        ime_frame(&mut model, &ctx, &mut window, true, Vec::new());
    }
    assert!(window.window_allows, "a focused terminal allows IME");

    let pos = ctx
        .read_response(made_app::ui::workspace_tab_id(ids[0]))
        .expect("first workspace tab is painted")
        .rect
        .center();
    ime_click(&mut model, &ctx, &mut window, pos);
    assert_eq!(model.active_workspace_id(), Some(ids[0]));

    for _ in 0..5 {
        ime_frame(&mut model, &ctx, &mut window, true, Vec::new());
    }
    assert!(model.workbench().unwrap().terminal().unwrap().is_focused());
    assert!(
        window.window_allows,
        "dead keys need IME allowed while the switched-to terminal is focused"
    );

    ime_frame(&mut model, &ctx, &mut window, false, Vec::new());
    assert!(!window.window_allows, "window blur disallows IME");
    assert_eq!(
        window.ime_commands, 0,
        "egui-winit owns IME on/off; no viewport command (and its repaint) per frame"
    );
}

#[test]
fn returning_from_an_open_workspace_field_to_the_terminal_keeps_ime_allowed() {
    if isolated("returning_from_an_open_workspace_field_to_the_terminal_keeps_ime_allowed") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let ctx = egui::Context::default();
    open(&mut model, &root);
    let mut window = WindowIme::default();
    for _ in 0..4 {
        ime_frame(&mut model, &ctx, &mut window, true, Vec::new());
    }
    assert!(window.window_allows, "a focused terminal allows IME");

    // The Open workspace screen's address bar and host form fields are text
    // fields: each allows IME while focused, without the terminal purpose.
    model.begin_new_workspace();
    for _ in 0..2 {
        ime_frame(&mut model, &ctx, &mut window, true, Vec::new());
    }
    model.screen_add_host();
    for _ in 0..2 {
        ime_frame(&mut model, &ctx, &mut window, true, Vec::new());
    }
    for field in [
        made_app::ui::picker_path_id(),
        made_app::ui::host_form_field_id(made_app::ssh_servers::HostField::Name),
    ] {
        let pos = ctx
            .read_response(field)
            .unwrap_or_else(|| panic!("{field:?} is painted"))
            .rect
            .center();
        ime_click(&mut model, &ctx, &mut window, pos);
        for _ in 0..2 {
            ime_frame(&mut model, &ctx, &mut window, true, Vec::new());
        }
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(field));
        assert!(
            window.window_allows,
            "the focused field {field:?} allows IME"
        );
        assert_ne!(window.purpose, Some(egui::IMEPurpose::Terminal));
    }

    // Back to the running workspace: the terminal composes dead keys again.
    assert!(model.cancel_picker());
    for _ in 0..5 {
        ime_frame(&mut model, &ctx, &mut window, true, Vec::new());
    }
    assert!(model.workbench().unwrap().terminal().unwrap().is_focused());
    assert_eq!(window.purpose, Some(egui::IMEPurpose::Terminal));
    assert!(
        window.window_allows,
        "dead keys need IME allowed once the terminal has focus again"
    );
    assert_eq!(window.ime_commands, 0);
}

/// SSH-01 `Failed probe or vanished executable`, second half: OpenCode was
/// detected on the server, then disappeared before an Open workspace launch.
/// The new tab's own launch probe finds it gone and reports a scoped error;
/// nothing runs locally, no other program or server is substituted, and the
/// running tab is untouched.
#[cfg(unix)]
#[test]
fn a_remote_tui_that_vanished_before_launch_fails_scoped_and_starts_nothing_locally() {
    if isolated_with_askpass(
        "a_remote_tui_that_vanished_before_launch_fails_scoped_and_starts_nothing_locally",
    ) {
        return;
    }
    use made_app::ssh_servers::ServerMetadata;
    use made_remote::protocol::{Capabilities, RemotePath, RemoteTarget};
    use std::os::unix::fs::PermissionsExt;

    // The server's OpenSSH answers every probe: OpenCode is no longer on its
    // PATH. It ends before its answer is read, as it can on a busy host.
    let bin = PathBuf::from(std::env::var_os("HOME").unwrap()).join("bin");
    let ssh = bin.join("ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\nif [ \"$1\" = -V ]; then echo 'OpenSSH_9.6p1, LibreSSL 3.3.6' >&2; exit 0; fi\ncat >/dev/null &\n(sleep 0.3; printf 'MADE-PROBE-1\\nLinux\\nx86_64\\n\\n\\n\\n') 2>/dev/null &\n",
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let server = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "lab".into(),
            host: "lab.invalid".into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .unwrap();
    let other = model
        .add_ssh_metadata(ServerMetadata {
            display_name: "other".into(),
            host: "other.invalid".into(),
            user: None,
            port: None,
            key_file: None,
            initial_directory: None,
        })
        .unwrap();
    // Detected earlier: the launch bar offered OpenCode on this server.
    let detected = Capabilities {
        opencode: true,
        ..Capabilities::new(RemoteTarget::LinuxX64, "probe")
    };
    model.hold_ssh_probe_result(server, Ok(detected)).unwrap();
    open(&mut model, &root);
    let local = model.active_workspace_id().unwrap();

    // The screen is open over the running tab, then OpenCode SSH is launched.
    model.begin_new_workspace();
    let target = TerminalTarget::RemoteOpenCode { authority: server };
    model
        .begin_remote_workspace_in(target, RemotePath::new(b"/srv".to_vec()).unwrap())
        .expect("the launch starts on that server");
    let remote = model.active_workspace_id().unwrap();
    assert_ne!(remote, local);

    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    let detail = "OpenCode was not detected on this server. Nothing ran locally.";
    while model.workspace(remote).unwrap().remote_detail() != Some(detail) {
        assert!(
            Instant::now() < deadline,
            "no scoped failure: {:?}",
            model.workspace(remote).unwrap().remote_detail()
        );
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(20));
    }
    let workbench = model.workspace(remote).unwrap();
    assert_eq!(
        workbench.terminal_target(),
        target,
        "no program substituted"
    );
    assert_eq!(
        workbench.remote_authority(),
        Some(server),
        "no server substituted"
    );
    assert_ne!(workbench.remote_authority(), Some(other));
    assert!(
        model
            .workspace(local)
            .and_then(made_app::Workbench::terminal)
            .is_some_and(made_app::TerminalPane::is_running),
        "the other tab keeps running"
    );
    assert_eq!(model.workspace_count(), 2);
    model.shutdown();
}

/// A shell tab is named after its shell's current directory and follows `cd`;
/// `/` is named `/`. The tooltip keeps the full path.
#[test]
fn a_shell_tab_label_follows_cd() {
    if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
        return;
    }
    if isolated("a_shell_tab_label_follows_cd") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("first-folder");
    let target = root.join("projeto café");
    std::fs::create_dir_all(&target).unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    open(&mut model, &root);
    let id = model.workspace_ids().next().unwrap();
    let ctx = egui::Context::default();
    let label = |model: &AppModel| {
        made_app::ui::workspace_tab_summaries(model)
            .into_iter()
            .find(|tab| tab.id == id)
            .map(|tab| (tab.label, tab.tooltip))
            .unwrap()
    };
    assert_eq!(label(&model).0, "first-folder");
    let wait = |model: &mut AppModel, expected: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && label(model).0 != expected {
            model.logic(&ctx);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline
        && !model
            .workspace(id)
            .and_then(|workspace| workspace.terminal())
            .is_some_and(|terminal| terminal.output_bytes() > 0)
    {
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(10));
    }
    type_command(
        model.workspace_mut(id).unwrap(),
        &format!("cd '{}'", target.display()),
    );
    wait(&mut model, "projeto café");
    let (name, tooltip) = label(&model);
    assert_eq!(name, "projeto café");
    assert_eq!(tooltip, format!("projeto café\n{}", target.display()));
    type_command(model.workspace_mut(id).unwrap(), "cd /");
    wait(&mut model, "/");
    assert_eq!(label(&model).0, "/");
}

/// CV-15, `Closing a terminal that runs a command`.
#[cfg(unix)]
#[test]
fn a_closed_terminal_goes_on_while_it_runs_a_command_and_comes_back() {
    if isolated("a_closed_terminal_goes_on_while_it_runs_a_command_and_comes_back") {
        return;
    }
    let ctx = egui::Context::default();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let folder = home.join("project");
    std::fs::create_dir(&folder).unwrap();
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    let open = |model: &mut AppModel| {
        model.open_plan(LaunchPlan::open(&folder, WorkspaceSource::Picker).unwrap());
        model.ensure_workbench();
        model.active_workspace_id().unwrap()
    };
    let until = |model: &mut AppModel, done: &dyn Fn(&AppModel) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(model) {
            assert!(Instant::now() < deadline, "it did not happen");
            model.logic(&ctx);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    // Whether the process that the command noted is there.
    let lives = |name: &str| {
        let pid = std::fs::read_to_string(home.join(name)).unwrap();
        std::process::Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    let run = |model: &mut AppModel, id, name: &str| {
        let note = home.join(name);
        let command = format!("sh -c 'echo $$ > {}; exec sleep 100'", note.display());
        type_command(model.workspace_mut(id).unwrap(), &command);
        until(model, &|model| {
            let noted = std::fs::read_to_string(&note).is_ok_and(|text| text.ends_with('\n'));
            noted && model.workspace(id).unwrap().works()
        });
    };
    let list = |model: &mut AppModel| {
        model.hold_local_sessions(made_remote::sessions::SessionList {
            now_ms: 1,
            home: None,
            records: Vec::new(),
            truncated: false,
            failures: Vec::new(),
        });
        model.hold_active_sessions(made_remote::sessions::ActiveList {
            now_ms: 1,
            sessions: Vec::new(),
            failures: Vec::new(),
        });
        model.begin_new_workspace();
        until(model, &|model| {
            model
                .screen_sessions()
                .is_some_and(|sessions| sessions.len() == 1)
        });
    };

    let id = open(&mut model);
    run(&mut model, id, "first");
    assert!(model.close_workspace(id));
    model.logic(&ctx);
    assert!(model.tab_slots().is_empty());
    assert!(lives("first"), "the command goes on");

    list(&mut model);
    let row = model.screen_sessions().unwrap().row(0).unwrap().clone();
    assert_eq!((row.title.as_str(), row.label()), ("project", "Terminal"));
    assert_eq!(
        row.status_text().as_deref(),
        Some("In background · Running")
    );
    model.screen_open_session(0);
    assert_eq!(model.active_workspace_id(), Some(id));
    assert_eq!(model.tab_slots().len(), 1);
    assert!(lives("first"), "the same command");

    // What it shows stays there after the command.
    assert!(model.close_workspace(id));
    let killed = std::process::Command::new("/bin/kill")
        .arg(std::fs::read_to_string(home.join("first")).unwrap().trim())
        .status();
    assert!(killed.unwrap().success());
    until(&mut model, &|model| !model.workspace(id).unwrap().works());
    let rests = Instant::now();
    while rests.elapsed() < Duration::from_secs(6) {
        model.logic(&ctx);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(model.workspace_count(), 1, "it can still be read");
    list(&mut model);
    let row = model.screen_sessions().unwrap().row(0).unwrap();
    assert_eq!(row.status_text().as_deref(), Some("In background · Idle"));
    model.screen_open_session(0);

    // One at rest ends with its tab, and the trash ends one that works.
    assert!(model.close_workspace(id));
    assert_eq!(model.workspace_count(), 0);
    let id = open(&mut model);
    run(&mut model, id, "second");
    assert!(model.close_workspace(id));
    list(&mut model);
    assert!(model.screen_ask_delete_session(0));
    model.screen_answer_delete_session(true);
    assert_eq!(model.workspace_count(), 0);
    assert_eq!(model.screen_sessions().unwrap().len(), 0, "at once");
    until(&mut model, &|_| !lives("second"));

    // Quitting ends it too.
    let id = open(&mut model);
    run(&mut model, id, "third");
    assert!(model.close_workspace(id));
    model.shutdown();
    until(&mut model, &|_| !lives("third"));
}

/// CV-15: an agent that the user started in a plain terminal goes on while it
/// works, and ends with the terminal at rest.
#[cfg(unix)]
#[test]
fn an_agent_in_a_closed_terminal_goes_on_while_it_works() {
    if isolated("an_agent_in_a_closed_terminal_goes_on_while_it_works") {
        return;
    }
    support::stage_shipped_claude_plugin();
    let ctx = egui::Context::default();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let mut model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), AppOptions::new());
    for works in [true, false] {
        model.open_plan(LaunchPlan::open(&home, WorkspaceSource::Picker).unwrap());
        model.ensure_workbench();
        let id = model.active_workspace_id().unwrap();
        let until = |model: &mut AppModel, done: &dyn Fn(&AppModel) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !done(model) {
                assert!(Instant::now() < deadline, "it did not happen");
                model.logic(&ctx);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        // Stands for the agent, which its records name.
        let note = home.join(format!("agent-{works}"));
        let command = format!("sh -c 'echo $$ > {}; exec sleep 100'", note.display());
        type_command(model.workspace_mut(id).unwrap(), &command);
        let noted = || std::fs::read_to_string(&note).unwrap_or_default();
        until(&mut model, &|model| {
            noted().ends_with('\n') && model.workspace(id).unwrap().works()
        });
        let agent: u32 = noted().trim().parse().unwrap();
        let terminal = model.workspace(id).unwrap().terminal().unwrap();
        let pid = terminal.pid().unwrap();
        let env = &terminal.options().env;
        let spool = env.iter().find(|(key, _)| key == "MADE_CLAUDE_SPOOL");
        let spool = PathBuf::from(spool.expect("spool binding").1.clone());
        let report = |event: &str, status: &str| {
            use std::io::Write;
            let mut spool = std::fs::OpenOptions::new()
                .append(true)
                .open(&spool)
                .unwrap();
            let record = json!({
                "sessionId": "s1", "cwd": home, "event": event, "status": status,
                "title": "", "pids": [4000000, agent, pid],
            });
            writeln!(spool, "{record}").unwrap();
        };
        report("SessionStart", "idle");
        until(&mut model, &|model| !model.workspace(id).unwrap().works());
        if works {
            report("UserPromptSubmit", "working");
            until(&mut model, &|model| model.workspace(id).unwrap().works());
        }
        assert!(model.close_workspace(id));
        assert!(model.tab_slots().is_empty());
        assert_eq!(model.workspace_count(), usize::from(works));
        if works {
            report("Stop", "idle");
            until(&mut model, &|model| model.workspace_count() == 0);
        }
    }
}
