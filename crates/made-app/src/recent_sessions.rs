//! Recent sessions of the Open workspace screen: one merged list of the stored
//! sessions of the agent programs detected on the selected host.
//!
//! The model is headless and holds list data in memory only, for as long as the
//! screen that owns it. It never reads anything itself: the app asks it for a
//! read ([`RecentSessions::take_read`]) and hands the answer back.

use std::sync::mpsc::Receiver;
use std::sync::Arc;

use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use made_platform::Platform;
use made_remote::sessions::{
    delete_session, read_sessions, DirectoryState, SessionDeletion, SessionList, SessionProgram,
    SourceFailure, MAX_SESSIONS,
};

use crate::integrations::{IntegrationList, IntegrationRef};
use crate::open_workspace::HostId;
use crate::sanitize::sanitize_display;
use crate::wake::AppWake;

/// What a session without any title is called.
const UNTITLED: &str = "Untitled session";

/// Whether the selected host can list sessions now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    /// Program detection on the host has not finished.
    Detecting,
    /// Detection finished and found no program with sessions.
    NoAgents,
    /// These programs can be read.
    Ready(Vec<SessionProgram>),
    /// The SSH host is not connected.
    NotConnected,
    /// The SSH host is connecting.
    Connecting,
    /// The SSH host is reachable but Made's helper is not there.
    NeedsHelper,
    /// The SSH host has another helper than this Made needs.
    UpdateHelper,
}

/// What the list area shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListState {
    /// A first read runs.
    Loading,
    /// The visible rows.
    Rows,
    /// Every read succeeded and found none.
    Empty,
    /// The filter matches no loaded session.
    NoMatch,
    /// No program could be read; the failure line says which.
    Failed,
    /// Program detection runs.
    Detecting,
    /// No program with sessions is on the host.
    NoAgents,
    /// The SSH host is not connected.
    NotConnected,
    /// The SSH host is connecting.
    Connecting,
    /// Made's helper is not on the SSH host.
    NeedsHelper,
    /// Made's helper on the SSH host must be updated.
    UpdateHelper,
}

/// A session's identity on its host.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionKey {
    /// The program that owns it.
    pub program: SessionProgram,
    /// Its identifier there.
    pub id: String,
}

/// One session as the list shows it. Text is already sanitized.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionRow {
    /// Identity on the host.
    pub key: SessionKey,
    /// The integration it opens with: its mark and label.
    pub tui: IntegrationRef,
    /// The full title.
    pub title: String,
    /// The full folder path on the host.
    pub directory: String,
    /// The folder with the host user's home shortened to `~`.
    pub folder: String,
    /// The branch the program recorded.
    pub branch: Option<String>,
    /// Whether the folder could be used when the list was read.
    pub directory_state: DirectoryState,
    /// Last activity in this computer's clock, in Unix milliseconds.
    pub updated_ms: i64,
    /// Lowercase text the filter matches.
    haystack: String,
}

impl std::fmt::Debug for SessionRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionRow")
            .field("program", &self.key.program)
            .finish_non_exhaustive()
    }
}

impl SessionRow {
    /// Why the row cannot be opened.
    pub fn problem(&self) -> Option<&'static str> {
        match self.directory_state {
            DirectoryState::Ready => None,
            DirectoryState::Missing => Some("Folder not found"),
            DirectoryState::Unreadable => Some("Folder is not readable"),
        }
    }

    /// Everything the row stands for, for its tooltip and accessible name.
    pub fn description(&self) -> String {
        let directory = sanitize_display(&self.directory, usize::MAX);
        let mut lines = vec![
            format!("{}: {}", self.tui.descriptor().label, self.title),
            directory,
        ];
        if let Some(branch) = &self.branch {
            lines.push(format!("Branch {branch}"));
        }
        if let Some(problem) = self.problem() {
            lines.push(problem.to_owned());
        }
        lines.push(full_time(self.updated_ms, &TimeZone::system()));
        lines.join("\n")
    }
}

