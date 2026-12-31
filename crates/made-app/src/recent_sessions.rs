//! The sessions side of the Open workspace screen: the active sessions of the
//! selected host, then the stored ones of the agent programs detected there.
//!
//! The model is headless and holds list data in memory only, for as long as the
//! screen that owns it. It never reads anything itself: the app asks it for a
//! read ([`RecentSessions::take_read`]) and hands the answer back.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use made_platform::Platform;
use made_remote::chat_link;
use made_remote::kept::{KeptList, KeptSession, Standing};
use made_remote::sessions::{
    delete_session, read_active, read_sessions_with_chats, ActiveList, ActiveStatus, DeletionStart,
    DirectoryState, SessionDeletion, SessionList, SessionProgram, SourceFailure, MAX_ACTIVE,
    MAX_SESSIONS,
};

use crate::app::WorkspaceId;
use crate::integrations::{IntegrationList, IntegrationRef};
use crate::open_workspace::HostId;
use crate::sanitize::sanitize_display;
use crate::session_map::SessionActivity;
use crate::tab_mode::TabModes;
use crate::wake::AppWake;

/// What a session without any title is called.
const UNTITLED: &str = "Untitled session";
/// Pause between an answer about what is active and the next question.
pub(crate) const ACTIVE_INTERVAL: Duration = Duration::from_secs(5);
/// Height of a section's heading, in rows.
pub const HEADING_ROWS: f32 = 0.6;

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
    /// The program that owns it; none owns a plain terminal.
    pub program: Option<SessionProgram>,
    /// Its identifier there.
    pub id: String,
}

/// Begins the key of a tab whose session has no identifier yet. No program
/// makes one like it.
const TAB_KEY: &str = "made-tab:";
/// The same for one that goes on on a server without a tab.
const KEPT_KEY: &str = "made-kept:";

impl SessionKey {
    /// Stands for the session of `tab` until its program tells which it is, or
    /// for its terminal, which no program owns.
    pub(crate) fn of_tab(program: Option<SessionProgram>, tab: WorkspaceId) -> Self {
        Self {
            program,
            id: format!("{TAB_KEY}{}", tab.get()),
        }
    }

    /// The conversation of `kept`, or what stands for it.
    fn of_kept(kept: &KeptSession) -> Self {
        if let (Some(program), Some(id)) = (kept.program, &kept.conversation) {
            return Self::of(program, id.clone());
        }
        let mut hasher = DefaultHasher::new();
        kept.tab.hash(&mut hasher);
        Self {
            program: kept.program,
            id: format!("{KEPT_KEY}{:x}", hasher.finish()),
        }
    }

    /// Whether it is session `id` of `program`.
    pub(crate) fn is(&self, program: SessionProgram, id: &str) -> bool {
        self.program == Some(program) && self.id == id
    }

    /// Session `id` of `program`.
    pub fn of(program: SessionProgram, id: String) -> Self {
        Self {
            program: Some(program),
            id,
        }
    }

    /// The tab that the key stands for, when it names no session.
    pub(crate) fn tab(&self) -> Option<WorkspaceId> {
        let tab = self.id.strip_prefix(TAB_KEY)?;
        tab.parse().ok().map(WorkspaceId)
    }
}

/// How an active session stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveState {
    /// Its status, as a tab's dot tells it.
    pub status: ActiveStatus,
    /// A Made tab of the host has it.
    pub in_tab: bool,
    /// The tab that has it is closed and works on in the background.
    pub hidden: bool,
    /// It runs in its program's background, where Made can stop it.
    pub background: bool,
    /// What its program needs to attach to it, when it can.
    pub attach: Option<String>,
    /// It goes on on its server without a Made, which can take it over.
    pub kept: Option<Box<KeptSession>>,
}

impl From<SessionActivity> for ActiveStatus {
    fn from(activity: SessionActivity) -> Self {
        match activity {
            SessionActivity::Attention => Self::Attention,
            SessionActivity::Busy => Self::Running,
            SessionActivity::Idle => Self::Idle,
        }
    }
}

/// A session a Made tab has open.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TabSession {
    pub key: SessionKey,
    /// What the tab knows of its status.
    pub status: Option<ActiveStatus>,
    /// The tab is attached to a session that runs elsewhere.
    pub attached: bool,
    /// The tab is closed and works on in the background.
    pub hidden: bool,
    pub title: Option<String>,
    pub directory: String,
}

