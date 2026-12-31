//! The chat of a tab on a real server, with the OpenCode that is installed
//! there. Costs a few small requests, and leaves the conversation there.
//!
//! The companion for that server has to be where [`made_app::ssh_servers`]
//! looks for it: in `remote/<target>/` beside this test's program, with
//! `made-askpass` for this computer. Then, with a key that needs no password:
//!
//! `MADE_TEST_SERVER=user@host MADE_TEST_SERVER_KEY=<file> MADE_TEST_SERVER_FOLDER=<folder> \
//! cargo test -p made-app --test remote_chat_real -- --ignored --nocapture`
#![cfg(unix)]

#[allow(dead_code)] // shared by every app-level test binary; each uses a part
mod app_harness;
mod private_home;
mod support;

use std::process::Command;
use std::time::{Duration, Instant};

use app_harness::isolated;
use made_app::chat_view::ChatIntent;
use made_app::integrations::PRODUCT;
use made_app::remote_session::SshPromptClass;
use made_app::ssh_servers::{ServerMetadata, ServerRegistry, ServerStorage, StorageError};
use made_app::tab_mode::{TabMode, TabModes};
use made_app::tui::TerminalTarget;
use made_app::workbench::{RemoteStart, Reply};
use made_app::Workbench;
use made_chat::{Activity, Earlier, ItemKind, Prompt};
use made_remote::protocol::RemotePath;

const LIMIT: Duration = Duration::from_secs(60);

struct Memory;

impl ServerStorage for Memory {
    fn read(&mut self, _: usize) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(None)
    }
    fn replace(&mut self, _: &[u8]) -> Result<(), StorageError> {
        Ok(())
    }
}

struct Tab {
    tab: Workbench,
    ctx: eframe::egui::Context,
}

impl Tab {
    fn open() -> Self {
        let told = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
        let server = told("MADE_TEST_SERVER");
        let (user, host) = server.split_once('@').expect("user@host");
        let mut registry = ServerRegistry::load(Memory).unwrap();
        let authority = registry
            .add(ServerMetadata {
                display_name: "workshop".to_owned(),
                host: host.to_owned(),
                user: Some(user.to_owned()),
                port: None,
                key_file: Some(told("MADE_TEST_SERVER_KEY")),
                initial_directory: None,
            })
            .unwrap();
        let tab = Workbench::start_remote_in(
            PRODUCT,
            registry.snapshot(authority).unwrap(),
            RemotePath::new(told("MADE_TEST_SERVER_FOLDER")).unwrap(),
            TerminalTarget::RemoteOpenCode { authority },
            RemoteStart {
                kept: None,
                resume: None,
                modes: TabModes::always(TabMode::Chat),
                mode: TabMode::Chat,
            },
            Instant::now(),
        )
        .unwrap();
        let ctx = eframe::egui::Context::default();
        Self { tab, ctx }
    }