/// The sessions side of one Open workspace screen.
pub struct RecentSessions {
    integrations: IntegrationList,
    host: Option<HostId>,
    availability: Availability,
    rows: Arc<Vec<SessionRow>>,
    visible: Vec<usize>,
    /// A list for this host was applied.
    loaded: bool,
    /// A read is running.
    reading: bool,
    /// A read is due once none runs.
    due: bool,
    /// Sessions deleted since the running read started, which may still have
    /// seen them.
    deleted: Vec<SessionKey>,
    truncated: bool,
    failures: Vec<(IntegrationRef, SourceFailure)>,
    filter: String,
    selected: Option<SessionKey>,
    /// The selection moved and must be scrolled into view.
    reveal: bool,
    /// Scroll position in rows.
    scroll: f32,
    /// The position changed here and the list must follow.
    jump: bool,
}

impl std::fmt::Debug for RecentSessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecentSessions")
            .field("state", &self.state())
            .field("rows", &self.rows.len())
            .field("reading", &self.reading)
            .finish_non_exhaustive()
    }
}

impl RecentSessions {
    /// An empty side over the app's integrations.
    pub fn new(integrations: IntegrationList) -> Self {
        Self {
            integrations,
            host: None,
            availability: Availability::Detecting,
            rows: Arc::default(),
            visible: Vec::new(),
            loaded: false,
            reading: false,
            due: false,
            deleted: Vec::new(),
            truncated: false,
            failures: Vec::new(),
            filter: String::new(),
            selected: None,
            reveal: false,
            scroll: 0.0,
            jump: true,
        }
    }

    /// Follow the selected host and what it can list. Another host, or a host
    /// that stops being readable, drops the list and the running read; a host
    /// that becomes readable, or gains or loses a program, is read.
    pub fn follow(&mut self, host: HostId, availability: Availability) {
        if self.host != Some(host) {
            self.host = Some(host);
            self.forget();
            self.availability = Availability::Detecting;
        }
        if self.availability == availability {
            return;
        }
        match availability {
            Availability::Ready(_) => self.due = true,
            _ => self.forget(),
        }
        self.availability = availability;
    }

    /// What is known about `host`, when it is the one followed.
    pub(crate) fn availability(&self, host: HostId) -> Option<&Availability> {
        (self.host == Some(host)).then_some(&self.availability)
    }

    fn forget(&mut self) {
        self.rows = Arc::default();
        self.visible.clear();
        self.loaded = false;
        self.reading = false;
        self.due = false;
        self.deleted.clear();
        self.truncated = false;
        self.failures.clear();
        self.selected = None;
        self.scroll_to(0.0);
    }

    /// Read again; the present rows stay until the answer. Does nothing while
    /// a read runs.
    pub fn refresh(&mut self) {
        self.due |= self.can_refresh();
    }

    /// Read again even when a read runs, whose answer may already be old.
    pub(crate) fn read_again(&mut self) {
        self.due |= matches!(self.availability, Availability::Ready(_));
    }

    /// Whether there is a sessions side: not on a host known to have no
    /// program with sessions.
    pub fn is_offered(&self) -> bool {
        self.availability != Availability::NoAgents
    }

    /// Take the deleted session `key` out of the list. When it was selected,
    /// the row that takes its place is.
    pub(crate) fn remove(&mut self, key: &SessionKey) {
        let selected = self
            .selection()
            .filter(|_| self.selected.as_ref() == Some(key));
        Arc::make_mut(&mut self.rows).retain(|row| row.key != *key);
        if self.reading {
            self.deleted.push(key.clone());
        }
        self.refilter();
        if let Some(index) = selected {
            self.select(index);
        }
    }

    /// Whether Refresh does something now.
    pub fn can_refresh(&self) -> bool {
        matches!(self.availability, Availability::Ready(_)) && !self.reading
    }

    /// Whether a read is running.
    pub fn is_reading(&self) -> bool {
        self.reading
    }

    /// The programs to read now, at most once per read that is due. The caller
    /// starts it and answers with [`Self::apply`].
    pub fn take_read(&mut self) -> Option<Vec<SessionProgram>> {
        let Availability::Ready(programs) = &self.availability else {
            return None;
        };
        if !self.due || self.reading {
            return None;
        }
        self.due = false;
        self.deleted.clear();
        self.reading = true;
        Some(programs.clone())
    }

