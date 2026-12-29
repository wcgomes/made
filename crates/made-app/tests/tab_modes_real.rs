//! The two sides of an agent tab with the real programs. Costs a few small
//! requests, and removes the conversation it began.
//!
//! `cargo test -p made-app --test tab_modes_real -- --ignored --test-threads=1`
//!
//! Made runs in a private home. The agents run in the user's own, where they
//! are signed in.
#![cfg(unix)]

#[allow(dead_code)] // shared by every app-level test binary; each uses a part
mod app_harness;
mod private_home;
mod support;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use app_harness::{isolated, AppHarness};
use made_app::app::{AppModel, AppOptions, WorkspaceId};
use made_app::chat_view::ChatIntent;
use made_app::integrations::{Integration, CLAUDE_CODE, OPENCODE};
use made_app::tab_mode::{TabMode, TabModes};
use made_app::workbench::Reply;
use made_app::workspace::WorkspaceLaunch;
use made_app::Workbench;
use made_chat::{Activity, ItemKind, OptionKind, Prompt};

const REAL_HOME: &str = "MADE_TEST_REAL_HOME";
const LIMIT: Duration = Duration::from_secs(90);

fn start(name: &str) -> bool {
    if std::env::var_os("MADE_UI_MODEL_CHILD").is_none() {
        for (name, _) in std::env::vars_os() {
            let text = name.to_string_lossy();
            let foreign = ["CLAUDE", "ANTHROPIC", "AI_AGENT", "MADE_BROWSER"];
            if foreign.iter().any(|prefix| text.starts_with(prefix)) {
                std::env::remove_var(&name);
            }
        }
        std::env::set_var(REAL_HOME, std::env::var_os("HOME").unwrap());
    }
    isolated(name)
}

struct Tab {
    app: AppHarness,
    id: WorkspaceId,
}

impl Tab {
    /// A new tab of `entry` in the terminal. `program` runs in the real home.
    fn open(entry: &'static dyn Integration, program: &str, links: &[(&str, &str)]) -> Self {
        let real = PathBuf::from(std::env::var_os(REAL_HOME).unwrap());
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        for (from, to) in links {
            fs::create_dir_all(home.join(to).parent().unwrap()).unwrap();
            symlink(real.join(from), home.join(to)).unwrap();
        }
        let path = std::env::var_os("PATH").unwrap();
        let found = std::env::split_paths(&path)
            .map(|folder| folder.join(program))
            .find(|program| program.is_file())
            .expect("the agent is installed");
        let bin = home.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let wrapper = bin.join(program);
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nunset XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME XDG_RUNTIME_DIR\n\
                 HOME='{}' exec '{}' \"$@\"\n",
                real.display(),
                found.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        let paths = std::iter::once(bin).chain(std::env::split_paths(&path));
        std::env::set_var("PATH", std::env::join_paths(paths).unwrap());

        let folder = home.join("project");
        fs::create_dir_all(&folder).unwrap();
        let folder = folder.canonicalize().unwrap();
        let model = AppModel::from_launch(
            WorkspaceLaunch::waiting_for_picker(),
            AppOptions::new().with_compatible_tuis([entry as _]),
        );
        let mut app = AppHarness::new(model, 1200.0, 800.0);
        app.model.set_tab_modes(TabModes::always(TabMode::Chat));
        app.model.begin_tui_workspace_in(entry, &folder).unwrap();
        app.model.ensure_workbench();
        let id = app.model.active_workspace_id().unwrap();
        Self { app, id }
    }

    fn tab(&self) -> &Workbench {
        self.app.workbench(self.id)
    }