/// One session as the list shows it. Text is already sanitized.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionRow {
    /// Identity on the host.
    pub key: SessionKey,
    /// The integration it opens with: its mark and label. A plain terminal
    /// has none.
    pub tui: Option<IntegrationRef>,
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
    /// Last activity in this computer's clock, in Unix milliseconds; 0 while
    /// nothing told it.
    pub updated_ms: i64,
    /// How it stands while a program runs it.
    pub active: Option<ActiveState>,
    /// It ended while the rows had to keep their places.
    pub ended: bool,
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
    fn new(
        key: SessionKey,
        tui: Option<IntegrationRef>,
        title: Option<String>,
        directory: String,
        home: Option<&str>,
    ) -> Self {
        Self {
            key,
            tui,
            title: title.unwrap_or_else(|| UNTITLED.to_owned()),
            // The folder is the only text the host sends as stored, because
            // the session starts in it.
            folder: sanitize_display(&shorten_home(&directory, home), usize::MAX),
            directory,
            branch: None,
            directory_state: DirectoryState::Ready,
            updated_ms: 0,
            active: None,
            ended: false,
            haystack: String::new(),
        }
    }

    /// What runs the session.
    pub fn label(&self) -> &'static str {
        self.tui.map_or("Terminal", |tui| tui.descriptor().label)
    }

    /// Gather the text the filter matches.
    fn index(&mut self) {
        self.haystack = [
            self.title.as_str(),
            self.folder.as_str(),
            self.directory.as_str(),
            self.branch.as_deref().unwrap_or_default(),
            self.label(),
        ]
        .join("\n")
        .to_lowercase();
    }

    /// What is wrong with the session's folder.
    pub fn problem(&self) -> Option<&'static str> {
        match self.directory_state {
            DirectoryState::Ready => None,
            DirectoryState::Missing => Some("Folder not found"),
            DirectoryState::Unreadable => Some("Folder is not readable"),
        }
    }

    /// Whether the session's folder no longer exists. Its program still opens
    /// the session, from the home folder.
    pub fn folder_missing(&self) -> bool {
        self.directory_state == DirectoryState::Missing
    }

    /// Whether activating the row does something: an active session is never
    /// started a second time.
    pub fn can_open(&self) -> bool {
        let readable = self.directory_state != DirectoryState::Unreadable;
        match &self.active {
            Some(active) if active.in_tab => true,
            Some(ActiveState {
                kept: Some(kept), ..
            }) => kept
                .chat
                .is_none_or(|version| version == chat_link::VERSION),
            Some(active) => active.attach.is_some() && readable,
            None => readable,
        }
    }

    /// Whether it is a terminal without an agent, which can be ended and has
    /// nothing to delete.
    pub(crate) fn is_terminal(&self) -> bool {
        self.key.program.is_none()
    }

    /// Whether Made can delete the session, stopping it first if it runs, or
    /// end the terminal.
    pub fn can_delete(&self) -> bool {
        if self.is_terminal() {
            return self.active.is_some();
        }
        // A session without an identifier cannot be named to its program.
        self.key.program.is_some()
            && self.key.tab().is_none()
            && self
                .active
                .as_ref()
                .is_none_or(|active| active.in_tab || active.background)
    }

    /// The word at the right end of an active row, or of one that just ended.
    pub fn status_word(&self) -> Option<&'static str> {
        match &self.active {
            Some(active) => Some(match active.status {
                ActiveStatus::Attention => "Needs attention",
                ActiveStatus::Running => "Running",
                ActiveStatus::Idle => "Idle",
                ActiveStatus::Open => "Open",
            }),
            None => self.ended.then_some("Ended"),
        }
    }

    /// Whether it runs where no tab shows it, and Made can bring it back or
    /// stop it.
    pub fn in_background(&self) -> bool {
        self.active.as_ref().is_some_and(|active| {
            let without_tab = active.background || active.kept.is_some();
            active.hidden || without_tab && !active.in_tab
        })
    }

    /// [`Self::status_word`] with where the session runs, when no tab shows it.
    pub fn status_text(&self) -> Option<String> {
        let word = self.status_word()?;
        Some(if self.in_background() {
            format!("In background · {word}")
        } else {
            word.to_owned()
        })
    }

    /// The full folder path, safe to show.
    pub(crate) fn directory_text(&self) -> String {
        sanitize_display(&self.directory, usize::MAX)
    }

    /// Why the row of a session that runs outside Made does nothing.
    pub(crate) fn outside_made(&self) -> Option<&'static str> {
        if self.can_open() {
            return None;
        }
        if self.active.as_ref().is_some_and(|it| it.kept.is_some()) {
            return Some("Its chat is from another version of Made; open it with that one");
        }
        (self.directory_state != DirectoryState::Unreadable)
            .then_some("Running outside Made; open it where it runs")
    }

    /// Everything the row stands for, for its accessible name.
    pub fn description(&self) -> String {
        let mut lines = vec![
            format!("{}: {}", self.label(), self.title),
            self.directory_text(),
        ];
        if let Some(branch) = &self.branch {
            lines.push(format!("Branch {branch}"));
        }
        lines.extend(self.status_text());
        if let Some(problem) = self.problem() {
            lines.push(problem.to_owned());
        }
        lines.extend(self.outside_made().map(str::to_owned));
        if self.updated_ms != 0 {
            lines.push(full_time(self.updated_ms, &TimeZone::system()));
        }
        lines.join("\n")
    }
}