    /// Take the answer of the running read; `None` when no usable list came
    /// back. An answer nobody waits for is dropped. `now_ms` is this
    /// computer's clock, which ages are measured against.
    pub fn apply(&mut self, list: Option<SessionList>, now_ms: i64) {
        if !self.reading {
            return;
        }
        self.reading = false;
        self.loaded = true;
        let Availability::Ready(programs) = &self.availability else {
            return;
        };
        let Some(list) = list else {
            self.rows = Arc::default();
            self.truncated = false;
            self.failures = programs
                .iter()
                .filter_map(|program| {
                    Some((self.integration(*program)?, SourceFailure::Unreadable))
                })
                .collect();
            self.refilter();
            return;
        };
        let skew = now_ms.saturating_sub(list.now_ms);
        let mut rows: Vec<SessionRow> = list
            .records
            .into_iter()
            .filter(|record| programs.contains(&record.program))
            .filter(|record| {
                !self
                    .deleted
                    .iter()
                    .any(|key| key.program == record.program && key.id == record.id)
            })
            .filter_map(|record| {
                let tui = self.integration(record.program)?;
                // The folder is the only text the host sends as stored, because
                // the session starts in it.
                let folder = sanitize_display(
                    &shorten_home(&record.directory, list.home.as_deref()),
                    usize::MAX,
                );
                let title = record.title.unwrap_or_else(|| UNTITLED.to_owned());
                let haystack = [
                    title.as_str(),
                    folder.as_str(),
                    record.directory.as_str(),
                    record.branch.as_deref().unwrap_or_default(),
                    tui.descriptor().label,
                ]
                .join("\n")
                .to_lowercase();
                Some(SessionRow {
                    key: SessionKey {
                        program: record.program,
                        id: record.id,
                    },
                    tui,
                    title,
                    directory: record.directory,
                    folder,
                    branch: record.branch,
                    directory_state: record.directory_state,
                    updated_ms: record.updated_ms.saturating_add(skew),
                    haystack,
                })
            })
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.updated_ms));
        rows.truncate(MAX_SESSIONS);
        let top = self.scroll.floor();
        let anchor = self.row(top as usize).map(|row| row.key.clone());
        self.rows = Arc::new(rows);
        self.truncated = list.truncated;
        self.failures = list
            .failures
            .into_iter()
            .filter_map(|(program, failure)| Some((self.integration(program)?, failure)))
            .collect();
        self.refilter();
        // A list scrolled away from its top stays on the session it was at.
        if self.scroll > 0.0 {
            if let Some(index) = anchor.and_then(|key| self.index_of(&key)) {
                self.scroll_to(index as f32 + self.scroll - top);
            }
        }
    }

    fn integration(&self, program: SessionProgram) -> Option<IntegrationRef> {
        self.integrations
            .iter()
            .copied()
            .find(|tui| tui.session_program() == Some(program))
    }

    /// What the list area shows.
    pub fn state(&self) -> ListState {
        match self.availability {
            Availability::Detecting => ListState::Detecting,
            Availability::NoAgents => ListState::NoAgents,
            Availability::NotConnected => ListState::NotConnected,
            Availability::Connecting => ListState::Connecting,
            Availability::NeedsHelper => ListState::NeedsHelper,
            Availability::UpdateHelper => ListState::UpdateHelper,
            Availability::Ready(_) if !self.loaded => ListState::Loading,
            Availability::Ready(_) if !self.visible.is_empty() => ListState::Rows,
            Availability::Ready(_) if !self.rows.is_empty() => ListState::NoMatch,
            Availability::Ready(_) if !self.failures.is_empty() => ListState::Failed,
            Availability::Ready(_) => ListState::Empty,
        }
    }

    /// The text that stands in place of the rows, if any.
    pub fn state_text(&self) -> Option<String> {
        Some(match self.state() {
            ListState::Rows | ListState::Failed | ListState::NoAgents => return None,
            ListState::Loading => "Loading sessions…".to_owned(),
            ListState::Empty => "No recent sessions".to_owned(),
            ListState::NoMatch => format!("No sessions match “{}”", self.filter.trim()),
            ListState::Detecting => "Looking for agents…".to_owned(),
            ListState::NotConnected => "Connect to this host to see its sessions".to_owned(),
            ListState::Connecting => "Connecting…".to_owned(),
            ListState::NeedsHelper => "Sessions need Made's helper on this host".to_owned(),
            ListState::UpdateHelper => {
                "Update Made's helper on this host to see its sessions".to_owned()
            }
        })
    }

    /// The quiet line that names the programs that could not be read.
    pub fn failure_text(&self) -> Option<String> {
        let labels: Vec<_> = self
            .failures
            .iter()
            .map(|(tui, _)| tui.descriptor().label)
            .collect();
        let (last, rest) = labels.split_last()?;
        Some(if rest.is_empty() {
            format!("Could not read sessions from {last}")
        } else {
            format!(
                "Could not read sessions from {} and {last}",
                rest.join(", ")
            )
        })
    }

    /// Why each of those programs could not be read, one per line.
    pub fn failure_reasons(&self) -> String {
        let lines: Vec<_> = self
            .failures
            .iter()
            .map(|(tui, failure)| {
                let reason = match failure {
                    SourceFailure::Unreadable => "its sessions could not be read",
                    SourceFailure::UnrecognizedFormat => "its session format is not one Made knows",
                    SourceFailure::TimedOut => "reading took too long",
                };
                format!("{}: {reason}", tui.descriptor().label)
            })
            .collect();
        lines.join("\n")
    }

    /// The quiet last line of a list that was cut.
    pub fn truncated_text(&self) -> Option<String> {
        (self.truncated && self.filter.trim().is_empty() && !self.rows.is_empty())
            .then(|| format!("Showing the {MAX_SESSIONS} most recent sessions"))
    }

    /// How many rows pass the filter.
    pub fn len(&self) -> usize {
        self.visible.len()
    }

    /// Whether no row passes the filter.
    pub fn is_empty(&self) -> bool {
        self.visible.is_empty()
    }

    /// The row at `index` of the filtered list.
    pub fn row(&self, index: usize) -> Option<&SessionRow> {
        self.rows.get(*self.visible.get(index)?)
    }

    /// The filter as typed.
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Show only the rows every word of `filter` matches.
    pub fn set_filter(&mut self, filter: &str) {
        if self.filter != filter {
            self.filter = filter.to_owned();
            self.refilter();
            self.scroll_to(0.0);
        }
    }

    fn refilter(&mut self) {
        let filter = self.filter.to_lowercase();
        let words: Vec<_> = filter.split_whitespace().collect();
        self.visible = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| words.iter().all(|word| row.haystack.contains(word)))
            .map(|(index, _)| index)
            .collect();
        if self.selection().is_none() {
            self.selected = None;
        }
    }

    /// The selected row of the filtered list.
    pub fn selection(&self) -> Option<usize> {
        self.index_of(self.selected.as_ref()?)
    }

    pub(crate) fn index_of(&self, key: &SessionKey) -> Option<usize> {
        self.visible
            .iter()
            .position(|index| self.rows[*index].key == *key)
    }

    /// Select the row at `index`, clamped to the list, and bring it into view.
    pub fn select(&mut self, index: usize) {
        let index = index.min(self.visible.len().saturating_sub(1));
        if let Some(key) = self.row(index).map(|row| row.key.clone()) {
            self.selected = Some(key);
            self.reveal = true;
        }
    }

    /// Move the selection by `delta` rows; without one, start at an end.
    pub fn move_selection(&mut self, delta: isize) {
        let last = self.visible.len().saturating_sub(1);
        self.select(match self.selection() {
            Some(index) => index.saturating_add_signed(delta).min(last),
            None if delta < 0 => last,
            None => 0,
        });
    }

    /// The row to scroll into view, once per selection move.
    pub fn take_reveal(&mut self) -> Option<usize> {
        std::mem::take(&mut self.reveal)
            .then(|| self.selection())
            .flatten()
    }

    /// How many rows are scrolled past the top.
    pub fn scroll_position(&self) -> f32 {
        self.scroll
    }

    /// Record where the user scrolled to.
    pub fn set_scroll_position(&mut self, rows: f32) {
        self.scroll = rows;
    }

    /// The position the list must scroll to, once per change made here.
    pub fn take_scroll_jump(&mut self) -> Option<f32> {
        std::mem::take(&mut self.jump).then_some(self.scroll)
    }

    fn scroll_to(&mut self, rows: f32) {
        self.scroll = rows;
        self.jump = true;
    }
}

