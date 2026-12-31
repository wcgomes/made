//! Terminals that go on on a real server after their tab closed or Made quit
//! (SSH-20 of `specs/ssh-remote-workspaces.md`). The server needs no agent.
//!
//! The companion for that server has to be where [`made_app::ssh_servers`]
//! looks for it: in `remote/<target>/` beside this test's program, with
//! `made-askpass` for this computer. Then, with a key that needs no password:
//!
//! `MADE_TEST_SERVER=user@host MADE_TEST_SERVER_KEY=<file> MADE_TEST_SERVER_FOLDER=<folder> \
//! cargo test -p made-app --test remote_terminal_real -- --ignored --nocapture`
#![cfg(unix)]

#[allow(dead_code)] // shared by every app-level test binary; each uses a part
mod app_harness;
mod private_home;
mod support;

use std::process::Command;
use std::time::{Duration, Instant};

use app_harness::{isolated, AppHarness};
use made_app::open_workspace::{HostId, LaunchKind};
use made_app::remote_session::{classify_prompt, SshPromptClass};
use made_app::WorkspaceId;

const LIMIT: Duration = Duration::from_secs(60);

fn told(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

/// Run `command` on the server over a connection of its own.
fn on_server(command: &str) -> bool {
    let key = told("MADE_TEST_SERVER_KEY");
    let ran = Command::new("ssh")
        .args(["-F", "none", "-i", &key, "-o", "BatchMode=yes"])
        .args(["-o", "StrictHostKeyChecking=no", "-o", "LogLevel=ERROR"])
        .args(["-o", "UserKnownHostsFile=/dev/null"])
        .args([&told("MADE_TEST_SERVER"), command])
        .status();
    let code = ran.unwrap().code();
    assert!(code.is_some_and(|code| code != 255), "no connection");
    code == Some(0)
}

/// Whether the command that noted its process in `name` is there.
fn lives(name: &str) -> bool {
    on_server(&format!("kill -0 $(cat /tmp/{name}) 2>/dev/null"))
}

struct Made(AppHarness);

impl Made {
    /// Made with the server selected in Open workspace.
    fn start(saved: bool) -> Self {
        let mut it = Self(AppHarness::empty(1200.0, 800.0));
        it.0.settle();
        let model = &mut it.0.model;
        if saved {
            it.show_server();
        } else {
            let server = told("MADE_TEST_SERVER");
            let (user, host) = server.split_once('@').expect("user@host");
            model.screen_add_host();
            let form = model.screen_form_mut().unwrap();
            form.name = "workshop".to_owned();
            form.host = host.to_owned();
            form.user = user.to_owned();
            form.key_file = told("MADE_TEST_SERVER_KEY");
            form.directory = told("MADE_TEST_SERVER_FOLDER");
            assert!(model.screen_save_form());
        }
        it
    }

    /// Select the server in Open workspace, which begins on this computer.
    fn show_server(&mut self) {
        self.0.settle();
        let model = &mut self.0.model;
        let hosts = model.screen_hosts();
        let host = hosts.iter().find(|host| host.id != HostId::Local);
        model.screen_select_host(host.expect("the saved server").id);
    }

    /// Draw a frame, and agree to what a new server asks.
    fn step(&mut self) {
        self.0.render();
        let model = &mut self.0.model;
        let new = model.screen_prompt().is_some_and(|prompt| {
            matches!(
                classify_prompt(&prompt.text),
                SshPromptClass::UnknownHost { .. }
            )
        });
        if new {
            model.screen_answer_prompt(true);
        } else if model.screen_consent_pending() {
            model.screen_answer_consent(true);
        }
    }

    #[track_caller]
    fn wait(&mut self, what: &str, done: impl Fn(&AppHarness) -> bool) {
        let started = Instant::now();
        loop {
            self.step();
            if done(&self.0) {
                println!("{what}: {} ms", started.elapsed().as_millis());
                return;
            }
            let model = &self.0.model;
            assert!(
                started.elapsed() < LIMIT,
                "{what} did not happen: {:?} {:?} {:?}",
                model.screen_connection_failure(),
                model.screen_launch_error(),
                model.screen_notice(),
            );
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    /// Open a terminal and run a command there that notes its process.
    fn run(&mut self, name: &str) -> WorkspaceId {
        let tabs = self.0.model.workspace_count();
        let started = Instant::now();
        // The folder is offered once the server's folders are there.
        while self.0.model.workspace_count() == tabs {
            assert!(started.elapsed() < LIMIT, "no terminal opened");
            self.0.model.screen_launch(LaunchKind::Terminal);
            for _ in 0..30 {
                self.step();
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let id = self.0.model.active_workspace_id().unwrap();
        self.wait("the shell", |app| {
            let terminal = app.workbench(id).terminal();
            terminal.is_some_and(|it| !it.input_paused() && it.output_bytes() > 0)
        });
        let command = format!("sh -c 'echo $$ > /tmp/{name}; exec sleep 600'\r");
        let mut log = made_app::DiagnosticLog::new();
        let tab = self.0.model.workspace_mut(id).unwrap();
        for ch in command.chars() {
            let key = match ch {
                '\r' => made_terminal::Key::Enter,
                ch => made_terminal::Key::Char(ch),
            };
            let none = made_terminal::Modifiers::default();
            tab.terminal_mut().unwrap().send_key(key, none, &mut log);
        }
        for _ in 0..40 {
            self.0.render();
            if lives(name) {
                return id;
            }
        }
        panic!("the command did not start");
    }

    fn close(&mut self, id: WorkspaceId) {
        assert!(self.0.model.close_workspace(id));
        assert_eq!(self.0.model.workspace_count(), 0);
        self.show_server();
    }

    /// Wait until the list has one active row that says `status`.
    fn listed(&mut self, status: &str) {
        self.wait(status, |app| {
            let sessions = app.model.screen_sessions();
            sessions.is_some_and(|sessions| {
                let row = sessions.row(0);
                sessions.active_len() == 1
                    && row.is_some_and(|row| row.status_text().as_deref() == Some(status))
            })
        });
        let folder = told("MADE_TEST_SERVER_FOLDER");
        let row = self.0.model.screen_sessions().unwrap().row(0).unwrap();
        assert_eq!(row.title, folder.rsplit('/').next().unwrap());
        assert_eq!(row.label(), "Terminal");
    }

    fn open_listed(&mut self) -> WorkspaceId {
        self.0.model.screen_open_session(0);
        let id = self.0.model.active_workspace_id().expect("its tab");
        self.wait("the terminal is back", |app| {
            let terminal = app.workbench(id).terminal();
            terminal.is_some_and(|it| !it.input_paused() && it.output_bytes() > 0)
        });
        id
    }
}

/// Whether the server part of a tab runs.
const SUPERVISOR: &str = "ps -eo stat,args | grep -v '^Z' | grep -q '[m]ade-remote --supervisor'";
const RUNS: &str = "In background · Running";

#[test]
#[ignore = "needs a server"]
fn terminals_on_a_server() {
    isolated("terminals_from_a_private_home");
}

#[test]
fn terminals_from_a_private_home() {
    if std::env::var_os("MADE_TEST_SERVER").is_none() || isolated("terminals_from_a_private_home") {
        return;
    }
    let mut made = Made::start(false);
    let id = made.run("first");

    // Its tab closes, and the command goes on.
    made.close(id);
    made.listed(RUNS);
    assert!(lives("first"));
    made.open_listed();
    assert!(lives("first"), "the same command");

    // Made quits with the tab open, and another one finds it.
    drop(made);
    assert!(lives("first"), "Made quit");
    let mut made = Made::start(true);
    made.listed(RUNS);
    let id = made.open_listed();
    made.close(id);
    made.listed(RUNS);

    // What ended stays to be read.
    assert!(on_server("kill $(cat /tmp/first)"));
    made.listed("In background · Idle");
    let id = made.open_listed();
    made.close(id);
    std::thread::sleep(Duration::from_secs(2));
    assert!(!on_server(SUPERVISOR), "a shell at rest ends with its tab");

    // The trash ends one that works.
    let id = made.run("second");
    made.close(id);
    made.listed(RUNS);
    assert!(made.0.model.screen_ask_delete_session(0));
    made.0.model.screen_answer_delete_session(true);
    made.wait("the row is gone", |app| {
        let sessions = app.model.screen_sessions();
        sessions.is_some_and(|it| !it.is_offered() || it.is_empty())
    });
    assert_eq!(made.0.model.screen_launch_error(), None);
    assert!(!lives("second"), "it ended with its command");
    drop(made);
    std::thread::sleep(Duration::from_secs(2));
    assert!(!on_server(SUPERVISOR), "nothing of Made stays");
}
