//! The headless model of the Open workspace screen's sessions side.

use jiff::tz::{Offset, TimeZone};
use made_app::integrations::PRODUCT;
use made_app::open_workspace::HostId;
use made_app::recent_sessions::{
    age_text, full_time, Availability, ListState, RecentSessions, SessionKey,
};
use made_remote::protocol::AuthorityId;
use made_remote::sessions::{
    DirectoryState, SessionList, SessionProgram, SessionRecord, SourceFailure,
};

const NOW: i64 = 1_790_000_000_000;
const MINUTE: i64 = 60_000;

fn record(program: SessionProgram, id: &str, title: &str, minutes: i64) -> SessionRecord {
    SessionRecord {
        program,
        id: id.to_owned(),
        title: Some(title.to_owned()),
        directory: "/home/me/repos/made".to_owned(),
        directory_state: DirectoryState::Ready,
        branch: Some("main".to_owned()),
        created_ms: None,
        updated_ms: NOW - minutes * MINUTE,
    }
}

fn list(records: Vec<SessionRecord>) -> SessionList {
    SessionList {
        now_ms: NOW,
        home: Some("/home/me".to_owned()),
        records,
        truncated: false,
        failures: Vec::new(),
    }
}

fn ready() -> Availability {
    Availability::Ready(vec![SessionProgram::Claude, SessionProgram::Codex])
}

fn loaded(records: Vec<SessionRecord>) -> RecentSessions {
    let mut sessions = RecentSessions::new(PRODUCT);
    sessions.follow(HostId::Local, ready());
    assert!(sessions.take_read().is_some());
    sessions.apply(Some(list(records)), NOW);
    sessions
}

fn ids(sessions: &RecentSessions) -> Vec<String> {
    (0..sessions.len())
        .map(|index| sessions.row(index).unwrap().key.id.clone())
        .collect()
}

#[test]
fn programs_merge_newest_first_with_the_home_shortened() {
    let mut sessions = loaded(vec![
        record(SessionProgram::Claude, "old", "Old", 90),
        record(SessionProgram::Codex, "new", "New", 1),
        record(SessionProgram::Claude, "mid", "Mid", 30),
    ]);
    assert_eq!(ids(&sessions), ["new", "mid", "old"]);
    let row = sessions.row(0).unwrap();
    assert_eq!(row.folder, "~/repos/made");
    assert_eq!(row.tui.descriptor().label, "Codex");
    let description = row.description();
    for part in ["Codex", "New", "/home/me/repos/made", "main"] {
        assert!(description.contains(part), "{description}");
    }
    sessions.refresh();
    assert_eq!(
        sessions.state(),
        ListState::Rows,
        "a refresh keeps the rows"
    );
}

#[test]
fn ages_follow_this_computers_clock_when_the_hosts_is_wrong() {
    let mut sessions = RecentSessions::new(PRODUCT);
    sessions.follow(HostId::Local, ready());
    sessions.take_read();
    let mut skewed = list(vec![record(SessionProgram::Codex, "a", "A", 5)]);
    let hour = 60 * MINUTE;
    skewed.now_ms += hour;
    skewed.records[0].updated_ms += hour;
    sessions.apply(Some(skewed), NOW);
    let row = sessions.row(0).unwrap();
    assert_eq!(age_text(row.updated_ms, NOW, &TimeZone::UTC), "5m");
}

#[test]
fn ages_read_naturally() {
    let zone = TimeZone::fixed(Offset::constant(-3));
    let at = |text: &str| text.parse::<jiff::Timestamp>().unwrap().as_millisecond();
    let now = at("2026-12-22T12:00:00Z");
    for (then, text) in [
        ("2026-12-22T11:59:40Z", "now"),
        ("2026-12-22T12:03:00Z", "now"),
        ("2026-12-22T11:55:00Z", "5m"),
        ("2026-12-21T13:00:00Z", "23h"),
        ("2026-12-19T12:00:00Z", "3d"),
        ("2026-11-12T12:00:00Z", "Nov 12"),
        ("2025-10-22T12:00:00Z", "Oct 22, 2025"),
        // Local days, not UTC ones.
        ("2026-01-01T02:00:00Z", "Dec 31, 2025"),
    ] {
        assert_eq!(age_text(at(then), now, &zone), text, "{then}");
    }
    assert_eq!(
        full_time(at("2026-11-12T12:30:00Z"), &zone),
        "Nov 12, 2026, 09:30"
    );
}

