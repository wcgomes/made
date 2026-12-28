//! Launch tests: explicit workspace argument, terminal cwd, and explorer root.

mod isolated_home;

use isolated_home::isolated;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use made_app::integrations::claude_code;
use made_app::integrations::claude_code::launch::claude_launch_env;
use made_app::integrations::{CLAUDE_CODE, GROK, OPENCODE};
use made_app::workspace::{
    LaunchPlan, Surfaces, WorkspaceLaunch, WorkspaceSelection, WorkspaceSource,
};
use made_explorer::root_switch::RootGeneration;
use made_explorer::tree::{EntryKind, TreeModel};
use made_platform::{
    host_platform, resolve_user_home, validate_user_home, Platform, PlatformFamily,
};
use made_terminal::{PtyEvent, PtyOptions, PtyProcess};

/// Drain shell output while answering the console host's cursor-position
/// query. Returns `(saw_query, terminal_ended)`.
fn drain_console(pty: &mut PtyProcess, carry: &mut Vec<u8>) -> (bool, bool) {
    let mut saw_query = false;
    while let Some(event) = pty.poll() {
        match event {
            PtyEvent::Data(bytes) => {
                let mut scan = Vec::with_capacity(carry.len() + bytes.len());
                scan.extend_from_slice(carry);
                scan.extend_from_slice(&bytes);
                let requests = scan
                    .windows(4)
                    .filter(|window| *window == b"\x1b[6n")
                    .count();
                for _ in 0..requests {
                    let _ = pty.write(b"\x1b[1;1R");
                }
                saw_query |= requests > 0;
                *carry = scan[scan.len().saturating_sub(3)..].to_vec();
            }
            PtyEvent::Exited(_)
            | PtyEvent::Eof
            | PtyEvent::ReadError(_)
            | PtyEvent::MonitorError(_) => return (saw_query, true),
        }
    }
    (saw_query, false)
}

/// Answer the startup ConPTY query before writing a command. Best effort; a
/// console host that never asks simply proceeds after the deadline.
#[cfg(windows)]
fn settle_console(pty: &mut PtyProcess) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut carry = Vec::new();
    loop {
        let (saw_query, ended) = drain_console(pty, &mut carry);
        if saw_query || ended || Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(not(windows))]
fn settle_console(_pty: &mut PtyProcess) {}

fn fixture(temp: &tempfile::TempDir) -> PathBuf {
    let root = temp.path().join("workspace");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("src").join("main.rs"), "fn main() {}").unwrap();
    fs::write(root.join("README.md"), "# fixture\n").unwrap();
    root
}

#[test]
fn explicit_workspace_argument_produces_one_launch_plan() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture(&temp);
    let canonical = fs::canonicalize(&root).unwrap();

    let selection = WorkspaceSelection::from_arg(Some(OsStr::new(&root)));
    assert_eq!(selection.requested_path(), Some(root.as_path()));

    let launch = WorkspaceLaunch::from_selection(selection);
    assert_eq!(launch.surfaces(), Surfaces::full());
    assert!(launch.error().is_none());

    let plan = launch.plan().expect("valid workspace launches");
    assert_eq!(plan.workspace.path(), canonical.as_path());
    assert_eq!(plan.workspace.source(), WorkspaceSource::LaunchArgument);
    assert_eq!(plan.explorer_root, canonical);
    assert_eq!(plan.terminal_cwd(), canonical.as_path());
    assert_eq!(launch.terminal_cwd(), Some(canonical.as_path()));
    assert_eq!(launch.explorer_root(), Some(canonical.as_path()));
}

#[test]
fn explorer_tree_root_matches_the_launch_plan() {
    let temp = tempfile::tempdir().unwrap();
    let root = fixture(&temp);
    let canonical = fs::canonicalize(&root).unwrap();
    let plan = LaunchPlan::open(&root, WorkspaceSource::LaunchArgument).unwrap();

    let mut tree = TreeModel::new(&plan.explorer_root, RootGeneration::INITIAL).expect("tree root");
    assert_eq!(tree.root(), canonical.as_path());
    tree.expand_root().unwrap();

    let names: Vec<&str> = tree
        .children(tree.root())
        .unwrap()
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, vec!["docs", "src", "README.md"]);
    let src = tree
        .children(tree.root())
        .unwrap()
        .iter()
        .find(|entry| entry.name == "src")
        .unwrap();
    assert_eq!(src.kind, EntryKind::Directory);
}

