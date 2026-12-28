//! The MCP servers beside the message field (CV-18), and when a message was
//! (CV-19).

use made_chat::{Kept, OwnFunctions, Reason, Server, ServerState, Servers, Switch};
use std::time::SystemTime;

use super::*;

const COMMANDS: [made_chat::OwnCommand; 1] = [made_chat::OwnCommand {
    function: made_chat::Function::Servers,
    name: "mcp",
    aliases: &[],
    takes_name: false,
}];

fn server(name: &str, state: ServerState) -> Server {
    let mut server = Server::new(name, state);
    server.can_reconnect = state == ServerState::Failed;
    server
}

/// The servers of an agent that tells everything.
pub(super) fn told(kept: Option<Kept>) -> Event {
    let with = |name: &str, tools| {
        let mut server = server(name, ServerState::Connected);
        server.tools = Some(tools);
        server
    };
    let mut figma = server("figma", ServerState::Failed);
    figma.error = Some("Connection closed".into());
    Event::Servers(Servers {
        list: vec![
            with("sentry", 12),
            with("context7", 2),
            with("github", 41),
            with("clock", 1),
            figma,
            server("notion", ServerState::NeedsSignIn),
            server("postgres", ServerState::Connecting),
            server("playwright", ServerState::Off),
        ],
        switch: kept.map(|kept| Switch { kept }),
    })
}

/// Those of an agent that tells only what is turned on.
pub(super) fn plain() -> Event {
    let mut postgres = server("postgres", ServerState::Off);
    postgres.after_reopening = true;
    Event::Servers(Servers {
        list: vec![
            server("github", ServerState::On),
            server("linear", ServerState::On),
            postgres,
        ],
        switch: Some(Switch {
            kept: Kept::Everywhere,
        }),
    })
}

fn bench(servers: Event) -> Bench {
    let mut bench = Bench::with(Vec::new());
    bench.say(servers);
    bench.frames(2);
    bench
}

fn wants(bench: &Bench) -> Vec<&ChatIntent> {
    let intents = bench.intents.iter();
    let about = |intent: &&ChatIntent| {
        matches!(
            intent,
            ChatIntent::ListServers
                | ChatIntent::SwitchServer { .. }
                | ChatIntent::ReconnectServer(_)
                | ChatIntent::Reopen
        )
    };
    intents.filter(about).collect()
}

#[test]
fn the_control_tells_how_many_are_connected_and_what_is_wrong() {
    let bench = bench(told(Some(Kept::Project)));
    let control = bench.control("MCP servers").unwrap();
    assert_eq!(control.name, "MCP servers: 4 of 8 connected, one failed");
    bench.at("4");
}

#[test]
fn an_agent_without_servers_has_no_control_until_its_command_asks() {
    let mut bench = bench(Event::Servers(Servers {
        list: Vec::new(),
        switch: None,
    }));
    assert!(bench.control("MCP servers").is_none());
    let mut capabilities = capabilities();
    capabilities.own = OwnFunctions {
        commands: &COMMANDS,
        ..OwnFunctions::default()
    };
    bench.say(Event::Opened(Opened {
        conversation: None,
        version: None,
        capabilities,
    }));
    bench.enter();
    bench.write("/mcp ");
    bench.key(Key::Enter);
    bench.frames(3);
    assert!(bench.has("None is set up for this agent."));
    assert!(bench
        .intents
        .iter()
        .all(|intent| !matches!(intent, ChatIntent::Send(_))));
}

#[test]
fn a_server_is_turned_off_and_on_in_the_agent() {
    let mut bench = bench(told(Some(Kept::Project)));
    bench.press("MCP servers");
    assert!(matches!(wants(&bench)[..], [ChatIntent::ListServers]));
    for text in [
        "12 tools",
        "1 tool",
        "Failed",
        "Sign-in needed",
        "Connecting…",
        "Off",
    ] {
        bench.at(text);
    }
    bench.at("Agent keeps this for the whole project");

    bench.press("github, 41 tools");
    assert!(matches!(
        wants(&bench)[..],
        [_, ChatIntent::SwitchServer { server, on: false }] if server.as_str() == "github"
    ));
    bench.at("Turning off…");
    // It is not asked again before the agent answered.
    bench.press("github, ");
    assert_eq!(
        bench
            .taken()
            .iter()
            .filter(|action| matches!(action, Action::SwitchServer { .. }))
            .count(),
        1
    );

    bench.say(Event::ServerRefused {
        server: "github".into(),
        error: Reason::Refused.into(),
    });
    bench.frames(2);
    bench.at("github not changed.");
    bench.at("41 tools");

    bench.press("playwright, Off");
    assert!(matches!(
        wants(&bench).last(),
        Some(ChatIntent::SwitchServer { server, on: true }) if server.as_str() == "playwright"
    ));
    bench.at("Turning on…");
}