/// The sessions side of one Open workspace screen.
pub struct RecentSessions {
    integrations: IntegrationList,
    host: Option<HostId>,
    availability: Availability,
    /// The stored sessions, newest first.
    stored: Vec<SessionRow>,
    /// The sessions of Made's tabs on this host.
    tabs: Vec<TabSession>,
    /// What the programs reported as active, and that clock's lag behind ours.
    reported: Option<(ActiveList, i64)>,
    /// Those that go on on the server without a Made, and the same lag.
    kept: (Vec<KeptSession>, i64),
    /// The active sessions as last told, to notice when one comes or goes.
    known: Option<Vec<SessionKey>>,
    /// The host user's home.
    home: Option<String>,
    /// Rows must keep their places: under the pointer, or while one asks.
    held: (bool, bool),
    /// The programs must be asked now what is active.
    active_due: bool,
    /// The next stored list, and the reports of this round of questions, may
    /// move held rows: the user asked for them.
    fresh: (bool, bool),
    /// The active sessions, then the others.
    rows: Arc<Vec<SessionRow>>,
    /// How many of the rows are the active section.
    active: usize,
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
    /// Sessions deleted here, which a later report may still have.
    deleted_active: Vec<SessionKey>,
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
            stored: Vec::new(),
            tabs: Vec::new(),
            reported: None,
            kept: (Vec::new(), 0),
            known: None,
            home: None,
            held: (false, false),
            active_due: true,
            fresh: (true, true),
            rows: Arc::default(),
            active: 0,
            visible: Vec::new(),
            loaded: false,
            reading: false,
            due: false,
            deleted: Vec::new(),
            deleted_active: Vec::new(),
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
            // Without a program there is nothing stored to read.
            Availability::Ready(ref programs) if programs.is_empty() => self.loaded = true,
            Availability::Ready(_) => self.due = true,
            _ => self.forget(),
        }
        self.availability = availability;
        if self.has_kept() {
            self.arrange(true);
        }
    }

    /// What is known about `host`, when it is the one followed.
    pub(crate) fn availability(&self, host: HostId) -> Option<&Availability> {
        (self.host == Some(host)).then_some(&self.availability)
    }

    fn forget(&mut self) {
        self.stored.clear();
        self.tabs.clear();
        self.reported = None;
        self.kept = (Vec::new(), 0);
        self.known = None;
        self.home = None;
        self.fresh = (true, true);
        self.active_due = true;
        self.rows = Arc::default();
        self.active = 0;
        self.visible.clear();
        self.loaded = false;
        self.reading = false;
        self.due = false;
        self.deleted.clear();
        self.deleted_active.clear();
        self.truncated = false;
        self.failures.clear();
        self.selected = None;
        self.scroll_to(0.0);
    }

    /// Read again; the present rows stay until the answer. Does nothing while
    /// a read runs.
    pub fn refresh(&mut self) {
        if self.can_refresh() {
            self.due = true;
            self.active_due = true;
            self.fresh = (true, true);
        }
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
        self.stored.retain(|row| row.key != *key);
        self.tabs.retain(|tab| tab.key != *key);
        self.kept.0.retain(|kept| SessionKey::of_kept(kept) != *key);
        if let Some((list, _)) = &mut self.reported {
            list.sessions
                .retain(|session| !key.is(session.program, &session.id));
        }
        if let Some(known) = &mut self.known {
            known.retain(|known| known != key);
        }
        if self.index_in_rows(key).is_some_and(|at| at < self.active) {
            self.active -= 1;
        }
        Arc::make_mut(&mut self.rows).retain(|row| row.key != *key);
        if self.reading {
            self.deleted.push(key.clone());
        }
        self.deleted_active.push(key.clone());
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
        if !self.due || self.reading || programs.is_empty() {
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
            self.stored.clear();
            self.truncated = false;
            self.failures = programs
                .iter()
                .filter_map(|program| {
                    Some((self.integration(*program)?, SourceFailure::Unreadable))
                })
                .collect();
            let fresh = std::mem::take(&mut self.fresh.0);
            self.arrange(fresh);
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
                    .any(|key| key.is(record.program, &record.id))
            })
            .filter_map(|record| {
                let tui = self.integration(record.program)?;
                let mut row = SessionRow::new(
                    SessionKey::of(record.program, record.id),
                    Some(tui),
                    record.title,
                    record.directory,
                    list.home.as_deref(),
                );
                row.branch = record.branch;
                row.directory_state = record.directory_state;
                row.updated_ms = record.updated_ms.saturating_add(skew);
                row.index();
                Some(row)
            })
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.updated_ms));
        rows.truncate(MAX_SESSIONS);
        self.stored = rows;
        self.home = list.home;
        self.truncated = list.truncated;
        self.failures = list
            .failures
            .into_iter()
            .filter_map(|(program, failure)| Some((self.integration(program)?, failure)))
            .collect();
        let fresh = std::mem::take(&mut self.fresh.0);
        self.arrange(fresh);
    }

    /// Take what the programs report as active now, after [`ActiveRounds`].
    pub(crate) fn apply_active(&mut self, mut list: ActiveList, now_ms: i64) {
        // The question may be older than the deletion.
        for key in &self.deleted_active {
            list.sessions
                .retain(|session| !key.is(session.program, &session.id));
        }
        let skew = now_ms.saturating_sub(list.now_ms);
        self.reported = Some((list, skew));
        self.arrange(self.fresh.1);
    }

    /// Take the sessions that go on on the server without a Made.
    pub(crate) fn apply_kept(&mut self, mut list: KeptList, now_ms: i64) {
        // The question may be older than the end.
        list.sessions
            .retain(|kept| !self.deleted_active.contains(&SessionKey::of_kept(kept)));
        // The two clocks alone change nothing.
        if self.kept.0 != list.sessions {
            self.kept = (list.sessions, now_ms.saturating_sub(list.now_ms));
            self.arrange(self.fresh.1);
        }
    }

    /// Whether some session needs no agent on the host to be listed: one that
    /// goes on on the server without a Made, or a terminal in the background.
    pub(crate) fn has_kept(&self) -> bool {
        !self.kept.0.is_empty() || self.tabs.iter().any(|tab| tab.key.program.is_none())
    }

    /// Every program answered the questions the user asked for.
    pub(crate) fn end_active_round(&mut self) {
        self.fresh.1 = false;
    }

    /// Follow the sessions of Made's tabs on this host.
    pub(crate) fn set_tabs(&mut self, tabs: Vec<TabSession>) {
        if self.tabs != tabs {
            self.tabs = tabs;
            self.arrange(false);
        }
    }

    /// Keep the rows in their places while the pointer is over them.
    pub(crate) fn hold(&mut self, pointed: bool) {
        self.held_by(pointed, self.held.1);
    }

    /// Keep the rows in their places while one asks for confirmation.
    pub(crate) fn hold_question(&mut self, asking: bool) {
        if asking {
            self.fresh = (false, false);
        }
        self.held_by(self.held.0, asking);
    }

    fn held_by(&mut self, pointed: bool, asking: bool) {
        let released = (self.held.0 || self.held.1) && !pointed && !asking;
        self.held = (pointed, asking);
        if released {
            self.arrange(true);
        }
    }

    /// Whether the programs must be asked now what is active, once per time
    /// the user or the host asks for the list.
    pub(crate) fn take_active_request(&mut self) -> bool {
        std::mem::take(&mut self.active_due)
    }

    /// The active sessions of the host, most urgent first.
    fn active_rows(&self) -> Vec<SessionRow> {
        let Availability::Ready(programs) = &self.availability else {
            return Vec::new();
        };
        let reported = self
            .reported
            .iter()
            .flat_map(|(list, skew)| list.sessions.iter().map(move |session| (session, *skew)));
        let mut rows: Vec<SessionRow> = Vec::new();
        for (session, skew) in reported {
            let key = SessionKey::of(session.program, session.id.clone());
            let stored = self.stored.iter().find(|row| row.key == key).cloned();
            let row = stored.or_else(|| {
                let tui = self.integration(session.program)?;
                let directory = session.directory.clone()?;
                let title = session.title.clone();
                let home = self.home.as_deref();
                let mut row = SessionRow::new(key, Some(tui), title, directory, home);
                row.directory_state = session.directory_state.unwrap_or(DirectoryState::Ready);
                row.updated_ms = session.since_ms.map_or(0, |at| at.saturating_add(skew));
                Some(row)
            });
            if let Some(mut row) = row {
                row.active = Some(ActiveState {
                    status: session.status,
                    in_tab: false,
                    hidden: false,
                    background: session.background,
                    attach: session.attach.clone(),
                    kept: None,
                });
                rows.push(row);
            }
        }
        for kept in &self.kept.0 {
            let key = SessionKey::of_kept(kept);
            // Its program reports it too, as one that runs elsewhere.
            let known = rows.iter().position(|row| row.key == key);
            let mut row = match known {
                Some(at) => rows.swap_remove(at),
                None => self.kept_row(key, kept),
            };
            row.active = Some(ActiveState {
                status: match kept.standing {
                    Standing::Works => ActiveStatus::Running,
                    Standing::Waits => ActiveStatus::Attention,
                    Standing::Rests => ActiveStatus::Idle,
                },
                in_tab: false,
                hidden: false,
                background: false,
                attach: None,
                kept: Some(Box::new(kept.clone())),
            });
            rows.push(row);
        }
        for tab in &self.tabs {
            if let Some(active) = rows
                .iter_mut()
                .find(|row| row.key == tab.key)
                .and_then(|row| row.active.as_mut())
            {
                active.in_tab = true;
                active.hidden = tab.hidden;
                if let Some(status) = tab.status.filter(|_| !tab.attached) {
                    active.status = status;
                }
                continue;
            }
            let stored = self.stored.iter().find(|row| row.key == tab.key).cloned();
            let row = stored.or_else(|| {
                let tui = tab.key.program.and_then(|it| self.integration(it));
                let (key, title) = (tab.key.clone(), tab.title.clone());
                let directory = tab.directory.clone();
                Some(SessionRow::new(
                    key,
                    tui,
                    title,
                    directory,
                    self.home.as_deref(),
                ))
            });
            if let Some(mut row) = row {
                row.active = Some(ActiveState {
                    status: tab.status.unwrap_or(ActiveStatus::Open),
                    in_tab: true,
                    hidden: tab.hidden,
                    background: false,
                    attach: None,
                    kept: None,
                });
                rows.push(row);
            }
        }
        rows.retain(|row| {
            let kept = row.active.as_ref().is_some_and(|it| it.kept.is_some());
            kept || row.key.program.is_none_or(|it| programs.contains(&it))
        });
        for row in &mut rows {
            row.index();
        }
        rows.sort_by_key(|row| {
            let status = row.active.as_ref().map(|active| match active.status {
                ActiveStatus::Attention => 0,
                ActiveStatus::Running => 1,
                ActiveStatus::Idle => 2,
                ActiveStatus::Open => 3,
            });
            // One without a time has just started.
            let known = row.updated_ms != 0;
            (status, known, std::cmp::Reverse(row.updated_ms))
        });
        rows
    }

    /// The row of a session that goes on on the server.
    fn kept_row(&self, key: SessionKey, kept: &KeptSession) -> SessionRow {
        let stored = self.stored.iter().find(|row| row.key == key).cloned();
        stored.unwrap_or_else(|| {
            let title = match kept.program {
                // As its tab is named.
                None => Some(crate::ui::folder_label(&String::from_utf8_lossy(
                    kept.folder.as_bytes(),
                ))),
                // It has none before its first message.
                Some(_) if kept.conversation.is_none() => Some("New session".to_owned()),
                Some(_) => None,
            };
            let tui = kept.program.and_then(|program| self.integration(program));
            let directory = String::from_utf8_lossy(kept.folder.as_bytes()).into_owned();
            let mut row = SessionRow::new(key, tui, title, directory, self.home.as_deref());
            row.updated_ms = kept.since_ms.saturating_add(self.kept.1);
            row
        })
    }

    /// Whether an active row can show before the stored list is there. Of a
    /// program that makes up names, only a tab knows the title until then.
    fn has_title(&self, row: &mut SessionRow) -> bool {
        if !row.key.program.is_some_and(SessionProgram::makes_up_names) {
            return true;
        }
        let tab = self.tabs.iter().find(|tab| tab.key == row.key);
        let Some(title) = tab.and_then(|tab| tab.title.clone()) else {
            return false;
        };
        row.title = title;
        row.index();
        true
    }

    /// Put the rows in order. Held rows keep their places unless `now`, and
    /// only say how their sessions stand.
    fn arrange(&mut self, now: bool) {
        let mut active = self.active_rows();
        let mut keys: Vec<_> = active.iter().map(|row| row.key.clone()).collect();
        keys.sort_by(|a, b| a.id.cmp(&b.id));
        let known = self.known.replace(keys);
        if known.is_some_and(|known| Some(known) != self.known) {
            // One that started has no stored row yet, and one that ended
            // returns there.
            self.due = true;
        }
        if !self.loaded {
            active.retain_mut(|row| self.has_title(row));
        }
        if (self.held.0 || self.held.1) && !now {
            for row in Arc::make_mut(&mut self.rows) {
                let state = active
                    .iter()
                    .find(|active| active.key == row.key)
                    .and_then(|active| active.active.clone());
                row.ended = state.is_none() && (row.ended || row.active.is_some());
                row.active = state;
            }
            return;
        }
        let top = (0..self.len())
            .rev()
            .find(|index| self.row_position(*index) <= self.scroll);
        let anchor = top.and_then(|index| {
            let key = self.row(index)?.key.clone();
            Some((key, self.scroll - self.row_position(index)))
        });
        active.truncate(MAX_ACTIVE);
        self.active = active.len();
        let others = self.stored.iter().filter(|row| {
            !active[..self.active]
                .iter()
                .any(|active| active.key == row.key)
        });
        let others: Vec<_> = others.cloned().collect();
        active.extend(others);
        if *self.rows == active {
            return;
        }
        self.rows = Arc::new(active);
        self.refilter();
        // A list scrolled away from its top stays on the session it was at.
        if self.scroll > 0.0 {
            if let Some((index, past)) =
                anchor.and_then(|(key, past)| Some((self.index_of(&key)?, past)))
            {
                self.scroll_to(self.row_position(index) + past);
            }
        }
    }

    /// Whether the list has a section of active sessions.
    pub fn has_active(&self) -> bool {
        self.active > 0
    }

    /// How many rows of the filtered list are in the active section.
    pub fn active_len(&self) -> usize {
        self.visible.partition_point(|index| *index < self.active)
    }

    /// What stands under the heading of the recent sessions in place of rows,
    /// while active ones show above it.
    pub fn recent_note(&self) -> Option<&'static str> {
        if !self.has_active()
            || self.visible.len() > self.active_len()
            || !self.filter.trim().is_empty()
        {
            return None;
        }
        if !self.loaded {
            Some("Loading sessions…")
        } else {
            self.failures.is_empty().then_some("No recent sessions")
        }
    }

    /// Where the headings of the two sections stand, in rows from the top.
    pub fn headings(&self) -> [Option<f32>; 2] {
        let active = self.active_len();
        let recent = self.visible.len() > active || self.recent_note().is_some();
        let below = if active > 0 {
            active as f32 + HEADING_ROWS
        } else {
            0.0
        };
        [
            (active > 0).then_some(0.0),
            (self.has_active() && recent).then_some(below),
        ]
    }

    /// Where the row at `index` of the filtered list stands, in rows from the
    /// top; the number of rows gives the end of the list.
    pub fn row_position(&self, index: usize) -> f32 {
        let [active, recent] = self.headings();
        let mut position = index as f32;
        if active.is_some() {
            position += HEADING_ROWS;
        }
        if recent.is_some() && index >= self.active_len() {
            position += HEADING_ROWS;
        }
        position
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
            Availability::Ready(_) if !self.visible.is_empty() => ListState::Rows,
            Availability::Ready(_) if !self.loaded => ListState::Loading,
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
        let mut labels: Vec<_> = self
            .failures
            .iter()
            .map(|(tui, _)| tui.descriptor().label)
            .collect();
        for (tui, _) in self.active_failures() {
            if !labels.contains(&tui.descriptor().label) {
                labels.push(tui.descriptor().label);
            }
        }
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
        let mut lines: Vec<_> = self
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
        lines.extend(self.active_failures().map(|(tui, failure)| {
            let reason = match failure {
                SourceFailure::TimedOut => "asking for its active sessions took too long",
                SourceFailure::Unreadable | SourceFailure::UnrecognizedFormat => {
                    "its active sessions could not be read"
                }
            };
            format!("{}: {reason}", tui.descriptor().label)
        }));
        lines.join("\n")
    }

    fn active_failures(&self) -> impl Iterator<Item = (IntegrationRef, SourceFailure)> + '_ {
        let failures = self.reported.iter().flat_map(|(list, _)| &list.failures);
        failures.filter_map(|(program, failure)| Some((self.integration(*program)?, *failure)))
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

    fn index_in_rows(&self, key: &SessionKey) -> Option<usize> {
        self.rows.iter().position(|row| row.key == *key)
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
/// programs' direct launches get, those begun in the chat of `modes` included.
/// The window wakes once, with the answer.
pub(crate) fn spawn_local_read(
    programs: Vec<SessionProgram>,
    modes: TabModes,
    wake: AppWake,
) -> Option<Receiver<SessionList>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("made-recent-sessions".to_owned())
        .spawn(move || {
            let environment = made_platform::host_platform().environment(&[], &[]);
            let list = read_sessions_with_chats(&programs, &environment, modes.begun());
            let _ = sender.send(list);
            wake.wake();
        })
        .ok()?;
    Some(receiver)
}

