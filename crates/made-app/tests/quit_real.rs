//! What the installed agents still do after Made quit (CV-15 of
//! `specs/chat-view.md`). Made runs in a process of its own, with a private
//! home, and ends; the agents use the user's sign-in and a small part of the
//! plan.
//!
//! `cargo build -p made-claude-hook && \
//! cargo nextest run -p made-app --test quit_real --run-ignored only -j 1`
#![cfg(target_os = "macos")]

#[allow(dead_code)] // shared by every app-level test binary; each uses a part
mod app_harness;
mod private_home;
mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use app_harness::{isolated, AppHarness};
use made_app::app::{AppModel, AppOptions, WorkspaceId};
use made_app::chat_view::ChatIntent;
use made_app::integrations::{ANTIGRAVITY, CLAUDE_CODE, CODEX, GROK};
use made_app::tab_mode::{TabMode, TabModes};
use made_app::workbench::Reply;
use made_app::workspace::WorkspaceLaunch;
use made_chat::{Activity, OptionKind, Prompt};
use made_platform::{
    host_platform, install_root_from_current_executable, Platform, PlatformFamily,
};
use serde_json::Value;

const LIMIT: Duration = Duration::from_secs(45);
const CASE: &str = "MADE_TEST_QUIT";
/// The chat waits for the user.
const ASKS: &str = "claude asks";
const FOLDER: &str = "MADE_TEST_QUIT_FOLDER";
const HOME: &str = "MADE_TEST_QUIT_HOME";

fn poll(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < LIMIT, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("{what}: {} ms", started.elapsed().as_millis());
}

/// Runs Made for `case` until it quit during a command that takes 12 seconds,
/// and waits for what comes after the command.
fn goes_on(case: &str) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    if case != ASKS {
        // Nobody can allow a command after Made.
        fs::create_dir(root.join(".claude")).unwrap();
        let allowed = r#"{"permissions":{"allow":["Bash"]}}"#;
        fs::write(root.join(".claude/settings.json"), allowed).unwrap();
    }
    std::env::set_var(CASE, case);
    std::env::set_var(FOLDER, &root);
    std::env::set_var(HOME, std::env::var_os("HOME").unwrap());
    let foreign = [
        "CLAUDE",
        "ANTHROPIC",
        "AI_AGENT",
        "CODEX_",
        "GROK_",
        "MADE_BROWSER",
    ];
    for (name, _) in std::env::vars() {
        if foreign.iter().any(|prefix| name.starts_with(prefix)) {
            std::env::remove_var(name);
        }
    }
    made_quits_from_a_private_home();
    println!("{}", fs::read_to_string(root.join("quit")).unwrap());
    if case == ASKS {
        return folder;
    }
    assert!(!root.join("after").exists(), "Made quit during the command");
    poll("the agent went on", || root.join("after").exists());
    // It ends its answer.
    std::thread::sleep(Duration::from_secs(4));
    let began = fs::read_to_string(root.join("began")).unwrap();
    println!("{began}");
    if case.ends_with(" chat") {
        // The others are told to go on, and may do it again.
        let left = case.starts_with("claude") || case.starts_with("codex");
        assert!(!left || began.lines().count() == 1, "it was interrupted");
        poll("the message that waited was answered", || {
            root.join("queued").exists()
        });
    }
    folder
}

/// The agent's program with the user's home, as in the child everything else
/// has a private one. With only a part of the private one, Claude Code would
/// install its update there and point the user's own command to it.
fn put_on_path(program: &str) {
    let home = std::env::var(HOME).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|folder| folder.join(program))
        .find(|path| path.is_file())
        .expect("the agent is installed");
    // The private home is gone right after Made.
    let bin = PathBuf::from(std::env::var_os(FOLDER).unwrap()).join(".bin");
    fs::create_dir_all(&bin).unwrap();
    let script = format!(
        // Made would install its plugin of this build for the user.
        "#!/bin/sh\n[ \"$1\" = plugin ] && exit 1\nunset XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME XDG_RUNTIME_DIR\n\
         export HOME='{home}' TMPDIR=/tmp DISABLE_AUTOUPDATER=1 \
         GROK_DISABLE_AUTOUPDATER=1 AGY_CLI_DISABLE_AUTO_UPDATE=true\nexec '{}' \"$@\"\n",
        real.display()
    );
    fs::write(bin.join(program), script).unwrap();
    fs::set_permissions(bin.join(program), fs::Permissions::from_mode(0o755)).unwrap();
    let paths = std::iter::once(bin).chain(std::env::split_paths(&path));
    std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
}

