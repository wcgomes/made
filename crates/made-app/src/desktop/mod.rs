//! Whether the agent of a conversation may operate the applications on this
//! computer with the packaged `agent-desktop` CLI.
//!
//! Each conversation has a switch that only the user turns on. Nothing of the
//! tool runs, and the system is asked nothing, while every switch is off.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use made_platform::browser_endpoint::Answer;
use made_platform::desktop_access::{self, Access};
use made_platform::desktop_folder::Folder;
use made_platform::{AppPaths, PlatformFamily};

use crate::browser::{in_use, Conversation, TabId};
use crate::wake::AppWake;

mod view;

pub(crate) use view::DesktopView;

/// Folder of the CLI in a development build.
const TOOLS_DIR: &str = "desktop";
/// Folder of the tool's state.
const STATE_DIR: &str = "agent-desktop";

const OFF: &str = "Agent Desktop is off in this conversation, and only the user can turn it on: \
    ask them to click Agent Desktop at the top right of the tab, then run the command again.";
const NEEDS_PERMISSION: &str = "The system does not let Made control applications yet: ask the \
    user to click Agent Desktop at the top right of the tab, which says how to allow it, then run the \
    command again.";
/// When the state of a closed conversation is removed, after its tab closed. A
/// command that was allowed before can still run then and write it again.
const DISCARD_AFTER: [Duration; 5] = [
    Duration::ZERO,
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];

const NO_FOLDER: &str = "Made could not prepare its folder for this command: tell the user.";

/// What the control shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Status {
    Off,
    On,
    /// The application is the one that the last command named.
    InUse {
        application: Option<String>,
    },
    NeedsPermission,
    /// One sentence for the user says why.
    Unavailable(String),
}

/// Where the tool is and where it keeps its state.
pub(crate) struct Places {
    /// None where it is not packaged.
    pub(crate) cli: Option<PathBuf>,
    pub(crate) folder: Folder,
    pub(crate) data_dir: PathBuf,
}

impl Places {
    pub(crate) fn of(paths: &AppPaths) -> Self {
        Self {
            cli: packaged(),
            folder: Folder::new(paths.temp_dir.join(STATE_DIR)),
            data_dir: paths.data_dir.clone(),
        }
    }
}

/// The CLI beside the running executable, if it is packaged.
fn packaged() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let name = format!("agent-desktop{}", std::env::consts::EXE_SUFFIX);
    [dir.join(&name), dir.join(TOOLS_DIR).join(&name)]
        .into_iter()
        .find(|cli| cli.is_file())
}

/// What reaches the system, which tests replace.
struct System {
    ask: Ask,
    open_settings: Box<dyn Fn() -> std::io::Result<()> + Send + Sync>,
    /// How often it is asked again.
    every: Option<Duration>,
}

type Ask = Box<dyn Fn(&Path, &Path) -> Access + Send + Sync>;

#[derive(Default)]
struct Switch {
    on: bool,
    /// The tool's session, from the first command on.
    session: Option<String>,
    /// When the last command came, and what it named.
    used: Option<Instant>,
    application: Option<String>,
    /// The last command of an answer that ended.
    answered: Option<Instant>,
}

#[derive(Default)]
struct Tab {
    shown: Option<Conversation>,
    /// Turned on before any conversation was known.
    early: bool,
}

#[derive(Default)]
struct State {
    tabs: HashMap<TabId, Tab>,
    switches: HashMap<Conversation, Switch>,
    /// What the system said last, while a switch is on.
    access: Option<Access>,
    /// It was asked since a switch was last turned on.
    checked: bool,
    /// A thread asks it again and again.
    watching: bool,
    /// That thread has to ask now.
    ask_now: bool,
    closed: bool,
}

impl State {
    fn any_on(&self) -> bool {
        self.switches.values().any(|switch| switch.on) || self.tabs.values().any(|tab| tab.early)
    }

    /// With the last switch, what the system said is forgotten.
    fn settle(&mut self) {
        if !self.any_on() {
            self.access = None;
            self.checked = false;
        }
    }

    fn is_on(&self, conversation: &Conversation) -> bool {
        self.switches
            .get(conversation)
            .is_some_and(|switch| switch.on)
    }
}

struct Inner {
    places: Places,
    wake: AppWake,
    system: System,
    state: Mutex<State>,
    changed: Condvar,
}