#[test]
fn terminal_shell_starts_in_the_workspace_folder() {
    if isolated("terminal_shell_starts_in_the_workspace_folder") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = fixture(&temp);
    let canonical = fs::canonicalize(&root).unwrap();
    let plan = LaunchPlan::open(&root, WorkspaceSource::LaunchArgument).unwrap();

    let platform = host_platform();
    let mut pty = PtyProcess::spawn(
        &platform,
        PtyOptions::new(plan.terminal_cwd())
            .with_channel_capacity(64)
            .with_size(made_platform::PtySize { rows: 24, cols: 80 }),
    )
    .expect("spawn workspace shell");

    let marker = temp.path().join("cwd-marker.txt");
    let command = match platform.family() {
        PlatformFamily::Linux | PlatformFamily::MacOs => {
            format!("pwd > {}\n", quote_posix(&marker))
        }
        PlatformFamily::Windows => format!("cd > \"{}\"\r\n", marker.display()),
    };
    settle_console(&mut pty);
    pty.write(command.as_bytes()).expect("write cwd probe");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut carry = Vec::new();
    while Instant::now() < deadline && !marker.is_file() {
        let _ = drain_console(&mut pty, &mut carry);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(marker.is_file(), "shell did not run the cwd probe");

    let reported = fs::read_to_string(&marker).unwrap();
    let reported = reported.trim();
    let reported = Path::new(reported);
    let reported = fs::canonicalize(reported).unwrap_or_else(|_| reported.to_path_buf());
    assert_eq!(
        reported, canonical,
        "shell did not start in the workspace folder"
    );

    let _ = pty.terminate();
}

#[test]
fn no_workspace_opens_the_platform_home_as_the_default_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let home = fixture(&temp);
    let canonical = fs::canonicalize(&home).unwrap();
    let launch = WorkspaceLaunch::from_selection_with_home(
        WorkspaceSelection::None,
        validate_user_home(&home),
    );

    assert_eq!(launch.surfaces(), Surfaces::full());
    assert_eq!(launch.source(), WorkspaceSource::DefaultHome);
    assert!(launch.error().is_none());
    let plan = launch.plan().expect("home workspace launches");
    assert_eq!(plan.workspace.source(), WorkspaceSource::DefaultHome);
    assert_eq!(plan.explorer_root, canonical);
    assert_eq!(plan.terminal_cwd(), canonical.as_path());
    assert_eq!(launch.explorer_root(), Some(canonical.as_path()));
    assert_eq!(launch.terminal_cwd(), Some(canonical.as_path()));
    assert!(launch.picker().is_none());
}

#[test]
fn an_explicit_workspace_overrides_the_default_home() {
    let temp = tempfile::tempdir().unwrap();
    let home = fixture(&temp);
    let explicit = temp.path().join("explicit");
    fs::create_dir(&explicit).unwrap();
    let canonical = fs::canonicalize(&explicit).unwrap();

    let launch = WorkspaceLaunch::from_selection_with_home(
        WorkspaceSelection::Explicit(explicit.clone()),
        validate_user_home(&home),
    );
    assert_eq!(launch.surfaces(), Surfaces::full());
    assert_eq!(launch.source(), WorkspaceSource::LaunchArgument);
    let plan = launch.plan().expect("explicit workspace launches");
    assert_eq!(plan.workspace.path(), canonical.as_path());
    assert_eq!(plan.workspace.source(), WorkspaceSource::LaunchArgument);
}

#[test]
fn picker_selection_shows_only_the_picker_until_confirmed() {
    if isolated("picker_selection_shows_only_the_picker_until_confirmed") {
        return;
    }
    let mut launch = WorkspaceLaunch::from_selection(WorkspaceSelection::Picker);
    assert_eq!(launch.surfaces(), Surfaces::Picker);
    assert_eq!(launch.source(), WorkspaceSource::Picker);
    assert!(launch.surfaces().has_picker());
    assert!(!launch.surfaces().has_terminal());
    assert!(!launch.surfaces().has_explorer());
    assert!(launch.plan().is_none());
    assert!(launch.terminal_cwd().is_none());
    assert!(launch.explorer_root().is_none());
    assert!(launch.picker().is_some());

    launch.confirm_picker().expect("confirm current folder");
    assert!(launch.surfaces().has_terminal());
    assert!(launch.surfaces().has_explorer());
    assert_eq!(launch.source(), WorkspaceSource::Picker);
    let plan = launch.plan().expect("confirmed plan");
    assert_eq!(plan.workspace.source(), WorkspaceSource::Picker);
    assert_eq!(plan.explorer_root, plan.terminal_cwd());
}

#[test]
fn a_missing_default_home_falls_back_to_a_usable_terminal_without_a_picker() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing-home");
    let launch = WorkspaceLaunch::from_selection_with_home(
        WorkspaceSelection::None,
        validate_user_home(&missing),
    );

    assert_eq!(launch.surfaces(), Surfaces::terminal_only());
    assert_eq!(launch.source(), WorkspaceSource::DefaultHome);
    assert!(launch.picker().is_none());
    assert!(launch.plan().is_none());
    assert!(launch.terminal_cwd().is_some_and(Path::is_dir));
    assert!(launch.explorer_root().is_none());
    let error = launch.error().expect("missing home error");
    assert_eq!(
        error.kind(),
        made_app::workspace::WorkspaceErrorKind::Missing
    );
    assert!(!error.is_blocking());
    assert!(error.message().contains("missing-home"));
}

#[test]
fn an_unresolvable_home_falls_back_terminal_only() {
    let home = resolve_user_home(PlatformFamily::Linux, None, None);
    let launch = WorkspaceLaunch::from_selection_with_home(WorkspaceSelection::None, home);

    assert_eq!(launch.surfaces(), Surfaces::terminal_only());
    assert_eq!(launch.source(), WorkspaceSource::DefaultHome);
    assert!(launch.picker().is_none());
    assert!(launch.terminal_cwd().is_some_and(Path::is_dir));
    let error = launch.error().expect("unresolved home error");
    assert_eq!(
        error.kind(),
        made_app::workspace::WorkspaceErrorKind::InvalidPath
    );
    let message = error.message();
    assert!(
        message.contains("the workspace path is invalid"),
        "unresolved home should say the workspace path is invalid: {message}"
    );
    assert!(
        message.contains("HOME and USERPROFILE are unset or empty"),
        "unresolved home should name the missing environment: {message}"
    );
}