/// The plugin with which Claude Code tells Made its conversation, in the place
/// of the one without a function that the harness has there.
fn stage_plugin() {
    let family = PlatformFamily::current();
    let root = install_root_from_current_executable(family).unwrap();
    let test = std::env::current_exe().unwrap();
    let hook = test.ancestors().nth(2).unwrap().join("made-claude-status");
    assert!(hook.is_file(), "cargo build -p made-claude-hook");
    let shipped = root.join("plugins/claude-code-made");
    fs::remove_dir_all(&shipped).unwrap();
    let script = made_platform::repository_root().join(".github/scripts/stage-claude-plugin.sh");
    let target = format!("{}-apple-darwin", std::env::consts::ARCH);
    let staged = Command::new("bash")
        .arg(script)
        .arg(target)
        .args([hook, shipped])
        .status();
    assert!(staged.unwrap().success());
}

struct Made(AppHarness, WorkspaceId);

impl Made {
    #[track_caller]
    fn wait(&mut self, what: &str, done: impl Fn(&AppHarness, WorkspaceId) -> bool) {
        let started = Instant::now();
        loop {
            self.0.render();
            if done(&self.0, self.1) {
                println!("{what}: {} ms", started.elapsed().as_millis());
                return;
            }
            let chat = self.0.workbench(self.1).conversation();
            assert!(
                started.elapsed() < LIMIT,
                "{what} did not happen: {:?}\n{}",
                chat.map(|chat| chat.activity().clone()),
                self.shown()
            );
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    fn shown(&self) -> String {
        let terminal = self.0.workbench(self.1).terminal();
        terminal.map_or_else(String::new, |it| it.painted_text())
    }

    fn act(&mut self, intent: ChatIntent) {
        let tab = self.0.model.workspace_mut(self.1).unwrap();
        tab.carry_out(intent);
    }

    fn press(&mut self, text: &str) {
        let mut log = made_app::DiagnosticLog::new();
        let tab = self.0.model.workspace_mut(self.1).unwrap();
        for ch in text.chars() {
            let key = match ch {
                '\r' => made_terminal::Key::Enter,
                ch => made_terminal::Key::Char(ch),
            };
            let none = made_terminal::Modifiers::default();
            tab.terminal_mut().unwrap().send_key(key, none, &mut log);
        }
    }

    fn pause(&mut self, seconds: u64) {
        let until = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < until {
            self.0.render();
            std::thread::sleep(Duration::from_millis(16));
        }
    }
}

#[test]
fn made_quits_from_a_private_home() {
    let Ok(case) = std::env::var(CASE) else {
        return;
    };
    if isolated("made_quits_from_a_private_home") {
        return;
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let real = PathBuf::from(std::env::var_os(HOME).unwrap());
    let folder = PathBuf::from(std::env::var_os(FOLDER).unwrap());
    let (agent, mode) = case.split_once(' ').unwrap();
    let (entry, program) = match agent {
        "claude" => (CLAUDE_CODE, "claude"),
        "codex" => (CODEX, "codex"),
        "grok" => (GROK, "grok"),
        _ => (ANTIGRAVITY, "agy"),
    };
    put_on_path(program);
    if agent == "claude" {
        stage_plugin();
    }
    // Made reads there what the agents store.
    std::os::unix::fs::symlink(real.join(".claude"), home.join(".claude")).unwrap();
    std::os::unix::fs::symlink(real.join(".gemini"), home.join(".gemini")).unwrap();
    // The plugin that the user has tells there which conversation is open.
    let data = host_platform().app_paths().unwrap().data_dir;
    let told = real.join(data.strip_prefix(&home).unwrap());
    fs::create_dir_all(&data).unwrap();
    std::os::unix::fs::symlink(told.join("antigravity"), data.join("antigravity")).unwrap();
    std::env::set_var("CODEX_HOME", real.join(".codex"));
    std::env::set_var("GROK_HOME", real.join(".grok"));

    let launch = WorkspaceLaunch::waiting_for_picker();
    let model = AppModel::from_launch(launch, AppOptions::new());
    let mut app = AppHarness::new(model, 1200.0, 800.0);
    let chosen = match mode {
        "terminal" => TabMode::Terminal,
        _ => TabMode::Chat,
    };
    app.model.set_tab_modes(TabModes::always(chosen));
    let id = if mode == "shell" {
        let id = app.open_workspace(&folder);
        app.wait_ready(id);
        id
    } else {
        app.model.begin_tui_workspace_in(entry, &folder).unwrap();
        app.model.ensure_workbench();
        app.model.active_workspace_id().unwrap()
    };
    let mut made = Made(app, id);
    if mode == "shell" {
        made.pause(2);
        // By its path: the shell may put the user's own one first.
        let program = folder.join(".bin").join(program);
        made.press(&format!("{}\r", program.display()));
        made.pause(3);
    }
    let task = |foreground: &str| {
        format!(
            "Use your shell tool in the foreground for this one command and wait for it: \
             date >> began; {foreground}; then, with a second call: date > after . \
             Both write only to this folder, so ask for no other permission"
        )
    };
    if mode != "chat" && mode != "asks" {
        terminal(&mut made, &task("sleep 12"), &folder);
    } else {
        chat(&mut made, agent, mode, &task("sleep 12"), &folder);
    }
    let started = Instant::now();
    let tab = made.0.workbench(made.1);
    let worked = tab.agent_works();
    made.0.model.shutdown();
    let quit = started.elapsed().as_millis();
    let told = format!("it worked: {worked}; quitting took {quit} ms");
    fs::write(folder.join("quit"), told).unwrap();
}

fn chat(made: &mut Made, agent: &str, mode: &str, task: &str, folder: &Path) {
    if made.0.workbench(made.1).tab_card().is_some() {
        let tab = made.0.model.workspace_mut(made.1).unwrap();
        tab.answer_card(Reply::Trust);
    }
    made.wait("the chat is open", |app, id| {
        let chat = app.workbench(id).conversation();
        chat.is_some_and(|chat| {
            matches!(chat.activity(), Activity::Idle(_)) && !chat.options().is_empty()
        })
    });
    for (option, value) in match agent {
        "claude" => vec![
            (OptionKind::Model, "haiku"),
            (
                OptionKind::Permission,
                if mode == "asks" {
                    "default"
                } else {
                    "acceptEdits"
                },
            ),
        ],
        // Another agent allows what this one asks after Made.
        "codex" => vec![(
            OptionKind::Permission,
            "on-request/workspace-write/auto_review",
        )],
        _ => vec![(OptionKind::Permission, "auto")],
    } {
        let value = value.into();
        made.act(ChatIntent::SetOption { option, value });
        made.pause(1);
    }
    let text = task.into();
    made.act(ChatIntent::Send(Prompt {
        text,
        ..Prompt::default()
    }));
    if mode == "asks" {
        return made.wait("it asks", |app, id| {
            let chat = app.workbench(id).conversation();
            chat.is_some_and(|chat| !chat.requests().is_empty())
        });
    }
    // Everything is allowed until the command runs.
    made.wait("something is asked or runs", |app, id| {
        let chat = app.workbench(id).conversation();
        folder.join("began").exists() || chat.is_some_and(|chat| !chat.requests().is_empty())
    });
    while !folder.join("began").exists() {
        let chat = made.0.workbench(made.1).conversation().unwrap();
        if let Some(request) = chat.requests().first() {
            let ticket = request.ticket();
            let answer = made_chat::Answer::Choice {
                choice: "allow".into(),
                reason: None,
            };
            made.act(ChatIntent::Answer { ticket, answer });
        }
        made.pause(1);
    }
    let text = "Then use your shell tool for: date > queued".into();
    made.act(ChatIntent::Send(Prompt {
        text,
        ..Prompt::default()
    }));
    made.pause(2);
}

fn terminal(made: &mut Made, task: &str, folder: &Path) {
    made.wait("the interface", |app, id| {
        let terminal = app.workbench(id).terminal();
        terminal.is_some_and(|it| it.output_bytes() > 500)
    });
    made.pause(4);
    // It asks whether to trust the new folder.
    made.press("\r");
    made.pause(6);
    made.press(task);
    made.pause(1);
    made.press("\r");
    let began = folder.join("began");
    made.wait("the command runs", |_, _| began.exists());
    made.pause(2);
}

#[test]
#[ignore = "uses the installed Claude Code and its sign-in"]
fn a_chat_with_claude_code() {
    let _folder = goes_on("claude chat");
}

#[test]
#[ignore = "uses the installed Codex, its shared server and its sign-in"]
fn a_chat_with_codex() {
    let _folder = goes_on("codex chat");
}

#[test]
#[ignore = "uses the installed Grok Build and its sign-in"]
fn a_chat_with_grok() {
    let _folder = goes_on("grok chat");
}

#[test]
#[ignore = "uses the installed Grok Build and its sign-in"]
fn a_terminal_with_grok() {
    let _folder = goes_on("grok terminal");
}

#[test]
#[ignore = "uses the installed Antigravity and its sign-in"]
fn a_chat_with_antigravity() {
    let _folder = goes_on("antigravity chat");
}

#[test]
#[ignore = "uses the installed Antigravity and its sign-in"]
fn a_terminal_with_antigravity() {
    let _folder = goes_on("antigravity terminal");
}

#[test]
#[ignore = "uses the installed Codex, its shared server and its sign-in"]
fn a_terminal_with_codex() {
    let _folder = goes_on("codex terminal");
}

#[test]
#[ignore = "uses the installed Claude Code and its sign-in"]
fn a_terminal_with_claude_code() {
    let folder = goes_on("claude terminal");
    end_background(&background(folder.path()).expect("it is in the background"));
}

#[test]
#[ignore = "uses the installed Claude Code and its sign-in"]
fn a_claude_code_that_the_user_started_in_a_shell() {
    let folder = goes_on("claude shell");
    end_background(&background(folder.path()).expect("it is in the background"));
}

#[test]
#[ignore = "uses the installed Claude Code and its sign-in"]
fn a_chat_with_claude_code_that_waits_for_the_user() {
    let folder = goes_on(ASKS);
    let mut session = None;
    poll("it asks again", || {
        session = background(folder.path()).filter(|it| it["status"] == "waiting");
        session.is_some()
    });
    end_background(&session.unwrap());
}

/// The background session of Claude Code in `folder`.
fn background(folder: &Path) -> Option<Value> {
    let listed = Command::new("claude").args(["agents", "--json"]).output();
    let listed: Value = serde_json::from_slice(&listed.unwrap().stdout).unwrap();
    let folder = folder.canonicalize().unwrap();
    let mut sessions = listed.as_array().unwrap().iter();
    let session = sessions.find(|it| it["cwd"].as_str().map(Path::new) == Some(&folder));
    session.filter(|it| it["kind"] == "background").cloned()
}

fn end_background(session: &Value) {
    for command in ["stop", "rm"] {
        let id = session["id"].as_str().unwrap();
        let ended = Command::new("claude").args([command, id]).status();
        assert!(ended.unwrap().success());
    }
}