/// The switches of all conversations in this Made. Its lock is taken inside
/// that of the pool, and never the other way round.
pub(crate) struct Desktops(Arc<Inner>);

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Desktops {
    pub(crate) fn new(places: Places, wake: AppWake) -> Self {
        let every = match PlatformFamily::current() {
            PlatformFamily::MacOs => Some(Duration::from_secs(2)),
            PlatformFamily::Linux => Some(Duration::from_secs(30)),
            // It has no permission that could change.
            PlatformFamily::Windows => None,
        };
        let system = System {
            ask: Box::new(desktop_access::access),
            open_settings: Box::new(desktop_access::open_permission_settings),
            every,
        };
        Self::with(places, wake, system)
    }

    fn with(places: Places, wake: AppWake, system: System) -> Self {
        if places.cli.is_some() {
            let folder = places.folder.clone();
            let _ = std::thread::Builder::new()
                .name("made-desktop-cleanup".to_owned())
                .spawn(move || folder.discard_left());
        }
        Self(Arc::new(Inner {
            places,
            wake,
            system,
            state: Mutex::default(),
            changed: Condvar::new(),
        }))
    }

    pub(crate) fn cli(&self) -> Option<&Path> {
        self.0.places.cli.as_deref()
    }

    /// `tab` shows `conversation` now.
    pub(crate) fn show(&self, tab: TabId, conversation: &Conversation) {
        let mut state = lock(&self.0.state);
        let tab = state.tabs.entry(tab).or_default();
        let early = std::mem::take(&mut tab.early);
        tab.shown = Some(conversation.clone());
        if early {
            state.switches.entry(conversation.clone()).or_default().on = true;
        }
    }

    /// `tab` closed. `shown` tells which conversations others still show.
    pub(crate) fn close_tab(&self, tab: TabId, shown: impl Fn(&Conversation) -> bool) {
        let mut state = lock(&self.0.state);
        state.tabs.remove(&tab);
        let mut sessions = Vec::new();
        state.switches.retain(|conversation, switch| {
            let stays = shown(conversation);
            if !stays {
                sessions.extend(switch.session.take());
            }
            stays
        });
        state.settle();
        drop(state);
        self.0.changed.notify_all();
        if !sessions.is_empty() {
            let inner = Arc::clone(&self.0);
            let _ = std::thread::Builder::new()
                .name("made-desktop-cleanup".to_owned())
                .spawn(move || inner.discard(&sessions));
        }
    }

    /// The user turns the switch of what `tab` shows `on` or off.
    pub(crate) fn switch(&self, tab: TabId, on: bool) {
        let mut state = lock(&self.0.state);
        if state.closed || self.cli().is_none() {
            return;
        }
        let entry = state.tabs.entry(tab).or_default();
        if let Some(conversation) = entry.shown.clone() {
            state.switches.entry(conversation).or_default().on = on;
        } else {
            entry.early = on;
        }
        state.settle();
        if on {
            state.checked = false;
            state.ask_now = true;
            if !state.watching {
                let inner = Arc::clone(&self.0);
                state.watching = std::thread::Builder::new()
                    .name("made-desktop-access".to_owned())
                    .spawn(move || inner.watch())
                    .is_ok();
            }
        }
        drop(state);
        self.0.changed.notify_all();
    }

    /// Open the page where the user gives Made the permission.
    pub(crate) fn open_settings(&self) -> std::io::Result<()> {
        (self.0.system.open_settings)()
    }

    /// Whether the system was asked since the user last turned a switch on.
    pub(crate) fn is_checked(&self) -> bool {
        lock(&self.0.state).checked
    }

    /// What the control of `tab` shows. `answering` tells whether its agent is
    /// at work, if known.
    pub(crate) fn status(&self, tab: TabId, answering: impl FnOnce() -> Option<bool>) -> Status {
        let state = lock(&self.0.state);
        let Some(tab) = state.tabs.get(&tab) else {
            return Status::Off;
        };
        let switch = tab.shown.as_ref().and_then(|it| state.switches.get(it));
        if !tab.early && !switch.is_some_and(|switch| switch.on) {
            return Status::Off;
        }
        match &state.access {
            Some(Access::NeedsPermission) => return Status::NeedsPermission,
            Some(Access::Unavailable(reason)) => return Status::Unavailable(reason.clone()),
            Some(Access::Ready) | None => {}
        }
        let Some((conversation, switch)) = tab.shown.clone().zip(switch) else {
            return Status::On;
        };
        let (used, answered) = (switch.used, switch.answered);
        let application = switch.application.clone();
        drop(state);
        let (in_use, ended) = in_use(used, answered, answering);
        if ended.is_some() {
            if let Some(switch) = lock(&self.0.state).switches.get_mut(&conversation) {
                switch.answered = ended;
            }
        }
        if in_use {
            Status::InUse { application }
        } else {
            Status::On
        }
    }

    pub(crate) fn is_on(&self, conversation: &Conversation) -> bool {
        lock(&self.0.state).is_on(conversation)
    }

    /// What a command of `conversation` gets, which names `application`. Waits
    /// for the system.
    pub(crate) fn answer(
        &self,
        conversation: &Conversation,
        application: Option<String>,
    ) -> Answer {
        let off = || Answer::NotReady(OFF.to_owned());
        let Some(cli) = self.cli().filter(|_| self.is_on(conversation)) else {
            return off();
        };
        let access = (self.0.system.ask)(cli, self.0.places.folder.path());
        let mut state = lock(&self.0.state);
        self.0.discard_if_closed(&state);
        // The user may have turned it off meanwhile.
        if state.closed || !state.is_on(conversation) {
            return off();
        }
        self.0.learn(&mut state, access.clone());
        match access {
            Access::NeedsPermission => return Answer::NotReady(NEEDS_PERMISSION.to_owned()),
            Access::Unavailable(reason) => return Answer::Refused(reason),
            Access::Ready => {}
        }
        let Some(switch) = state.switches.get_mut(conversation) else {
            return off();
        };
        // The lock keeps the folder from coming back once it was removed.
        let env = match &switch.session {
            Some(session) => Ok(session.clone()),
            None => Folder::new_session(),
        }
        .and_then(|session| {
            let env = self.0.places.folder.env(&session)?;
            switch.session = Some(session);
            Ok(env)
        });
        let Ok(env) = env else {
            return Answer::Refused(NO_FOLDER.to_owned());
        };
        switch.used = Some(Instant::now());
        switch.application = application;
        drop(state);
        self.0.wake.wake();
        Answer::Run {
            cli: cli.to_path_buf(),
            env,
        }
    }

    /// Made quits, or is about to be replaced. Waits for nothing.
    pub(crate) fn end_all(&self) {
        let mut state = lock(&self.0.state);
        *state = State {
            closed: true,
            ..State::default()
        };
        drop(state);
        self.0.changed.notify_all();
        self.0.discard_if_closed(&lock(&self.0.state));
    }
}