#[test]
fn a_non_directory_home_falls_back_terminal_only() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("not-a-home");
    fs::write(&file, "content").unwrap();
    let launch = WorkspaceLaunch::from_selection_with_home(
        WorkspaceSelection::None,
        validate_user_home(&file),
    );

    assert_eq!(launch.surfaces(), Surfaces::terminal_only());
    assert_eq!(launch.source(), WorkspaceSource::DefaultHome);
    assert_eq!(
        launch.error().expect("home error").kind(),
        made_app::workspace::WorkspaceErrorKind::NotADirectory
    );
}

#[test]
fn empty_argument_requests_the_default_home() {
    let selection = WorkspaceSelection::from_arg(Some(OsStr::new("")));
    assert_eq!(selection, WorkspaceSelection::None);
    assert_eq!(
        WorkspaceSelection::Picker.requested_path(),
        None,
        "the picker is not a filesystem path"
    );
}

#[test]
fn workspace_source_labels_are_stable_for_diagnostics() {
    assert_eq!(WorkspaceSource::DefaultHome.label(), "default-home");
    assert_eq!(WorkspaceSource::LaunchArgument.label(), "launch-argument");
    assert_eq!(WorkspaceSource::Picker.label(), "picker");
}

// ---- Claude Code launch target and session-only plugin environment ----------

use std::ffi::{OsStr as ClaudeOsStr, OsString};

use made_app::TerminalTarget;

const PLUGIN_DIRS: &str = "CLAUDE_CODE_PLUGIN_DIRS";
const SPOOL: &str = "MADE_CLAUDE_SPOOL";

fn env_of(env: &[(OsString, OsString)], key: &str) -> Option<OsString> {
    env.iter()
        .rev()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.clone())
}

#[cfg(unix)]
#[test]
fn shell_and_direct_claude_code_tabs_get_the_composed_environment() {
    let shipped = Path::new("/opt/made/plugins/claude-code-made");
    let spool = Path::new("/run/user/1/made-1/claude/10-abc/tab.jsonl");
    for target in [TerminalTarget::Shell, TerminalTarget::Tui(CLAUDE_CODE)] {
        let launch = claude_launch_env(
            target,
            Some(shipped),
            Some(ClaudeOsStr::new("/user/one:/user/two")),
            Some(spool),
        );
        assert!(!launch.hooks_unavailable, "{target:?}");
        assert_eq!(
            env_of(&launch.env, PLUGIN_DIRS),
            Some(OsString::from(
                "/user/one:/user/two:/opt/made/plugins/claude-code-made"
            )),
            "user entries keep their order and Made's entry comes last: {target:?}"
        );
        assert_eq!(
            env_of(&launch.env, SPOOL),
            Some(spool.as_os_str().to_owned())
        );
    }
    let bare = claude_launch_env(TerminalTarget::Shell, Some(shipped), None, Some(spool));
    assert_eq!(
        env_of(&bare.env, PLUGIN_DIRS),
        Some(shipped.as_os_str().to_owned())
    );
    let again = claude_launch_env(
        TerminalTarget::Shell,
        Some(shipped),
        Some(shipped.as_os_str()),
        Some(spool),
    );
    assert_eq!(
        env_of(&again.env, PLUGIN_DIRS),
        Some(shipped.as_os_str().to_owned()),
        "Made's entry is never added twice"
    );
}

#[cfg(unix)]
#[test]
fn other_launches_get_no_claude_environment() {
    let shipped = Path::new("/opt/made/plugins/claude-code-made");
    let spool = Path::new("/tmp/claude/10-abc/tab.jsonl");
    let authority = made_remote::protocol::AuthorityId([7; 16]);
    for target in [
        TerminalTarget::Tui(OPENCODE),
        TerminalTarget::Tui(GROK),
        TerminalTarget::RemoteShell { authority },
        TerminalTarget::RemoteOpenCode { authority },
        TerminalTarget::RemoteGrok { authority },
    ] {
        let launch = claude_launch_env(
            target,
            Some(shipped),
            Some(ClaudeOsStr::new("/user/one")),
            Some(spool),
        );
        assert!(
            launch.env.is_empty(),
            "{target:?} must not be given {launch:?}"
        );
        assert!(!launch.hooks_unavailable, "{target:?}");
    }
}

#[cfg(unix)]
#[test]
fn an_unsafe_shipped_path_never_sets_an_empty_plugin_list() {
    let spool = Path::new("/tmp/claude/10-abc/tab.jsonl");
    for target in [TerminalTarget::Shell, TerminalTarget::Tui(CLAUDE_CODE)] {
        for shipped in [
            "/opt/a:b/claude-code-made",
            "/opt/a\"b/claude-code-made",
            "relative/claude-code-made",
        ] {
            let launch = claude_launch_env(target, Some(Path::new(shipped)), None, Some(spool));
            assert!(
                env_of(&launch.env, PLUGIN_DIRS).is_none() && launch.env.is_empty(),
                "{target:?} {shipped}: no empty or partial list, no spool binding: {launch:?}"
            );
            assert!(launch.hooks_unavailable, "{target:?} {shipped}");
        }
    }
}

#[test]
fn a_missing_shipped_plugin_adds_no_entry_and_records_hooks_unavailable() {
    let spool = Path::new("/tmp/claude/10-abc/tab.jsonl");
    for target in [TerminalTarget::Shell, TerminalTarget::Tui(CLAUDE_CODE)] {
        let launch = claude_launch_env(
            target,
            None,
            Some(ClaudeOsStr::new("/user/one")),
            Some(spool),
        );
        assert!(
            launch.env.is_empty(),
            "no entry, no spool binding: {launch:?}"
        );
        assert!(launch.hooks_unavailable);
    }
    let shipped = Path::new("/opt/made/plugins/claude-code-made");
    let unwritable = claude_launch_env(TerminalTarget::Shell, Some(shipped), None, None);
    assert!(unwritable.hooks_unavailable, "no spool means no hooks");
    assert!(env_of(&unwritable.env, SPOOL).is_none());
}