/// Read this computer's sessions on a worker thread, in the environment the
/// programs' direct launches get. The window wakes once, with the answer.
pub(crate) fn spawn_local_read(
    programs: Vec<SessionProgram>,
    wake: AppWake,
) -> Option<Receiver<SessionList>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("made-recent-sessions".to_owned())
        .spawn(move || {
            let environment = made_platform::host_platform().environment(&[], &[]);
            let _ = sender.send(read_sessions(&programs, &environment));
            wake.wake();
        })
        .ok()?;
    Some(receiver)
}

/// Delete session `key` of `tui` on a worker thread, in the environment and
/// with the program its direct launch gets. The window wakes with the answer.
pub(crate) fn spawn_local_delete(
    tui: IntegrationRef,
    key: SessionKey,
    wake: AppWake,
) -> Option<Receiver<SessionDeletion>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("made-session-delete".to_owned())
        .spawn(move || {
            let program = std::env::var_os("PATH").and_then(|path| {
                made_platform::find_executable_on_path(tui.descriptor().program.as_ref(), &path)
            });
            let environment = made_platform::host_platform().environment(&[], &[]);
            let outcome = delete_session(key.program, &key.id, program.as_deref(), &environment);
            let _ = sender.send(outcome);
            wake.wake();
        })
        .ok()?;
    Some(receiver)
}