/// What successive rounds of questions say: a program that fails once keeps
/// its last answer for that round.
#[derive(Default)]
pub(crate) struct ActiveRounds {
    last: Option<ActiveList>,
    failed: Vec<SessionProgram>,
}

impl ActiveRounds {
    /// What to show of all programs after `program` answered with `list`, or
    /// `None` when nothing changed.
    pub(crate) fn settle(
        &mut self,
        program: SessionProgram,
        mut list: ActiveList,
    ) -> Option<ActiveList> {
        // An answer speaks for the program asked, whatever a server puts in it.
        list.sessions.retain(|session| session.program == program);
        list.failures.retain(|(of, _)| *of == program);
        let failed = !list.failures.is_empty();
        let keep = failed && !self.failed.contains(&program);
        if let Some(last) = &self.last {
            let kept = |of: SessionProgram| of != program || keep;
            let sessions = last.sessions.iter().filter(|session| kept(session.program));
            list.sessions.extend(sessions.cloned());
            let others = last.failures.iter().filter(|(of, _)| *of != program);
            list.failures.extend(others.copied());
        }
        // Whoever answers first, the same answers make the same list.
        list.sessions
            .sort_by(|a, b| a.id.cmp(&b.id).then(a.title.cmp(&b.title)));
        list.failures.sort_by_key(|(program, _)| *program as u8);
        self.failed.retain(|of| *of != program);
        if failed {
            self.failed.push(program);
        }
        let changed = self
            .last
            .as_ref()
            .is_none_or(|last| last.sessions != list.sessions || last.failures != list.failures);
        self.last = Some(list.clone());
        changed.then_some(list)
    }
}