#[test]
fn every_word_of_the_filter_matches_any_field() {
    let mut other = record(SessionProgram::Codex, "b", "Write docs", 2);
    other.directory = "/srv/site".to_owned();
    other.branch = Some("feat/pages".to_owned());
    let mut sessions = loaded(vec![
        record(SessionProgram::Codex, "a", "Fix the build", 1),
        other,
        record(SessionProgram::Claude, "c", "Fix the build", 3),
    ]);
    for (filter, expected) in [
        ("made codex", vec!["a"]),
        ("CODEX", vec!["a", "b"]),
        ("pages", vec!["b"]),
        ("  fix   claude ", vec!["c"]),
        ("", vec!["a", "b", "c"]),
    ] {
        sessions.set_filter(filter);
        assert_eq!(ids(&sessions), expected, "{filter:?}");
    }
    sessions.set_filter("nothing here");
    assert_eq!(sessions.state(), ListState::NoMatch);
    assert_eq!(
        sessions.state_text().unwrap(),
        "No sessions match “nothing here”"
    );
}

#[test]
fn the_states_say_what_the_host_can_do() {
    let mut sessions = RecentSessions::new(PRODUCT);
    let text = |sessions: &RecentSessions| sessions.state_text().unwrap();
    for (availability, expected) in [
        (Availability::Detecting, "Looking for agents…"),
        (
            Availability::NotConnected,
            "Connect to this host to see its sessions",
        ),
        (Availability::Connecting, "Connecting…"),
        (
            Availability::NeedsHelper,
            "Sessions need Made's helper on this host",
        ),
        (
            Availability::UpdateHelper,
            "Update Made's helper on this host to see its sessions",
        ),
    ] {
        sessions.follow(HostId::Local, availability);
        assert_eq!(text(&sessions), expected);
        assert!(sessions.take_read().is_none());
        assert!(!sessions.can_refresh());
        assert!(sessions.is_offered());
    }
    sessions.follow(HostId::Local, Availability::NoAgents);
    assert!(!sessions.is_offered());
    assert!(sessions.take_read().is_none());
    sessions.follow(HostId::Local, ready());
    assert_eq!(text(&sessions), "Loading sessions…");
    sessions.take_read();
    sessions.apply(Some(list(Vec::new())), NOW);
    assert_eq!(text(&sessions), "No recent sessions");
}

#[test]
fn failed_programs_are_named_beside_the_others_rows() {
    let mut sessions = RecentSessions::new(PRODUCT);
    sessions.follow(HostId::Local, ready());
    sessions.take_read();
    let mut partial = list(vec![record(SessionProgram::Claude, "a", "A", 1)]);
    partial.failures = vec![(SessionProgram::Codex, SourceFailure::UnrecognizedFormat)];
    sessions.apply(Some(partial), NOW);
    assert_eq!(sessions.state(), ListState::Rows);
    assert_eq!(
        sessions.failure_text().unwrap(),
        "Could not read sessions from Codex"
    );
    assert!(sessions.failure_reasons().starts_with("Codex: "));

    sessions.refresh();
    sessions.take_read();
    sessions.apply(None, NOW);
    assert_eq!(sessions.state(), ListState::Failed);
    assert_eq!(sessions.state_text(), None);
    assert_eq!(
        sessions.failure_text().unwrap(),
        "Could not read sessions from Claude Code and Codex"
    );
}

#[test]
fn one_read_runs_at_a_time_and_follows_new_programs() {
    let mut sessions = RecentSessions::new(PRODUCT);
    sessions.follow(HostId::Local, ready());
    assert!(sessions.take_read().is_some());
    assert!(sessions.take_read().is_none());
    sessions.refresh();
    sessions.apply(Some(list(Vec::new())), NOW);
    assert!(
        sessions.take_read().is_none(),
        "Refresh during a read is that read"
    );
    sessions.follow(HostId::Local, ready());
    assert!(sessions.take_read().is_none(), "nothing changed");
    sessions.follow(
        HostId::Local,
        Availability::Ready(vec![SessionProgram::Grok]),
    );
    assert_eq!(sessions.take_read(), Some(vec![SessionProgram::Grok]));
}