/// What to say about a deletion that did not go as asked.
pub(crate) fn deletion_problem(label: &str, outcome: SessionDeletion) -> Option<String> {
    Some(match outcome {
        SessionDeletion::Deleted => return None,
        SessionDeletion::Incomplete => {
            "The session was only partly deleted: some of its data could not be removed.".to_owned()
        }
        SessionDeletion::ProgramMissing => {
            format!("Session not deleted: {label} was not found.")
        }
        SessionDeletion::Failed => format!("Session not deleted: {label} could not delete it."),
        SessionDeletion::NoAnswer => {
            format!("It is not known whether {label} deleted the session: no answer came.")
        }
    })
}

/// This computer's clock in Unix milliseconds.
pub fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

/// `directory` with `home` shortened to `~`.
fn shorten_home(directory: &str, home: Option<&str>) -> String {
    let home = home
        .map(|home| home.trim_end_matches(['/', '\\']))
        .filter(|home| !home.is_empty());
    match home.and_then(|home| directory.strip_prefix(home)) {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with(['/', '\\']) => format!("~{rest}"),
        _ => directory.to_owned(),
    }
}

fn zoned(ms: i64, zone: &TimeZone) -> Option<ZonedDateTime> {
    Some(
        Timestamp::from_millisecond(ms)
            .ok()?
            .to_zoned_datetime(zone.clone()),
    )
}

/// How long ago `updated_ms` was: `now`, `5m`, `23h`, `3d`, then the local
/// month and day, with the year when it is not the current one.
pub fn age_text(updated_ms: i64, now_ms: i64, zone: &TimeZone) -> String {
    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    let age = now_ms.saturating_sub(updated_ms);
    if age < MINUTE {
        return "now".to_owned();
    }
    if age < HOUR {
        return format!("{}m", age / MINUTE);
    }
    if age < DAY {
        return format!("{}h", age / HOUR);
    }
    if age < 7 * DAY {
        return format!("{}d", age / DAY);
    }
    let Some(then) = zoned(updated_ms, zone) else {
        return String::new();
    };
    let this_year = zoned(now_ms, zone).is_some_and(|now| now.year() == then.year());
    then.strftime(if this_year { "%b %-d" } else { "%b %-d, %Y" })
        .to_string()
}

/// The full local date and time of `ms`.
pub fn full_time(ms: i64, zone: &TimeZone) -> String {
    zoned(ms, zone).map_or_else(String::new, |time| {
        time.strftime("%b %-d, %Y, %H:%M").to_string()
    })
}
