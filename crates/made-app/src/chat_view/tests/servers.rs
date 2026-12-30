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
    let list = vec![
        with("sentry", 12),
        with("context7", 2),
        with("github", 41),
        with("clock", 1),
        figma,
        server("notion", ServerState::NeedsSignIn),
        server("postgres", ServerState::Connecting),
        server("playwright", ServerState::Off),
    ];
    Event::Servers(Servers::new(list, kept.map(|kept| Switch { kept })))
}

/// Those of an agent that tells only what is turned on.
pub(super) fn plain() -> Event {
    let mut postgres = server("postgres", ServerState::Off);
    postgres.after_reopening = true;
    let list = vec![
        server("github", ServerState::On),
        server("linear", ServerState::On),
        postgres,
    ];
    let kept = Kept::Everywhere;
    Event::Servers(Servers::new(list, Some(Switch { kept })))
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
    let mut bench = bench(Event::Servers(Servers::new(Vec::new(), None)));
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
    assert_eq!(bench.focused_name(), "figma, Connecting…");
}

#[test]
fn an_agent_that_lets_nobody_switch_only_shows_them() {
    let mut bench = bench(told(None));
    bench.press("MCP servers");
    bench.at("12 tools");
    let row = bench.control("github, ").expect("to be read");
    assert_eq!(row.role, accesskit::Role::ListItem, "no switch");
    assert!(!bench
        .controls
        .iter()
        .any(|it| it.role == accesskit::Role::Switch));
}

#[test]
fn a_list_without_switches_is_read_and_scrolled_with_the_keyboard() {
    let list = (1..=14).map(|at| server(&format!("s{at}"), ServerState::Connected));
    let mut bench = Bench::with(Vec::new());
    bench.size = egui::vec2(420.0, 442.0);
    bench.say(Event::Servers(Servers::new(list.collect(), None)));
    bench.frames(2);
    bench.press("MCP servers");
    bench.frames(3);
    assert_eq!(bench.focused_name(), "s1, Connected");
    for _ in 1..14 {
        bench.key(Key::Tab);
    }
    bench.frames(3);
    assert_eq!(bench.focused_name(), "s14, Connected");
    let row = bench.at("s14");
    let button = bench.control("MCP servers").unwrap().rect;
    assert!(row.bottom() < button.top(), "it came on screen: {row:?}");
    bench.key(Key::Escape);
    bench.frames(2);
    assert_eq!(bench.focused_name(), "MCP servers: 14 of 14 connected");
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
    let task = made_chat::Task::new("t", made_chat::TaskKind::Command("sleep 9".into()), "Watch");
    bench.say(Event::Task(task.clone()));
    bench.frames(2);
    assert!(bench.control("Reopen").is_none(), "a command runs");
    bench.say(Event::Task(made_chat::Task {
        state: made_chat::TaskState::Done,
        ..task
    }));
    bench.frames(2);
    bench.press("Reopen");
    assert!(matches!(wants(&bench).last(), Some(ChatIntent::Reopen)));
}

#[test]
fn the_keyboard_reaches_the_switches_and_escape_closes() {
    let mut bench = bench(told(Some(Kept::UntilRestart)));
    bench.press("MCP servers");
    bench.at("For this folder, until Agent restarts");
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
    // It changes nothing until the words do.
    bench.frames(60);
    assert!(bench.delay > Duration::from_secs(1), "{:?}", bench.delay);
    // Nobody knows when these were.
    point(&mut bench, "Ten minutes.");
    assert!(!bench.has(" ago"));
}