    #[track_caller]
    fn wait(&mut self, what: &str, mut done: impl FnMut(&Workbench) -> bool) {
        let started = Instant::now();
        loop {
            self.app.render();
            if done(self.tab()) {
                println!("{what}: {} ms", started.elapsed().as_millis());
                return;
            }
            if started.elapsed() > LIMIT {
                let card = self.tab().tab_card();
                panic!(
                    "{what} did not happen: {:?} {:?} {:?}",
                    self.tab().conversation(),
                    card.map(|card| (card.title, card.lines)),
                    self.tab().mode()
                );
            }
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    fn answer(&mut self, reply: Reply) {
        self.app
            .model
            .workspace_mut(self.id)
            .unwrap()
            .answer_card(reply);
    }

    fn say(&mut self, text: &str) {
        let prompt = Prompt {
            text: text.into(),
            ..Prompt::default()
        };
        self.app
            .model
            .workspace_mut(self.id)
            .unwrap()
            .carry_out(ChatIntent::Send(prompt));
    }

    fn toggle(&mut self) {
        self.app
            .model
            .workspace_mut(self.id)
            .unwrap()
            .request_switch();
    }
}

fn idle(tab: &Workbench) -> bool {
    tab.conversation()
        .is_some_and(|chat| matches!(chat.activity(), Activity::Idle(_)))
}

fn answers(tab: &Workbench) -> usize {
    tab.conversation().map_or(0, |chat| {
        chat.items(None)
            .iter()
            .filter(|item| matches!(item.kind, ItemKind::Answer(_)))
            .count()
    })
}

/// Chat, terminal and chat again, in one conversation.
fn there_and_back(it: &mut Tab, model: Option<&str>, remove: impl Fn(&str)) {
    if it.tab().tab_card().is_some() {
        it.answer(Reply::Trust);
    }
    it.wait("the chat is ready", idle);
    if let Some(model) = model {
        it.app
            .model
            .workspace_mut(it.id)
            .unwrap()
            .carry_out(ChatIntent::SetOption {
                option: OptionKind::Model,
                value: model.into(),
            });
    }
    it.say("Answer with the single word: blue");
    it.wait("the answer is there", |tab| idle(tab) && answers(tab) == 1);
    let id = it.tab().conversation().unwrap().id().unwrap().clone();
    struct Removed<F: Fn()>(F);
    impl<F: Fn()> Drop for Removed<F> {
        fn drop(&mut self) {
            (self.0)();
        }
    }
    let _removed = Removed(|| remove(id.as_str()));
    let mode = |tab: &Workbench| {
        let options = tab.conversation().unwrap().options().iter();
        let mut permission = options.filter(|it| it.kind == OptionKind::Permission);
        permission.next().and_then(|it| it.current.clone())
    };
    let before = mode(it.tab());

    it.toggle();
    assert!(it.tab().tab_card().is_none(), "a question at the switch");
    it.wait("the terminal shows", |tab| {
        tab.mode() == TabMode::Terminal && tab.terminal().is_some_and(|it| it.output_bytes() > 2000)
    });
    let settle = Instant::now();
    it.wait("the terminal settled", |_| {
        settle.elapsed() > Duration::from_secs(4)
    });

    it.toggle();
    if let Some(card) = it.tab().tab_card() {
        panic!("a question at the switch: {} {:?}", card.title, card.lines);
    }
    it.wait("the chat is back", |tab| {
        tab.mode() == TabMode::Chat && idle(tab) && answers(tab) == 1
    });
    assert_eq!(it.tab().conversation().unwrap().id(), Some(&id));
    assert_eq!(mode(it.tab()), before, "the permission mode");
    while_it_works(it, model.is_none());
}

/// Both ways in the middle of one answer, without a question and without a
/// message of the user.
fn while_it_works(it: &mut Tab, service: bool) {
    let working = |tab: &Workbench| tab.conversation().is_some_and(|it| it.is_working());
    let ended = |tab: &Workbench| {
        let items = tab.conversation().unwrap().items(None);
        items.iter().any(|item| match &item.kind {
            ItemKind::Answer(text) => text.text.as_str().contains("\n400"),
            _ => false,
        })
    };
    it.say("Write the numbers from 1 to 400 in digits, one per line, by yourself without a tool.");
    it.wait("the long answer begins", |tab| {
        working(tab) && answers(tab) == 2
    });
    it.toggle();
    assert!(it.tab().tab_card().is_none(), "a question at the switch");
    if service {
        // Its interface does not report here: the test has no built plugin.
        it.wait("the terminal shows", |tab| {
            tab.terminal().is_some_and(|it| it.output_bytes() > 2000)
        });
    } else {
        it.wait("the terminal works on", |tab| {
            tab.mode() == TabMode::Terminal && tab.agent_works()
        });
    }
    it.toggle();
    assert!(it.tab().tab_card().is_none(), "a question at the switch");
    assert_eq!(it.tab().terminal().is_some(), !service, "it works behind");
    it.wait("the chat has the whole answer", |tab| {
        tab.mode() == TabMode::Chat && idle(tab) && ended(tab)
    });
    it.wait("only the chat is left", |tab| tab.terminal().is_none());
    it.wait("the chat is at rest", idle);
    let messages = it.tab().conversation().unwrap().items(None);
    let messages = messages.iter();
    let sent = messages.filter(|item| matches!(item.kind, ItemKind::User(_)));
    // Only an agent that was interrupted is told to go on.
    assert_eq!(sent.count(), if service { 2 } else { 3 });
    let before = answers(it.tab());
    it.say("Answer with the single word: green");
    it.wait("it answers in the chat", |tab| {
        idle(tab) && answers(tab) > before
    });
    if service {
        return;
    }

    // Stop reaches the interface behind the chat.
    let before = answers(it.tab());
    it.say("Write the numbers from 1 to 2000 in digits, one per line, by yourself without a tool.");
    it.wait("another long answer begins", |tab| {
        working(tab) && answers(tab) > before
    });
    it.toggle();
    it.wait("the terminal works on again", |tab| {
        tab.mode() == TabMode::Terminal && tab.agent_works()
    });
    it.toggle();
    assert!(it.tab().terminal().is_some(), "it works behind");
    it.app
        .model
        .workspace_mut(it.id)
        .unwrap()
        .carry_out(ChatIntent::Stop);
    it.wait("the chat takes over after the stop", |tab| {
        tab.terminal().is_none() && idle(tab)
    });
}

#[test]
#[ignore = "uses the real Claude Code"]
fn claude() {
    start("claude_in_a_private_home");
}

#[test]
fn claude_in_a_private_home() {
    if std::env::var_os(REAL_HOME).is_none() || start("claude_in_a_private_home") {
        return;
    }
    let mut it = Tab::open(CLAUDE_CODE, "claude", &[(".claude", ".claude")]);
    there_and_back(&mut it, Some("haiku"), |id| {
        assert_eq!(id.len(), 36);
        let data = Path::new(&std::env::var_os(REAL_HOME).unwrap()).join(".claude");
        for project in fs::read_dir(data.join("projects")).unwrap().flatten() {
            let _ = fs::remove_file(project.path().join(format!("{id}.jsonl")));
            let _ = fs::remove_dir_all(project.path().join(id));
        }
        for kind in ["file-history", "session-env"] {
            let _ = fs::remove_dir_all(data.join(kind).join(id));
        }
    });
}

#[test]
#[ignore = "uses the real OpenCode, and starts its service when none runs"]
fn opencode() {
    start("opencode_in_a_private_home");
}

#[test]
fn opencode_in_a_private_home() {
    if std::env::var_os(REAL_HOME).is_none() || start("opencode_in_a_private_home") {
        return;
    }
    let state = (".local/state/opencode", "state/opencode");
    let mut it = Tab::open(OPENCODE, "opencode", &[state]);
    there_and_back(&mut it, None, |id| {
        assert!(id.starts_with("ses_"));
        let removed = std::process::Command::new("opencode")
            .args(["session", "delete", id])
            .output()
            .unwrap();
        println!("removed: {}", removed.status);
    });
}