impl Drop for Desktops {
    fn drop(&mut self) {
        lock(&self.0.state).closed = true;
        self.0.changed.notify_all();
    }
}

impl Inner {
    /// Remove the state once Made quits. The tool makes its folder again when
    /// it is asked for the permission on Linux, so also after such a question.
    fn discard_if_closed(&self, state: &State) {
        if state.closed && self.places.cli.is_some() {
            self.places.folder.discard_all(&self.places.data_dir);
        }
    }

    fn discard(&self, sessions: &[String]) {
        let began = Instant::now();
        for after in DISCARD_AFTER {
            let mut state = lock(&self.state);
            loop {
                let left = after.saturating_sub(began.elapsed());
                // At its end Made removes them all.
                if state.closed || left.is_zero() {
                    break;
                }
                state = self
                    .changed
                    .wait_timeout(state, left)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            let closed = state.closed;
            drop(state);
            for session in sessions {
                self.places.folder.discard(session);
            }
            if closed {
                return;
            }
        }
    }

    /// Keep what the system said, and draw it if it is news.
    fn learn(&self, state: &mut State, access: Access) {
        let news = !state.checked || state.access.as_ref() != Some(&access);
        state.checked = true;
        state.access = Some(access);
        if news {
            self.wake.wake();
        }
    }

    /// Ask the system for as long as a switch is on.
    fn watch(&self) {
        let Some(cli) = self.places.cli.as_deref() else {
            return;
        };
        loop {
            lock(&self.state).ask_now = false;
            let access = (self.system.ask)(cli, self.places.folder.path());
            let mut state = lock(&self.state);
            self.discard_if_closed(&state);
            if !state.closed && state.any_on() && !state.ask_now {
                self.learn(&mut state, access);
            }
            let asked = Instant::now();
            loop {
                if state.closed || !state.any_on() {
                    state.watching = false;
                    return;
                }
                if state.ask_now {
                    break;
                }
                let Some(every) = self.system.every else {
                    state.watching = false;
                    return;
                };
                let left = every.saturating_sub(asked.elapsed());
                if left.is_zero() {
                    break;
                }
                state = self
                    .changed
                    .wait_timeout(state, left)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