#[test]
fn the_copy_control_shows_with_the_time_of_the_last_answer() {
    let mut bench = Bench::with(dated());
    let copy = |bench: &Bench| {
        let below = bench.at("It holds 40 items.").bottom();
        let controls = bench.controls.iter();
        let copies = controls.filter(|control| control.name == "Copy answer");
        let places = copies.map(|copy| copy.rect);
        let places = places.filter(|place| place.top() >= below);
        let first = places.min_by(|one, other| one.top().total_cmp(&other.top()));
        first.unwrap()
    };
    let drawn = |bench: &Bench, place: Rect| {
        let mut shapes = bench.drawing.iter().flatten();
        shapes.any(|clipped| {
            let rect = clipped.shape.visual_bounding_rect();
            rect.is_positive() && place.contains_rect(rect)
        })
    };
    bench.drawing = Some(Vec::new());
    bench.frames(2);
    let place = copy(&bench);
    assert!(!drawn(&bench, place), "nobody points at it");
    let at = bench.at("It holds 40 items.").center();
    bench.frame(vec![egui::Event::PointerMoved(at)]);
    bench.frames(2);
    assert_eq!(copy(&bench), place, "nothing moves");
    assert!(drawn(&bench, place));
    bench.at("took 48 s");
    bench.frame(vec![egui::Event::PointerGone]);
    bench.frames(2);
    assert!(!drawn(&bench, place));
    assert!(!bench.has("took"));
}

#[test]
fn how_long_it_took_shows_at_the_last_answer_only() {
    let mut tool = call(
        "c",
        Tool::new(ToolUse::Other("look".into())),
        ItemState::Done,
    );
    tool.at = ago(100);
    let items = vec![
        user("u", "Look at it").at(ago(200)),
        answer("a1", "I look at it.", ItemState::Done).at(ago(150)),
        tool,
    ];
    let mut bench = Bench::with(items);
    let point = |bench: &mut Bench| {
        let at = bench.at("I look at it.").center();
        bench.frame(vec![egui::Event::PointerMoved(at)]);
        bench.frames(2);
    };
    bench.say(Event::Activity(Activity::Working));
    point(&mut bench);
    bench.at("2 min ago");
    assert!(!bench.has("took"), "more may come");
    bench.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    point(&mut bench);
    bench.at("took 50 s");
}

#[test]
fn the_line_tells_how_an_answer_was_made() {
    let made = |effort: Option<&str>, written| made_chat::Made {
        model: Some("Opus 5.6".into()),
        effort: effort.map(Into::into),
        written,
    };
    let mut tool = call(
        "c",
        Tool::new(ToolUse::Other("look".into())),
        ItemState::Done,
    );
    tool.at = ago(100);
    tool.made = Some(made(Some("medium"), Some((300, Duration::from_secs(4)))));
    let mut last = answer("a1", "That is it.", ItemState::Done).at(ago(90));
    last.made = Some(made(Some("medium"), Some((100, Duration::from_secs(1)))));
    let mut bench = Bench::with(vec![user("u", "Look").at(ago(200)), tool, last]);
    let point = |bench: &mut Bench| {
        let at = bench.at("That is it.").center();
        bench.frame(vec![egui::Event::PointerMoved(at)]);
        bench.frames(2);
    };
    point(&mut bench);
    bench.at("took 1 min · Opus 5.6 · Medium · 80 tokens/s");

    let mut last = answer("a1", "That is it.", ItemState::Done).at(ago(90));
    last.made = Some(made(None, None));
    let mut bench = Bench::with(vec![user("u", "Look").at(ago(200)), last]);
    point(&mut bench);
    let line = bench
        .texts
        .iter()
        .find(|text| text.text.contains("took"))
        .unwrap();
    assert!(line.text.ends_with(" · Opus 5.6"), "{}", line.text);
}

#[test]
fn a_time_covers_no_text() {
    let long = "The cache holds the items that were used last and drops the oldest. ".repeat(8);
    let mut bench = Bench::with(vec![
        user("u", "Tell").at(ago(200)),
        answer("a1", &long, ItemState::Done).at(ago(150)),
        answer("a2", "That is all.", ItemState::Done).at(ago(100)),
    ]);
    let first = bench.at("The cache holds");
    bench.frame(vec![egui::Event::PointerMoved(first.center())]);
    bench.frames(2);
    let time = bench.at("2 min ago");
    let texts = bench
        .texts
        .iter()
        .filter(|text| !text.text.contains(" ago"));
    for text in texts {
        let over = text.rect.shrink(1.0).intersects(time.shrink(1.0));
        assert!(!over, "{:?} over {:?}", time, text.text);
    }
}