    #[track_caller]
    fn wait(&mut self, what: &str, done: impl Fn(&Workbench) -> bool) {
        let started = Instant::now();
        loop {
            self.tab.tick(&self.ctx);
            let new = matches!(
                self.tab.remote_auth(),
                Some(SshPromptClass::UnknownHost { .. })
            );
            if new {
                self.tab.submit_remote_auth(true);
            } else if self.tab.remote_needs_host_approval() {
                self.tab.approve_unknown_host();
            } else if self.tab.remote_needs_consent() {
                self.tab.grant_remote_consent();
            } else if self.tab.remote_needs_update() {
                self.tab.approve_remote_update();
            }
            if done(&self.tab) {
                println!("{what}: {} ms", started.elapsed().as_millis());
                return;
            }
            assert!(
                started.elapsed() < LIMIT,
                "{what} did not happen: {:?} {:?} {:?} {:?}",
                self.tab.conversation(),
                self.tab.tab_card().map(|card| (card.title, card.lines)),
                self.tab.mode(),
                (self.tab.remote_detail(), self.tab.remote_auth()),
            );
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    fn say(&mut self, text: &str) {
        self.tab.carry_out(ChatIntent::Send(Prompt {
            text: text.into(),
            ..Prompt::default()
        }));
    }

    /// Breaks the connection to the server as a lost network does.
    fn lose_connection(&self) {
        let of = std::process::id().to_string();
        let ended = Command::new("pkill")
            .args(["-KILL", "-P", &of, "-x", "ssh"])
            .status()
            .unwrap();
        assert!(ended.success(), "no ssh of this test");
    }
}

fn idle(tab: &Workbench) -> bool {
    let conversation = tab.conversation();
    conversation.is_some_and(|it| matches!(it.activity(), Activity::Idle(_)))
}

fn working(tab: &Workbench) -> bool {
    tab.conversation().is_some_and(|it| it.is_working())
}

fn answers(tab: &Workbench) -> Vec<String> {
    let items = tab.conversation().map(|it| it.items(None));
    items
        .into_iter()
        .flatten()
        .filter_map(|item| match &item.kind {
            ItemKind::Answer(text) => Some(text.text.as_str().to_owned()),
            _ => None,
        })
        .collect()
}

/// Whether the last answer has each number up to `last`, once and in order.
fn counts(tab: &Workbench, last: usize) -> bool {
    let answers = answers(tab);
    let text = answers.last().map_or("", String::as_str);
    let numbers: Vec<usize> = text
        .lines()
        .filter_map(|it| it.trim().parse().ok())
        .collect();
    numbers.iter().copied().eq(1..=last)
}

const COUNT: &str =
    "Write the numbers from 1 to 300 in digits, one per line, by yourself without a tool.";

#[test]
#[ignore = "needs a server"]
fn opencode_on_a_server() {
    isolated("opencode_from_a_private_home");
}

#[test]
fn opencode_from_a_private_home() {
    if std::env::var_os("MADE_TEST_SERVER").is_none() || isolated("opencode_from_a_private_home") {
        return;
    }
    let mut it = Tab::open();
    it.wait("the question about the folder", |tab| {
        tab.tab_card().is_some()
    });
    it.tab.answer_card(Reply::Trust);
    it.wait("the chat is ready", idle);
    it.say("Write a file made.html that says hello, then answer with a Markdown link to it.");
    it.wait("the page is made", |tab| {
        idle(tab) && answers(tab).concat().contains("made.html")
    });
    let id = it.tab.conversation().unwrap().id().unwrap().clone();

    // The connection breaks in the middle of an answer.
    it.say(COUNT);
    let before = answers(&it.tab).len();
    it.wait("the long answer begins", |tab| {
        working(tab) && answers(tab).len() > before
    });
    it.lose_connection();
    it.wait("the whole answer after the reconnect", |tab| {
        idle(tab) && counts(tab, 300)
    });

    // Both ways in the middle of another.
    it.say(COUNT);
    let before = answers(&it.tab).len();
    it.wait("another long answer begins", |tab| {
        working(tab) && answers(tab).len() > before
    });
    it.tab.request_switch();
    assert!(it.tab.tab_card().is_none(), "a question at the switch");
    it.wait("the terminal shows", |tab| {
        let terminal = tab.terminal();
        tab.mode() == TabMode::Terminal && terminal.is_some_and(|it| it.output_bytes() > 2000)
    });
    it.tab.request_switch();
    it.wait("the chat has the whole answer", |tab| {
        tab.mode() == TabMode::Chat && idle(tab) && counts(tab, 300)
    });
    assert_eq!(it.tab.conversation().unwrap().id(), Some(&id));

    // At rest the terminal shows what the conversation made.
    it.tab.request_switch();
    it.wait("the terminal shows the artifacts", |tab| {
        let found = tab.conversation_beside().map(|it| it.earlier());
        matches!(found, Some(Earlier::Found { items, .. }) if !items.is_empty())
    });
    let closing = it.tab.take_remote_close();
    it.tab.shutdown();
    if let Some(closing) = closing {
        closing.recv_timeout(LIMIT).unwrap();
    }
}