#[test]
fn another_host_drops_the_list_and_its_late_answer() {
    let mut sessions = loaded(vec![record(SessionProgram::Codex, "a", "A", 1)]);
    sessions.refresh();
    sessions.take_read();
    let server = HostId::Ssh(AuthorityId([7; 16]));
    sessions.follow(server, Availability::Connecting);
    assert!(sessions.is_empty());
    sessions.apply(
        Some(list(vec![record(SessionProgram::Codex, "a", "A", 1)])),
        NOW,
    );
    assert!(sessions.is_empty());
    assert_eq!(sessions.state(), ListState::Connecting);
}

#[test]
fn the_selection_stays_on_its_session() {
    let mut sessions = loaded(vec![
        record(SessionProgram::Codex, "a", "Apple", 1),
        record(SessionProgram::Codex, "b", "Banana", 2),
        record(SessionProgram::Codex, "c", "Cherry", 3),
    ]);
    sessions.move_selection(1);
    assert_eq!(sessions.selection(), Some(0));
    sessions.move_selection(1);
    assert_eq!(sessions.take_reveal(), Some(1));
    assert_eq!(sessions.take_reveal(), None);

    sessions.refresh();
    sessions.take_read();
    sessions.apply(
        Some(list(vec![
            record(SessionProgram::Codex, "new", "New", 0),
            record(SessionProgram::Codex, "a", "Apple", 1),
            record(SessionProgram::Codex, "b", "Banana", 2),
        ])),
        NOW,
    );
    let selected = sessions.selection().unwrap();
    assert_eq!(
        sessions.row(selected).unwrap().key,
        SessionKey {
            program: SessionProgram::Codex,
            id: "b".to_owned()
        }
    );
    sessions.move_selection(100);
    assert_eq!(sessions.selection(), Some(2));
    sessions.set_filter("apple");
    assert_eq!(sessions.selection(), None);
}

#[test]
fn list_text_stays_out_of_debug_output() {
    let sessions = loaded(vec![record(SessionProgram::Codex, "a", "SECRET", 1)]);
    let shown = format!("{sessions:?} {:?}", sessions.row(0).unwrap());
    assert!(!shown.contains("SECRET") && !shown.contains("/home/me"));
}

#[test]
fn a_refresh_stays_on_the_session_the_list_was_scrolled_to() {
    let many = |first: i64| {
        (first..30)
            .map(|age| record(SessionProgram::Codex, &format!("s{age}"), "Title", age + 10))
            .collect::<Vec<_>>()
    };
    let mut sessions = loaded(many(2));
    assert_eq!(
        sessions.take_scroll_jump(),
        Some(0.0),
        "a new list is at its top"
    );
    sessions.set_scroll_position(4.5);
    let refresh = |sessions: &mut RecentSessions, records| {
        sessions.refresh();
        sessions.take_read();
        sessions.apply(Some(list(records)), NOW);
    };
    refresh(&mut sessions, many(0));
    assert_eq!(sessions.take_scroll_jump(), Some(6.5), "two newer sessions");
    sessions.set_scroll_position(0.0);
    refresh(&mut sessions, many(-2));
    assert_eq!(sessions.take_scroll_jump(), None, "the top stays the top");
    sessions.set_scroll_position(3.0);
    sessions.set_filter("title");
    assert_eq!(sessions.take_scroll_jump(), Some(0.0));
}

#[test]
fn a_hostile_folder_is_shown_clean_and_kept_as_stored() {
    let mut hostile = record(SessionProgram::Codex, "one", "Title", 1);
    hostile.directory = "/srv/\u{202e}gpj\nClaude Code: other".to_owned();
    let sessions = loaded(vec![hostile.clone()]);
    let row = sessions.row(0).unwrap();
    assert_eq!(row.folder, "/srv/gpj Claude Code: other");
    assert!(row
        .description()
        .contains("\n/srv/gpj Claude Code: other\n"));
    assert_eq!(row.directory, hostile.directory, "the session starts there");
}