#[test]
fn one_that_failed_is_connected_again() {
    let mut bench = bench(told(Some(Kept::Project)));
    bench.press("MCP servers");
    bench.press("Reconnect figma");
    assert!(matches!(
        wants(&bench).last(),
        Some(ChatIntent::ReconnectServer(server)) if server.as_str() == "figma"
    ));
    assert!(bench.control("Reconnect figma").is_none());
}

#[test]
fn an_agent_that_lets_nobody_switch_only_shows_them() {
    let mut bench = bench(told(None));
    bench.press("MCP servers");
    bench.at("12 tools");
    assert!(bench.control("github, ").is_none());
}

#[test]
fn a_change_that_waits_offers_to_reopen_when_nothing_would_stop() {
    let mut bench = bench(plain());
    bench.press("MCP servers: 2 of 3 on");
    bench.at("Saved in Agent's settings, for all conversations");
    bench.say(Event::Activity(Activity::Working));
    bench.frames(2);
    bench.at("once the agent has finished");
    assert!(bench.control("Reopen").is_none());
    bench.say(Event::Activity(Activity::Idle(Outcome::None)));
    bench.frames(2);
    bench.press("Reopen");
    assert!(matches!(wants(&bench).last(), Some(ChatIntent::Reopen)));
}

#[test]
fn the_keyboard_reaches_the_switches_and_escape_closes() {
    let mut bench = bench(told(Some(Kept::UntilRestart)));
    bench.press("MCP servers");
    bench.frames(3);
    assert_eq!(bench.focused_name(), "sentry, 12 tools");
    bench.key(Key::Space);
    assert!(matches!(
        wants(&bench).last(),
        Some(ChatIntent::SwitchServer { on: false, .. })
    ));
    bench.key(Key::Tab);
    assert_eq!(bench.focused_name(), "context7, 2 tools");
    bench.key(Key::Escape);
    bench.frames(2);
    assert!(!bench.has("Sign-in needed"));
    bench.assert_idle();
}

fn ago(seconds: u64) -> Option<SystemTime> {
    SystemTime::now().checked_sub(Duration::from_secs(seconds))
}

pub(super) fn dated() -> Vec<Item> {
    vec![
        user("u1", "How large may the cache get?").at(ago(3 * 3600)),
        answer("a1", "I look at the limit first.", ItemState::Done).at(ago(3 * 3600 - 12)),
        answer("a2", "It holds 40 items.", ItemState::Done).at(ago(3 * 3600 - 48)),
        user("u2", "And how old?").at(ago(50)),
        answer("a3", "Ten minutes.", ItemState::Done),
    ]
}

#[test]
fn a_message_tells_when_it_was_while_it_is_pointed_at() {
    let mut bench = Bench::with(dated());
    assert!(!bench.has(" ago"));
    let point = |bench: &mut Bench, text: &str| {
        let at = bench.at(text).center();
        bench.frame(vec![egui::Event::PointerMoved(at)]);
        bench.frames(2);
    };
    point(&mut bench, "How large may the cache get?");
    bench.at(" · 3 h ago");
    assert!(!bench.has("took"));
    point(&mut bench, "I look at the limit first.");
    bench.at(" · 2 h 59 min ago");
    assert!(!bench.has("took"), "another answer follows");
    point(&mut bench, "It holds 40 items.");
    bench.at(" · 2 h 59 min ago · took 48 s");
    // Nobody knows when these were.
    point(&mut bench, "Ten minutes.");
    assert!(!bench.has(" ago"));
}