#[cfg(unix)]
fn fake_executable(directory: &Path, name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = directory.join(name);
    fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[cfg(unix)]
#[test]
fn the_claude_code_target_starts_the_detected_absolute_path_with_no_arguments() {
    let root = tempfile::tempdir().unwrap();
    let claude = fake_executable(root.path(), "claude");
    fake_executable(root.path(), "grok");
    let path = std::env::join_paths([root.path()]).unwrap();

    let options = TerminalTarget::Tui(CLAUDE_CODE)
        .pty_options("/tmp", &path)
        .expect("a detected claude resolves");
    assert_eq!(options.shell.as_deref(), Some(claude.as_os_str()));
    assert!(options.args.is_empty(), "Made adds no argument to claude");
    assert!(
        TerminalTarget::Tui(CLAUDE_CODE)
            .pty_options("/tmp", ClaudeOsStr::new(""))
            .is_none(),
        "nothing is spawned when claude is not on PATH"
    );
    let grok = TerminalTarget::Tui(GROK)
        .pty_options("/tmp", &path)
        .unwrap();
    assert!(grok.args.is_empty());
    assert_eq!(
        TerminalTarget::Tui(CLAUDE_CODE).program_label(),
        "Claude Code"
    );
}

/// Re-run `name` in a child process with an isolated home and a fake `claude`,
/// `grok` and `opencode` first on PATH, and with the shipped plugin staged
/// beside the test executable. Returns `true` in the parent.
#[cfg(unix)]
fn isolated_claude_launch(name: &str) -> bool {
    use isolated_home::bounded_child::BoundedOutput as _;

    use std::os::unix::fs::PermissionsExt;
    if std::env::var_os("MADE_CLAUDE_LAUNCH_CHILD").is_some() {
        isolated_home::private_home::require();
        return false;
    }
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    fs::create_dir(&bin).unwrap();
    for program in ["agy", "claude", "codex", "grok", "opencode"] {
        let path = bin.join(program);
        fs::write(
            &path,
            "#!/bin/sh\n[ \"$1\" = agents ] && exit 0\nsleep 30\n",
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let tmp = home.path().join("tmp");
    let runtime = home.path().join("runtime");
    let roaming = home.path().join("AppData").join("Roaming");
    let local = home.path().join("AppData").join("Local");
    for directory in [&tmp, &runtime, &roaming, &local] {
        fs::create_dir_all(directory).unwrap();
    }
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let shipped = made_platform::install_root_from_current_executable(PlatformFamily::current())
        .expect("test executable install root")
        .join("plugins")
        .join("claude-code-made");
    // The plugin counts as present only with its hook binary in place.
    fs::create_dir_all(shipped.join("bin")).unwrap();
    let hook = shipped.join("bin").join("made-claude-status");
    fs::write(&hook, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let paths = std::iter::once(bin).chain(std::env::split_paths(&path));
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    isolated_home::private_home::mark(&mut command, home.path());
    let output = command
        .args(["--exact", name, "--nocapture"])
        .env("MADE_CLAUDE_LAUNCH_CHILD", "1")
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
        .env(PLUGIN_DIRS, "/user/one:/user/two")
        .env(SPOOL, "/inherited/other-tab/claude/1-x/tab.jsonl")
        .env_remove(made_bridge::config::CONFIG_CONTENT_ENV)
        .env_remove(made_platform::SHELL_ENV)
        .bounded_output(None);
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
fn real_workbenches_carry_the_plugin_environment_only_for_shell_and_claude_code() {
    if isolated_claude_launch(
        "real_workbenches_carry_the_plugin_environment_only_for_shell_and_claude_code",
    ) {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    let home = host_platform().home_dir().expect("test home");
    let shipped = made_platform::install_root_from_current_executable(PlatformFamily::current())
        .unwrap()
        .join("plugins")
        .join("claude-code-made");
    let expected = format!("/user/one:/user/two:{}", shipped.display());
    let start =
        |target| made_app::Workbench::start(None, None, home.clone(), target, Instant::now());

    let mut claude = start(TerminalTarget::Tui(CLAUDE_CODE));
    let options = claude.terminal().expect("claude child").options().clone();
    let program = options.shell.clone().expect("explicit program");
    assert!(
        Path::new(&program).is_absolute() && Path::new(&program).ends_with("claude"),
        "{program:?}"
    );
    assert!(options.args.is_empty());
    assert_eq!(
        env_of(&options.env, PLUGIN_DIRS),
        Some(OsString::from(&expected))
    );
    assert!(
        env_of(&options.env, made_bridge::config::CONFIG_CONTENT_ENV).is_none(),
        "OpenCode's plugin environment is not added to the Claude launch"
    );
    let spool = PathBuf::from(env_of(&options.env, SPOOL).expect("per-tab spool binding"));
    assert!(spool.is_absolute() && spool.is_file(), "{spool:?}");
    assert_eq!(
        fs::metadata(&spool).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(spool.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    let mut shell = start(TerminalTarget::Shell);
    let shell_options = shell.terminal().expect("shell").options().clone();
    assert_eq!(
        env_of(&shell_options.env, PLUGIN_DIRS),
        Some(OsString::from(&expected))
    );
    let shell_spool = PathBuf::from(env_of(&shell_options.env, SPOOL).unwrap());
    assert!(
        !shell_spool.starts_with("/inherited"),
        "the tab binds its own spool over an inherited one"
    );
    assert_ne!(shell_spool, spool, "each tab has its own spool");

    for target in [TerminalTarget::Tui(GROK), TerminalTarget::Tui(OPENCODE)] {
        let mut other = start(target);
        let options = other.terminal().expect("child").options().clone();
        assert!(env_of(&options.env, PLUGIN_DIRS).is_none(), "{target:?}");
        assert!(env_of(&options.env, SPOOL).is_none(), "{target:?}");
        assert!(
            options.env_remove.iter().any(|key| key == SPOOL),
            "an inherited spool binding is stripped from {target:?}"
        );
        if target == TerminalTarget::Tui(GROK) {
            assert!(options.args.is_empty());
            assert!(env_of(&options.env, made_bridge::config::CONFIG_CONTENT_ENV).is_none());
        }
        other.shutdown();
    }

    claude.shutdown();
    drop(claude);
    assert!(!spool.exists(), "closing the tab deletes its spool");
    assert!(shell_spool.exists(), "other tabs' spools are unchanged");
    shell.shutdown();
    drop(shell);
    assert!(!shell_spool.exists());
}

#[cfg(unix)]
#[test]
fn spool_records_of_the_tab_move_its_explorer_and_foreign_ones_do_not() {
    if isolated_claude_launch("spool_records_of_the_tab_move_its_explorer_and_foreign_ones_do_not")
    {
        return;
    }
    use std::io::Write;
    use std::time::Instant;

    let workspace = tempfile::tempdir().unwrap();
    let mk = |name: &str| {
        let path = workspace.path().join(name);
        fs::create_dir_all(&path).unwrap();
        path.canonicalize().unwrap()
    };
    let (root, session, foreign, worktree) =
        (mk("root"), mk("session"), mk("foreign"), mk("worktree"));
    let plan = LaunchPlan::open(&root, WorkspaceSource::Picker).unwrap();
    let mut workbench = made_app::Workbench::start(
        Some(plan),
        None,
        root.clone(),
        TerminalTarget::Tui(CLAUDE_CODE),
        Instant::now(),
    );
    let pane_pid = workbench
        .terminal()
        .and_then(made_app::TerminalPane::pid)
        .unwrap();
    let spool = PathBuf::from(
        env_of(&workbench.terminal().unwrap().options().env, SPOOL).expect("spool binding"),
    );
    let ctx = eframe::egui::Context::default();
    let append = |cwd: &Path, event: &str, pids: &[u32]| {
        let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
        let line = format!(
            "{{\"at\":\"t\",\"sessionId\":\"s\",\"cwd\":{},\"event\":\"{event}\",\"notification\":\"\",\"status\":\"idle\",\"title\":\"\",\"pids\":[{}]}}\n",
            serde_json::to_string(&cwd.display().to_string()).unwrap(),
            pids.join(",")
        );
        let mut file = fs::OpenOptions::new().append(true).open(&spool).unwrap();
        file.write_all(line.as_bytes()).unwrap();
    };
    let tick_until = |workbench: &mut made_app::Workbench, expected: &Path| {
        // Longer than a record waits for a listing, which none gives here.
        let deadline = Instant::now() + Duration::from_secs(10);
        while workbench.explorer_root() != Some(expected) && Instant::now() < deadline {
            workbench.tick(&ctx);
            std::thread::sleep(Duration::from_millis(20));
        }
        workbench.explorer_root().map(Path::to_path_buf)
    };

    assert!(
        claude_code::tab(&workbench).unwrap().present(),
        "a direct tab is Claude Code while its child runs"
    );
    // A record whose ancestry never reaches this tab's terminal is not owned.
    append(&foreign, "SessionStart", &[4_000_000, 4_000_001]);
    for _ in 0..30 {
        workbench.tick(&ctx);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(workbench.explorer_root(), Some(root.as_path()));
    assert!(claude_code::tab(&workbench).unwrap().dots().is_empty());

    // The hook shell (already exited) then the terminal child: owned.
    append(&session, "SessionStart", &[4_000_000, pane_pid]);
    assert_eq!(
        tick_until(&mut workbench, &session).as_deref(),
        Some(session.as_path()),
        "an owned record moves the explorer"
    );
    append(&worktree, "CwdChanged", &[4_000_000, pane_pid]);
    assert_eq!(
        tick_until(&mut workbench, &worktree).as_deref(),
        Some(worktree.as_path()),
        "a later record of any event follows"
    );
    append(&root.join("missing"), "Stop", &[4_000_000, pane_pid]);
    for _ in 0..175 {
        workbench.tick(&ctx);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        workbench.explorer_root(),
        Some(worktree.as_path()),
        "a missing directory does not move the explorer"
    );
    workbench.shutdown();
}

fn quote_posix(path: &Path) -> String {
    let text = path.to_string_lossy();
    format!("'{}'", text.replace('\'', "'\\''"))
}

// ---- Open workspace: launch in the effective launch path ---------------------
// (open-workspace-redesign, phase 4)

/// Program, arguments, environment, cwd and explorer root of the active tab,
/// with `dir` written as `<dir>` and the per-tab spool masked, in the shape
/// of the phase 0 app-launch characterization.
#[cfg(unix)]
fn launch_record(model: &made_app::AppModel, dir: &Path) -> String {
    let dir = dir.to_string_lossy().into_owned();
    let mask = |text: &str| text.replace(&dir, "<dir>");
    let workbench = model.workbench().expect("the launch started a tab");
    let options = workbench.terminal().expect("local terminal").options();
    let set: Vec<String> = options
        .env
        .iter()
        .map(|(key, value)| {
            let key = key.to_string_lossy();
            let value = if key == made_bridge::config::CONFIG_CONTENT_ENV {
                "<composed configuration>".to_owned()
            } else if key == made_remote::codex::SPOOL_ENV {
                "<codex spool>".to_owned()
            } else if key == made_terminal::RESUME_TOKEN_ENV {
                "<resume token>".to_owned()
            } else if key == SPOOL {
                "<spool>".to_owned()
            } else {
                mask(&value.to_string_lossy())
            };
            format!("{key}={value}")
        })
        .collect();
    format!(
        "program: {:?}\nargs: {:?}\nset: {set:?}\nremoved: {:?}\ncwd: {}\nexplorer: {}\n",
        options.shell,
        options.args,
        options.env_remove,
        mask(&options.cwd.to_string_lossy()),
        workbench
            .launch_plan()
            .map_or("<none>".to_owned(), |plan| mask(
                &plan.explorer_root.to_string_lossy()
            )),
    )
}

/// A model whose Open workspace screen is up over one running shell tab.
#[cfg(unix)]
fn model_over_a_running_tab(first: &Path) -> (made_app::AppModel, made_app::WorkspaceId) {
    let mut model = made_app::AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        made_app::AppOptions::new(),
    );
    model.open_plan(LaunchPlan::open(first, WorkspaceSource::Picker).unwrap());
    model.ensure_workbench();
    let id = model.active_workspace_id().expect("first tab");
    model.begin_new_workspace();
    (model, id)
}

#[cfg(unix)]
#[test]
fn open_workspace_launches_start_in_the_chosen_folder_and_change_only_the_cwd() {
    if isolated_claude_launch(
        "open_workspace_launches_start_in_the_chosen_folder_and_change_only_the_cwd",
    ) {
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let api = work.path().join("work").join("api");
    fs::create_dir_all(&api).unwrap();
    let api = api.canonicalize().unwrap();
    let home = host_platform().home_dir().unwrap().canonicalize().unwrap();
    let first = work.path().canonicalize().unwrap();

    // Terminal: a first launch at the picker folder versus the screen's
    // Terminal button at `api` beside a running tab.
    let mut reference = made_app::AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        made_app::AppOptions::new(),
    );
    let picker_dir = reference
        .launch()
        .picker()
        .unwrap()
        .current_dir()
        .to_path_buf();
    reference.begin_terminal_workspace_in(&picker_dir).unwrap();
    reference.ensure_workbench();
    let expected = launch_record(&reference, &picker_dir);
    reference.shutdown();

    let (mut model, first_id) = model_over_a_running_tab(&first);
    model.begin_terminal_workspace_in(&api).unwrap();
    model.ensure_workbench();
    let launched = model.active_workspace_id().unwrap();
    assert_ne!(launched, first_id);
    assert_eq!(launch_record(&model, &api), expected, "terminal");
    let workbench = model.workbench().unwrap();
    assert_eq!(workbench.terminal().unwrap().options().cwd, api);
    assert_eq!(workbench.launch_plan().unwrap().explorer_root, api);
    assert!(
        model
            .workspace(first_id)
            .and_then(made_app::Workbench::terminal)
            .is_some_and(|terminal| terminal.is_running()),
        "the current tab keeps running"
    );
    model.shutdown();

    // Each TUI: a first launch in the home folder versus the screen's button
    // at `api` beside a running tab.
    for tui in [OPENCODE, GROK, CLAUDE_CODE] {
        let mut reference = made_app::AppModel::from_launch(
            WorkspaceLaunch::waiting_for_picker(),
            made_app::AppOptions::new(),
        );
        reference.begin_tui_workspace_in(tui, &home).unwrap();
        reference.ensure_workbench();
        let expected = launch_record(&reference, &home);
        reference.shutdown();

        let (mut model, first_id) = model_over_a_running_tab(&first);
        model.begin_tui_workspace_in(tui, &api).unwrap();
        model.ensure_workbench();
        let label = tui.descriptor().label;
        assert_ne!(model.active_workspace_id(), Some(first_id), "{label}");
        assert_eq!(model.workspace_count(), 2, "{label}");
        assert_eq!(launch_record(&model, &api), expected, "{label}");
        let options = model.workbench().unwrap().terminal().unwrap().options();
        assert_eq!(options.cwd, api, "{label}");
        let program = PathBuf::from(options.shell.clone().expect("absolute program"));
        assert!(program.is_absolute(), "{label}: {program:?}");
        assert!(
            model
                .workspace(first_id)
                .and_then(made_app::Workbench::terminal)
                .is_some_and(|terminal| terminal.is_running()),
            "{label}: the current tab keeps running"
        );
        model.shutdown();
    }
}

/// The Open workspace screen over one running tab, listing one stored session
/// per program, all in `folder`. No session store is read.
#[cfg(unix)]
fn model_listing_sessions(first: &Path, folder: &Path) -> made_app::AppModel {
    use made_remote::sessions::{DirectoryState, SessionList, SessionProgram, SessionRecord};
    let mut model = made_app::AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        made_app::AppOptions::new().with_compatible_tuis(made_app::integrations::PRODUCT.to_vec()),
    );
    model.open_plan(LaunchPlan::open(first, WorkspaceSource::Picker).unwrap());
    model.ensure_workbench();
    let records = [
        SessionProgram::Antigravity,
        SessionProgram::Claude,
        SessionProgram::Codex,
        SessionProgram::Grok,
        SessionProgram::OpenCode,
    ]
    .into_iter()
    .enumerate()
    .map(|(age, program)| SessionRecord {
        program,
        id: format!("session-{age}"),
        title: Some(format!("Title {age}")),
        directory: folder.to_str().unwrap().to_owned(),
        directory_state: DirectoryState::Ready,
        branch: None,
        created_ms: None,
        updated_ms: 1_000_000 - age as i64,
    })
    .collect();
    model.hold_local_sessions(SessionList {
        now_ms: 1_000_000,
        home: None,
        records,
        truncated: false,
        failures: Vec::new(),
    });
    show_screen(&mut model);
    model
}

/// Open the Open workspace screen and let it settle for a frame.
#[cfg(unix)]
fn show_screen(model: &mut made_app::AppModel) {
    model.begin_new_workspace();
    screen_frame(model);
    assert_eq!(model.screen_sessions().unwrap().len(), 5);
}

#[cfg(unix)]
fn screen_frame(model: &mut made_app::AppModel) {
    let ctx = eframe::egui::Context::default();
    let mut output = ctx.run_ui(eframe::egui::RawInput::default(), |ui| model.ui(ui));
    output.textures_delta.clear();
}

#[cfg(unix)]
#[test]
fn a_listed_session_resumes_with_its_program_in_its_own_folder() {
    if isolated_claude_launch("a_listed_session_resumes_with_its_program_in_its_own_folder") {
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let first = work.path().canonicalize().unwrap();
    let api = first.join("api");
    fs::create_dir(&api).unwrap();
    for (index, tui, resume) in [
        (0, made_app::integrations::ANTIGRAVITY, "--conversation"),
        (1, CLAUDE_CODE, "--resume"),
        (2, made_app::integrations::CODEX, "resume"),
        (3, GROK, "--resume"),
        (4, OPENCODE, "--session"),
    ] {
        let label = tui.descriptor().label;
        let mut reference = made_app::AppModel::from_launch(
            WorkspaceLaunch::waiting_for_picker(),
            made_app::AppOptions::new(),
        );
        reference.begin_tui_workspace_in(tui, &api).unwrap();
        reference.ensure_workbench();
        let without_args = |record: String| {
            record
                .lines()
                .filter(|line| !line.starts_with("args: "))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let expected = without_args(launch_record(&reference, &api));
        reference.shutdown();

        let mut model = model_listing_sessions(&first, &api);
        model.screen_open_session(index);
        model.screen_open_session(index);
        model.ensure_workbench();
        assert_eq!(model.workspace_count(), 2, "{label}: one new tab");
        assert_eq!(
            without_args(launch_record(&model, &api)),
            expected,
            "{label}"
        );
        let options = model.workbench().unwrap().terminal().unwrap().options();
        assert_eq!(
            options.args,
            [resume, &format!("session-{index}")],
            "{label}"
        );
        assert_eq!(options.cwd, api, "{label}");

        // The running tab opened for the session is selected, not doubled.
        let resumed = model.active_workspace_id();
        show_screen(&mut model);
        assert_eq!(
            model.screen_sessions().unwrap().row(0).unwrap().key.id,
            format!("session-{index}"),
            "{label}: it is active"
        );
        model.screen_open_session(0);
        assert_eq!(model.active_workspace_id(), resumed, "{label}");
        assert!(!model.start_pending() && !model.is_picker(), "{label}");
        assert_eq!(model.workspace_count(), 2, "{label}");
        model.shutdown();
    }
}

#[cfg(unix)]
#[test]
fn a_running_session_is_attached_to_and_never_resumed() {
    use made_remote::sessions::{ActiveList, ActiveSession, ActiveStatus, SessionProgram};
    if isolated_claude_launch("a_running_session_is_attached_to_and_never_resumed") {
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let first = work.path().canonicalize().unwrap();
    for (program, id, attach, arguments) in [
        (
            SessionProgram::Claude,
            "session-1",
            Some("1a2b3c4d"),
            Some(["attach", "1a2b3c4d"]),
        ),
        (
            SessionProgram::Codex,
            "session-2",
            Some("session-2"),
            Some(["resume", "session-2"]),
        ),
        (SessionProgram::Claude, "session-1", None, None),
    ] {
        let mut model = model_listing_sessions(&first, &first);
        model.hold_active_sessions(ActiveList {
            now_ms: 1_000_000,
            sessions: vec![ActiveSession {
                program,
                id: id.to_owned(),
                attach: attach.map(str::to_owned),
                background: attach.is_some(),
                title: None,
                directory: None,
                directory_state: None,
                status: ActiveStatus::Running,
                since_ms: None,
            }],
            failures: Vec::new(),
        });
        screen_frame(&mut model);
        assert_eq!(model.screen_sessions().unwrap().row(0).unwrap().key.id, id);
        model.screen_open_session(0);
        model.ensure_workbench();
        match arguments {
            Some(arguments) => {
                assert_eq!(model.workspace_count(), 2, "{program:?}");
                let options = model.workbench().unwrap().terminal().unwrap().options();
                assert_eq!(options.args, arguments, "{program:?}");

                // Its tab closes once the program deleted it.
                show_screen(&mut model);
                assert!(model.screen_ask_delete_session(0));
                model.screen_answer_delete_session(true);
                assert_eq!(model.workspace_count(), 2, "not before it stopped");
                screen_frame(&mut model);
                assert_eq!(model.workspace_count(), 1, "{program:?}");
                assert!(model.is_picker());
                assert_eq!(model.screen_sessions().unwrap().len(), 4);
            }
            None => {
                assert_eq!(model.workspace_count(), 1, "nothing starts");
                assert!(model.is_picker());
            }
        }
        model.shutdown();
    }
}

#[cfg(unix)]
#[test]
fn a_session_whose_folder_goes_right_before_the_start_resumes_from_the_home_folder() {
    if isolated_claude_launch(
        "a_session_whose_folder_goes_right_before_the_start_resumes_from_the_home_folder",
    ) {
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let first = work.path().canonicalize().unwrap();
    let api = first.join("api");
    fs::create_dir(&api).unwrap();
    let mut model = model_listing_sessions(&first, &api);
    model.screen_open_session(1);
    fs::remove_dir(&api).unwrap();
    model.ensure_workbench();
    let workbench = model.workbench().unwrap();
    assert_eq!(
        workbench.terminal().unwrap().options().cwd,
        made_platform::host_platform().home_dir().unwrap()
    );
    assert_eq!(workbench.explorer_root(), Some(api.as_path()));
    assert!(
        workbench.workspace_error().is_none(),
        "the tab can follow a later navigation"
    );
    model.shutdown();
}

#[test]
fn an_invalid_launch_path_keeps_the_screen_and_starts_nothing() {
    if isolated("an_invalid_launch_path_keeps_the_screen_and_starts_nothing") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("vanished");
    let file = temp.path().join("file.txt");
    fs::write(&file, "x").unwrap();
    let mut model = made_app::AppModel::from_launch(
        WorkspaceLaunch::waiting_for_picker(),
        made_app::AppOptions::new(),
    );
    for path in [&missing, &file] {
        assert!(model.begin_terminal_workspace_in(path).is_err());
        assert!(model.begin_tui_workspace_in(GROK, path).is_err());
        assert!(model.is_picker(), "the screen stays open");
        assert!(!model.start_pending());
    }
    model.ensure_workbench();
    assert_eq!(model.workspace_count(), 0, "nothing was launched");
}

#[test]
fn the_picker_starts_in_the_users_home_wherever_the_process_was_started() {
    if isolated("the_picker_starts_in_the_users_home_wherever_the_process_was_started") {
        return;
    }
    use made_platform::Platform as _;
    let home = made_platform::host_platform().home_dir().unwrap();
    assert_ne!(std::env::current_dir().unwrap(), home);
    let launch = made_app::workspace::WorkspaceLaunch::waiting_for_picker();
    let start = launch.picker().expect("a picker").current_dir();
    assert_eq!(start.canonicalize().unwrap(), home.canonicalize().unwrap());
}

#[cfg(unix)]
#[test]
fn a_session_whose_folder_is_gone_resumes_from_the_home_folder() {
    if isolated_claude_launch("a_session_whose_folder_is_gone_resumes_from_the_home_folder") {
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let first = work.path().canonicalize().unwrap();
    let gone = first.join("gone");
    let home = made_platform::host_platform().home_dir().unwrap();
    for (index, resume) in [
        (0, "--conversation"),
        (1, "--resume"),
        (2, "resume"),
        (3, "--resume"),
        (4, "--session"),
    ] {
        let mut model = model_listing_sessions(&first, &gone);
        model.screen_open_session(index);
        assert_eq!(model.screen_launch_error(), None);
        model.ensure_workbench();
        assert_eq!(model.workspace_count(), 2, "{resume}: one new tab");
        let workbench = model.workbench().unwrap();
        let options = workbench.terminal().unwrap().options();
        assert_eq!(options.cwd, home, "{resume}");
        assert_eq!(options.args, [resume, &format!("session-{index}")]);
        assert_eq!(workbench.explorer_root(), Some(gone.as_path()), "{resume}");
        let shown = workbench.explorer().unwrap().root_error().unwrap();
        assert!(shown.contains("This folder no longer exists"), "{shown}");
        assert!(!gone.exists(), "{resume}: nothing is created");
        model.shutdown();
    }
}

#[cfg(unix)]
#[test]
fn a_shell_after_the_session_of_a_missing_folder_starts_in_the_home_folder() {
    if isolated_claude_launch(
        "a_shell_after_the_session_of_a_missing_folder_starts_in_the_home_folder",
    ) {
        return;
    }
    let home = made_platform::host_platform().home_dir().unwrap();
    fs::write(home.join("bin/claude"), "#!/bin/sh\nexit 0\n").unwrap();
    let work = tempfile::tempdir().unwrap();
    let first = work.path().canonicalize().unwrap();
    let mut model = model_listing_sessions(&first, &first.join("gone"));
    model.screen_open_session(1);
    model.ensure_workbench();
    let ctx = eframe::egui::Context::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let mut output = ctx.run_ui(eframe::egui::RawInput::default(), |ui| {
            model.logic(&ui.ctx().clone());
            model.ui(ui);
        });
        output.textures_delta.clear();
        let workbench = model.workbench().unwrap();
        let options = workbench.terminal().unwrap().options();
        let canonical = home.canonicalize().unwrap();
        if options.args.first().is_none_or(|arg| arg != "--resume")
            && workbench
                .explorer_root()
                .and_then(|root| root.canonicalize().ok())
                == Some(canonical)
        {
            assert_eq!(options.cwd, home);
            assert_eq!(workbench.explorer().unwrap().root_error(), None);
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{:?}",
            workbench.explorer_root()
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    model.shutdown();
}