/// What stands for the answer about `program` that did not come.
pub(crate) fn no_answer(program: SessionProgram, now_ms: i64) -> ActiveList {
    ActiveList {
        now_ms,
        sessions: Vec::new(),
        failures: vec![(program, SourceFailure::Unreadable)],
    }
}

/// The thread that keeps asking this computer's programs what is active. It
/// ends when this is dropped.
pub(crate) struct LocalActive {
    pub(crate) programs: Vec<SessionProgram>,
    /// What to show, and whether it ends a round that was asked for.
    answers: Receiver<(ActiveList, bool)>,
    ask: Sender<()>,
    shown: Arc<AtomicBool>,
}

impl LocalActive {
    /// Ask now, and again `interval` after the last answer while shown.
    /// The window wakes only for an answer that changes something, and does
    /// not wait for a program that is slower than the others.
    pub(crate) fn start(
        integrations: IntegrationList,
        programs: Vec<SessionProgram>,
        interval: Duration,
        wake: AppWake,
    ) -> Option<Self> {
        let (sender, answers) = std::sync::mpsc::channel();
        let (ask, asked) = std::sync::mpsc::channel();
        let shown = Arc::new(AtomicBool::new(true));
        let (wanted, visible) = (programs.clone(), shown.clone());
        std::thread::Builder::new()
            .name("made-active-sessions".to_owned())
            .spawn(move || {
                let mut rounds = ActiveRounds::default();
                let mut told = false;
                loop {
                    let mut silent = wanted.clone();
                    for (program, list) in local_active(integrations, &wanted) {
                        silent.retain(|of| *of != program);
                        if let Some(list) = rounds.settle(program, list) {
                            if sender.send((list, false)).is_err() {
                                return;
                            }
                            wake.wake();
                        }
                    }
                    let mut last = None;
                    for program in silent {
                        last = rounds
                            .settle(program, no_answer(program, now_ms()))
                            .or(last);
                    }
                    // The first round, and one that was asked for, always count.
                    if !told {
                        last = rounds.last.clone();
                    }
                    if let Some(list) = last {
                        if sender.send((list, !told)).is_err() {
                            return;
                        }
                        wake.wake();
                    }
                    told = true;
                    let mut next = asked.recv_timeout(interval);
                    if next == Err(RecvTimeoutError::Timeout) && !visible.load(Ordering::Acquire) {
                        next = asked.recv().map_err(|_| RecvTimeoutError::Disconnected);
                    }
                    match next {
                        Ok(()) => told = false,
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            })
            .ok()?;
        Some(Self {
            programs,
            answers,
            ask,
            shown,
        })
    }

    /// Whether the window can be seen; without that nothing is asked.
    pub(crate) fn show(&self, shown: bool) {
        if shown && !self.shown.swap(shown, Ordering::AcqRel) {
            self.ask_now();
        }
        self.shown.store(shown, Ordering::Release);
    }

    pub(crate) fn ask_now(&self) {
        let _ = self.ask.send(());
    }

    /// The newest answer that came since the last call, and whether a round
    /// that was asked for ended.
    pub(crate) fn take(&self) -> Option<(ActiveList, bool)> {
        self.answers
            .try_iter()
            .reduce(|(_, ended), (list, ends)| (list, ended || ends))
    }
}

/// One round of questions to `programs`, each run as its direct launch is: the
/// answers as they come. One that is no longer installed runs nothing.
fn local_active(
    integrations: IntegrationList,
    programs: &[SessionProgram],
) -> Receiver<(SessionProgram, ActiveList)> {
    let (sender, answers) = std::sync::mpsc::channel();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let environment = made_platform::host_platform().environment(&[], &[]);
    for program in programs.iter().copied() {
        let found: Vec<_> = integrations
            .iter()
            .filter(|tui| tui.session_program() == Some(program))
            .filter_map(|tui| {
                let name = tui.descriptor().program.as_ref();
                made_platform::find_executable_on_path(name, &path)
            })
            .map(|executable| (program, executable))
            .collect();
        let (sender, environment) = (sender.clone(), environment.clone());
        // One that cannot start leaves its program without an answer.
        let _ = std::thread::Builder::new()
            .name("made-active-program".to_owned())
            .spawn(move || sender.send((program, read_active(&found, &environment))));
    }
    answers
}

/// Delete session `key` of `tui` on a worker thread, in the environment and
/// with the program its direct launch gets. The window wakes with the answer.
pub(crate) fn spawn_local_delete(
    tui: IntegrationRef,
    key: SessionKey,
    start: DeletionStart,
    wake: AppWake,
) -> Option<Receiver<SessionDeletion>> {
    let owner = key.program?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("made-session-delete".to_owned())
        .spawn(move || {
            let program = std::env::var_os("PATH").and_then(|path| {
                made_platform::find_executable_on_path(tui.descriptor().program.as_ref(), &path)
            });
            let environment = made_platform::host_platform().environment(&[], &[]);
            let program = program.as_deref();
            let outcome = delete_session(owner, &key.id, start, program, &environment);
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
        SessionDeletion::Running => {
            "Session not deleted: it is running. Its row is now among the active ones.".to_owned()
        }
        SessionDeletion::NotStopped => {
            format!("Session not deleted: {label} did not confirm that it stopped.")
        }
        SessionDeletion::StoppedOnly => {
            format!("The session was stopped, but {label} could not delete it.")
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::PRODUCT;
    use made_remote::sessions::{ActiveSession, SessionRecord};
    use ActiveStatus::{Attention, Idle, Running};

    const NOW: i64 = 1_790_000_000_000;

    fn stored(ids: &[&str]) -> SessionList {
        let record = |(age, id): (usize, &&str)| SessionRecord {
            program: SessionProgram::Codex,
            id: (*id).to_owned(),
            title: Some(format!("Title {id}")),
            directory: "/work".to_owned(),
            directory_state: DirectoryState::Ready,
            branch: None,
            created_ms: None,
            updated_ms: NOW - age as i64 * 60_000,
        };
        SessionList {
            now_ms: NOW,
            home: None,
            records: ids.iter().enumerate().map(record).collect(),
            truncated: false,
            failures: Vec::new(),
        }
    }

    fn active(id: &str, status: ActiveStatus) -> ActiveSession {
        ActiveSession {
            program: SessionProgram::Codex,
            id: id.to_owned(),
            attach: None,
            background: false,
            title: None,
            directory: None,
            directory_state: None,
            status,
            since_ms: None,
        }
    }

    fn report(sessions: Vec<ActiveSession>) -> ActiveList {
        ActiveList {
            now_ms: NOW,
            sessions,
            failures: Vec::new(),
        }
    }

    fn tab(id: &str, status: Option<ActiveStatus>, attached: bool) -> TabSession {
        TabSession {
            key: key(id),
            status,
            attached,
            hidden: false,
            title: Some("From the tab".to_owned()),
            directory: "/work".to_owned(),
        }
    }

    fn key(id: &str) -> SessionKey {
        SessionKey {
            program: Some(SessionProgram::Codex),
            id: id.to_owned(),
        }
    }

    fn side(ids: &[&str]) -> RecentSessions {
        let mut sessions = RecentSessions::new(PRODUCT);
        let programs = vec![SessionProgram::Codex, SessionProgram::Claude];
        sessions.follow(HostId::Local, Availability::Ready(programs));
        assert!(sessions.take_read().is_some());
        sessions.apply(Some(stored(ids)), NOW);
        sessions
    }

    /// Each row's id and status word.
    fn rows(sessions: &RecentSessions) -> Vec<(String, Option<&'static str>)> {
        (0..sessions.len())
            .filter_map(|index| sessions.row(index))
            .map(|row| (row.key.id.clone(), row.status_word()))
            .collect()
    }

    fn told(rows: &[(&str, Option<&'static str>)]) -> Vec<(String, Option<&'static str>)> {
        rows.iter()
            .map(|(id, word)| ((*id).to_owned(), *word))
            .collect()
    }

    #[test]
    fn active_sessions_come_first_by_urgency_and_only_once() {
        let mut sessions = side(&["a", "b", "c", "d"]);
        assert!(!sessions.has_active());
        assert_eq!(sessions.headings(), [None, None]);
        assert_eq!(sessions.row_position(3), 3.0);
        sessions.set_tabs(vec![tab("d", Some(Idle), false), tab("new", None, false)]);
        sessions.apply_active(
            report(vec![
                active("b", Running),
                active("c", Attention),
                active("d", Running),
            ]),
            NOW,
        );
        let expected = [
            ("c", Some("Needs attention")),
            ("b", Some("Running")),
            // The tab decides the status of its session.
            ("d", Some("Idle")),
            ("new", Some("Open")),
            ("a", None),
        ];
        assert_eq!(rows(&sessions), told(&expected));
        assert_eq!(sessions.row(3).unwrap().title, "From the tab");
        assert_eq!(sessions.active_len(), 4);
        assert_eq!(sessions.headings(), [Some(0.0), Some(4.0 + HEADING_ROWS)]);
        assert_eq!(sessions.row_position(4), 4.0 + 2.0 * HEADING_ROWS);
        // The last one ends: the side is the recent list alone.
        sessions.set_tabs(Vec::new());
        sessions.apply_active(report(Vec::new()), NOW);
        assert_eq!(sessions.headings(), [None, None]);
        assert_eq!(rows(&sessions).len(), 4);
    }

    #[test]
    fn a_made_up_name_does_not_show_before_the_stored_title() {
        let claude = |id: &str| ActiveSession {
            program: SessionProgram::Claude,
            title: Some("made-43".to_owned()),
            directory: Some("/work".to_owned()),
            directory_state: Some(DirectoryState::Ready),
            ..active(id, Running)
        };
        let titles = |sessions: &RecentSessions| -> Vec<String> {
            let rows = (0..sessions.len()).filter_map(|index| sessions.row(index));
            rows.map(|row| row.title.clone()).collect()
        };
        let mut sessions = RecentSessions::new(PRODUCT);
        let programs = vec![SessionProgram::Codex, SessionProgram::Claude];
        sessions.follow(HostId::Local, Availability::Ready(programs));
        assert!(sessions.take_read().is_some());
        let codex = ActiveSession {
            program: SessionProgram::Codex,
            title: Some("Codex".to_owned()),
            ..claude("codex")
        };
        let mut open = tab("tab", None, false);
        open.key.program = Some(SessionProgram::Claude);
        let told = report(vec![claude("a"), claude("tab"), codex]);
        sessions.apply_active(told, NOW);
        assert_eq!(titles(&sessions), ["Codex"]);
        sessions.set_tabs(vec![open]);
        let mut shown = titles(&sessions);
        shown.sort();
        assert_eq!(shown, ["Codex", "From the tab"]);

        let mut list = stored(&["a", "tab"]);
        for record in &mut list.records {
            record.program = SessionProgram::Claude;
        }
        sessions.apply(Some(list), NOW);
        let mut shown = titles(&sessions);
        shown.sort();
        assert_eq!(shown, ["Codex", "Title a", "Title tab"]);
        assert_eq!(sessions.active_len(), 3);
        assert!(sessions.take_read().is_none(), "nothing came or went");

        // Without a stored one, the name is all there is.
        sessions.apply_active(report(vec![claude("new")]), NOW);
        assert!(titles(&sessions).contains(&"made-43".to_owned()));
    }

    #[test]
    fn a_tab_attached_to_a_session_leaves_its_status_to_the_source() {
        let mut sessions = side(&["a"]);
        sessions.set_tabs(vec![tab("a", Some(Idle), true)]);
        sessions.apply_active(report(vec![active("a", Running)]), NOW);
        assert_eq!(rows(&sessions), told(&[("a", Some("Running"))]));
        assert!(sessions.row(0).unwrap().can_open());
    }

    #[test]
    fn held_rows_keep_their_places_and_say_what_changed() {
        let mut sessions = side(&["a", "b", "c", "d"]);
        sessions.apply_active(
            report(vec![active("a", Running), active("b", Running)]),
            NOW,
        );
        sessions.end_active_round();
        sessions.hold(true);
        sessions.apply_active(report(vec![active("b", Attention), active("c", Idle)]), NOW);
        let held = [
            ("a", Some("Ended")),
            ("b", Some("Needs attention")),
            ("c", Some("Idle")),
            ("d", None),
        ];
        assert_eq!(rows(&sessions), told(&held));
        assert!(sessions.row(0).unwrap().can_open(), "it is a recent one");
        assert!(!sessions.row(2).unwrap().can_open(), "it runs elsewhere");
        sessions.hold(false);
        let moved = [
            ("b", Some("Needs attention")),
            ("c", Some("Idle")),
            ("a", None),
            ("d", None),
        ];
        assert_eq!(rows(&sessions), told(&moved));
        // What the user asks for applies at once.
        sessions.hold(true);
        sessions.take_read();
        sessions.apply(Some(stored(&["a", "b", "c", "d"])), NOW);
        sessions.refresh();
        assert!(sessions.take_active_request() && !sessions.take_active_request());
        sessions.apply_active(report(Vec::new()), NOW);
        assert!(!sessions.has_active());
    }

    #[test]
    fn a_session_that_comes_or_goes_reads_the_stored_ones_again() {
        let mut sessions = side(&["a", "b"]);
        sessions.apply_active(report(vec![active("a", Running)]), NOW);
        while sessions.take_read().is_some() {
            sessions.apply(Some(stored(&["a", "b"])), NOW);
        }
        sessions.apply_active(report(vec![active("a", Idle)]), NOW);
        assert!(sessions.take_read().is_none(), "only its status changed");
        sessions.apply_active(report(Vec::new()), NOW);
        assert!(sessions.take_read().is_some());
    }

    #[test]
    fn a_deleted_active_session_does_not_come_back_with_an_old_answer() {
        let mut sessions = side(&["a", "b"]);
        let both = || report(vec![active("a", Running), active("b", Idle)]);
        sessions.apply_active(both(), NOW);
        sessions.remove(&key("a"));
        assert_eq!(rows(&sessions), told(&[("b", Some("Idle"))]));
        assert_eq!(sessions.active_len(), 1);
        for _ in 0..2 {
            // Another program answered; this one's old answer still stands.
            sessions.apply_active(both(), NOW);
            assert_eq!(rows(&sessions), told(&[("b", Some("Idle"))]));
        }
    }

    #[test]
    fn a_question_in_a_row_ends_what_may_move_it() {
        let mut sessions = side(&["a", "b"]);
        sessions.hold_question(true);
        sessions.apply_active(report(vec![active("b", Running)]), NOW);
        assert_eq!(
            rows(&sessions),
            told(&[("a", None), ("b", Some("Running"))])
        );
    }

    #[test]
    fn a_session_without_a_time_has_just_started_and_says_none() {
        let mut sessions = side(&["a", "b"]);
        sessions.set_tabs(vec![
            tab("a", Some(Idle), false),
            tab("new", Some(Idle), false),
        ]);
        sessions.apply_active(report(Vec::new()), NOW);
        assert_eq!(sessions.row(0).unwrap().key, key("new"));
        let description = sessions.row(0).unwrap().description();
        assert!(!description.contains("19"), "{description}");
    }

    #[test]
    fn only_what_made_can_reach_is_opened_and_deleted() {
        let mut sessions = side(&["away", "service", "tab"]);
        let mut service = active("service", Running);
        service.background = true;
        service.attach = Some("service".to_owned());
        sessions.set_tabs(vec![tab("tab", Some(Idle), false)]);
        sessions.apply_active(report(vec![active("away", Attention), service]), NOW);
        let can = |index: usize| {
            let row = sessions.row(index).unwrap();
            (row.key.id.as_str(), row.can_open(), row.can_delete())
        };
        assert_eq!(can(0), ("away", false, false));
        assert_eq!(can(1), ("service", true, true));
        assert_eq!(can(2), ("tab", true, true));
        let text = |index: usize| sessions.row(index).unwrap().status_text().unwrap();
        assert_eq!(text(0), "Needs attention", "it runs in another terminal");
        assert_eq!(text(1), "In background · Running");
        assert_eq!(text(2), "Idle");
        let description = sessions.row(0).unwrap().description();
        assert!(description.contains("Needs attention"), "{description}");
        assert!(
            description.contains("Running outside Made"),
            "{description}"
        );
    }

    #[test]
    fn the_filter_and_the_notes_cover_both_sections() {
        let mut sessions = side(&["a", "b"]);
        sessions.apply_active(report(vec![active("a", Running)]), NOW);
        sessions.set_filter("title b");
        assert_eq!(sessions.headings(), [None, Some(0.0)]);
        assert_eq!(sessions.row_position(0), HEADING_ROWS);
        sessions.set_filter("title a");
        assert_eq!(sessions.headings(), [Some(0.0), None]);
        sessions.set_filter("neither");
        assert_eq!(sessions.state(), ListState::NoMatch);
        sessions.set_filter("");
        assert_eq!(sessions.recent_note(), None);
        let mut sessions = side(&["a"]);
        sessions.apply_active(report(vec![active("a", Running)]), NOW);
        assert_eq!(sessions.recent_note(), Some("No recent sessions"));
        assert!(sessions.headings()[1].is_some());
    }

    #[test]
    fn a_failed_program_keeps_its_last_answer_for_one_round() {
        let mut rounds = ActiveRounds::default();
        let failed = || ActiveList {
            failures: vec![(SessionProgram::Codex, SourceFailure::TimedOut)],
            ..report(Vec::new())
        };
        let answer = report(vec![active("a", Running)]);
        let codex = SessionProgram::Codex;
        assert!(rounds.settle(codex, answer.clone()).is_some());
        let mut later = answer.clone();
        later.now_ms += 5_000;
        assert_eq!(rounds.settle(codex, later), None, "nothing changed");
        // Another program's answers leave it alone.
        let claude = SessionProgram::Claude;
        assert_eq!(rounds.settle(claude, report(Vec::new())), None);
        assert_eq!(
            rounds.settle(claude, answer.clone()),
            None,
            "it speaks for itself"
        );
        let missing = rounds.settle(claude, no_answer(claude, NOW)).unwrap();
        assert_eq!((missing.sessions.len(), missing.failures.len()), (1, 1));
        assert!(rounds.settle(claude, report(Vec::new())).is_some());
        let kept = rounds.settle(codex, failed()).unwrap();
        assert_eq!((kept.sessions.len(), kept.failures.len()), (1, 1));
        assert_eq!(rounds.settle(codex, failed()).unwrap().sessions, []);
        assert_eq!(rounds.settle(codex, failed()), None);

        let mut sessions = side(&["a"]);
        sessions.apply_active(kept, NOW);
        let text = sessions.failure_text().unwrap();
        assert!(text.contains("Codex"), "{text}");
        assert!(sessions.failure_reasons().contains("too long"));
    }

    #[test]
    fn a_conversation_begun_in_the_chat_is_listed_after_a_restart() {
        use crate::preferences::PreferenceStore;
        if crate::isolated_home::isolated(
            "recent_sessions::tests::a_conversation_begun_in_the_chat_is_listed_after_a_restart",
        ) {
            return;
        }
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        let project = home.join(".claude/projects/-work");
        std::fs::create_dir_all(&project).unwrap();
        for id in ["chat", "script"] {
            let line = serde_json::json!({
                "type": "user", "cwd": home, "entrypoint": "sdk-cli",
                "timestamp": "2026-01-01T00:00:00.000Z",
                "message": {"role": "user", "content": "hello"},
            });
            std::fs::write(project.join(format!("{id}.jsonl")), format!("{line}\n")).unwrap();
        }
        let store = PreferenceStore::new(home.join("preferences"));
        let list = |modes: &TabModes| -> Vec<String> {
            let programs = vec![SessionProgram::Claude];
            let answer = spawn_local_read(programs, modes.clone(), AppWake::default()).unwrap();
            let list = answer.recv().unwrap();
            assert_eq!(list.failures, []);
            list.records.into_iter().map(|record| record.id).collect()
        };
        let modes = TabModes::stored(Some(store.clone()));
        assert_eq!(list(&modes), [""; 0]);
        let begun = (SessionProgram::Claude, "chat".to_owned());
        modes.note_begun(begun).unwrap();
        assert_eq!(list(&modes), ["chat"]);
        assert_eq!(list(&TabModes::stored(Some(store))), ["chat"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_hangs_holds_up_no_other() {
        use std::os::unix::fs::PermissionsExt;
        if crate::isolated_home::isolated(
            "recent_sessions::tests::a_program_that_hangs_holds_up_no_other",
        ) {
            return;
        }
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        let listed = serde_json::json!([{
            "sessionId": "00000000-0000-4000-8000-000000000001", "kind": "interactive",
            "pid": std::process::id(), "cwd": "/", "status": "busy",
        }]);
        for (name, does) in [
            ("claude", format!("echo '{listed}'")),
            ("opencode", "exec sleep 60".to_owned()),
        ] {
            let program = home.join(name);
            std::fs::write(&program, format!("#!/bin/sh\n{does}\n")).unwrap();
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(&program, mode).unwrap();
        }
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", home.display()));
        let programs = vec![SessionProgram::OpenCode, SessionProgram::Claude];
        let interval = Duration::from_secs(60);
        let active = LocalActive::start(PRODUCT, programs, interval, AppWake::default()).unwrap();
        let (first, whole) = active.answers.recv().unwrap();
        assert_eq!((first.sessions.len(), first.failures.len()), (1, 0));
        assert!(!whole, "the other program still has time");
        let (last, _) = active.answers.iter().find(|(_, whole)| *whole).unwrap();
        let timed_out = (SessionProgram::OpenCode, SourceFailure::TimedOut);
        assert_eq!((last.sessions.len(), last.failures), (1, vec![timed_out]));
    }

    #[cfg(unix)]
    #[test]
    fn programs_are_asked_only_while_the_list_can_be_seen() {
        use std::os::unix::fs::PermissionsExt;
        if crate::isolated_home::isolated(
            "recent_sessions::tests::programs_are_asked_only_while_the_list_can_be_seen",
        ) {
            return;
        }
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        let (claude, calls) = (home.join("claude"), home.join("calls"));
        let script = "#!/bin/sh\necho x >> \"$HOME/calls\"\necho '[]'\n";
        std::fs::write(&claude, script).unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", home.display()));
        let count = || {
            std::fs::read_to_string(&calls)
                .unwrap_or_default()
                .lines()
                .count()
        };
        let until = |wanted: usize| {
            let limit = std::time::Instant::now() + Duration::from_secs(20);
            while count() < wanted {
                assert!(std::time::Instant::now() < limit, "{} of {wanted}", count());
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let interval = Duration::from_millis(100);
        let programs = vec![SessionProgram::Claude];
        let active = LocalActive::start(PRODUCT, programs, interval, AppWake::default()).unwrap();
        until(3);
        let first = active.answers.iter().find(|(_, whole)| *whole).unwrap();
        assert_eq!(first.0.sessions, []);
        assert_eq!(active.take(), None, "the same answer is not news");

        let quiet = || {
            // A round that had begun may still end.
            std::thread::sleep(Duration::from_millis(600));
            let before = count();
            std::thread::sleep(Duration::from_millis(600));
            assert_eq!(count(), before);
            before
        };
        active.show(false);
        let before = quiet();
        active.show(true);
        until(before + 2);
        drop(active);
        quiet();
    }
}
