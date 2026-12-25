//! The browsers of this Made: one per conversation of an agent, whichever tab
//! shows it.
//!
//! A tab names the conversations it shows, and gets the browser of the last
//! one. A conversation's browser ends with the last tab that showed it.

use made_platform::browser_endpoint::Endpoint;

use super::*;

/// When a conversation whose parent was not found is looked up again: a new
/// one may not be stored yet.
const LOOK_AGAIN: Duration = Duration::from_secs(2);

/// A turn begins at most this long after the Enter that sent the message.
const TURN_AFTER_ENTER: Duration = Duration::from_secs(3);

/// Agents record the start of a turn in whole milliseconds.
const TURN_PRECISION: Duration = Duration::from_millis(1);

/// How many of the last Enters are remembered.
const MAX_ENTERS: usize = 1024;

/// A conversation of an agent.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Conversation {
    /// The key of the agent's integration.
    pub agent: &'static str,
    pub id: String,
}

/// One tab, for as long as it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct TabId(u64);

#[derive(Default)]
struct Tab {
    /// The process of its terminal.
    root: Option<u32>,
    /// What it showed and when it last did; the last one is on screen.
    shown: Vec<(Conversation, Instant)>,
    /// What the user opened before any conversation was known.
    early: Option<Arc<Browser>>,
    /// The agent it was opened for, while that names no conversation.
    nameless: Option<&'static str>,
    /// When the user last sent a line to its terminal.
    enter: Option<Instant>,
}

enum Root {
    Looking,
    Found(String),
    /// Not found at this time.
    Missing(Instant),
}

#[derive(Default)]
struct State {
    tabs: HashMap<TabId, Tab>,
    /// The last Enters in any tab, also in those closed since, the newest at
    /// the end. By the clock of the day, which goes on while the computer
    /// sleeps and is the one that agents record.
    enters: VecDeque<(TabId, SystemTime)>,
    browsers: HashMap<Conversation, Arc<Browser>>,
    /// The conversation that each one belongs to, where agents name their
    /// subagents' too.
    roots: HashMap<Conversation, Root>,
    next: u64,
    /// Made quits: no browser starts any more.
    closed: bool,
}

impl State {
    /// `conversation`, or the one it belongs to, as far as that is known.
    fn known_root(&self, conversation: &Conversation) -> Conversation {
        let id = match self.roots.get(conversation) {
            Some(Root::Found(root)) => root,
            _ => &conversation.id,
        };
        Conversation {
            agent: conversation.agent,
            id: id.clone(),
        }
    }

    /// Take out the browsers of conversations that no tab shows any more.
    fn unused(&mut self) -> Vec<Arc<Browser>> {
        let tabs = &self.tabs;
        let unused: Vec<Conversation> = self
            .browsers
            .keys()
            .filter(|key| {
                !tabs
                    .values()
                    .any(|tab| tab.shown.iter().any(|(shown, _)| shown == *key))
            })
            .cloned()
            .collect();
        unused
            .iter()
            .filter_map(|key| self.browsers.remove(key))
            .collect()
    }

    /// The tab nearest to the start of `ancestors`, and how far it is.
    fn tab_of(&self, ancestors: &[u32]) -> Option<(TabId, usize)> {
        ancestors.iter().enumerate().find_map(|(distance, pid)| {
            let tab = self.tabs.iter().find(|(_, tab)| tab.root == Some(*pid))?;
            Some((*tab.0, distance))
        })
    }
}

/// How well this Made knows a conversation, to choose among several Mades.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Known {
    HasBrowser,
    /// A tab shows it, or did this long ago.
    Shown(Duration),
    /// A tab this many processes away shows no conversation yet.
    Ancestor(usize),
    No,
}

/// Where browsers keep their files and what they run.
#[derive(Debug, Clone)]
pub(crate) struct Places {
    pub(crate) tools: BrowserTools,
    /// One folder per browser goes here.
    pub(crate) run: PathBuf,
    pub(crate) notes: PathBuf,
    pub(crate) home: PathBuf,
}

pub(crate) struct Pool {
    places: Places,
    wake: AppWake,
    state: Mutex<State>,
    changed: Condvar,
    /// Pixels per point of the screen in use, as the bits of an `f32`.
    density: AtomicU32,
    /// Where agents' commands arrive.
    endpoint: Mutex<Option<Arc<Endpoint>>>,
}

impl Pool {
    pub(crate) fn new(places: Places, wake: AppWake) -> Arc<Self> {
        let pool = Arc::new(Self {
            places,
            wake,
            state: Mutex::default(),
            changed: Condvar::new(),
            density: AtomicU32::new(1.0_f32.to_bits()),
            endpoint: Mutex::default(),
        });
        let places = pool.places.clone();
        let _ = std::thread::Builder::new()
            .name("made-browser-cleanup".to_owned())
            .spawn(move || {
                discard_left(&places);
                places.chrome().remove_old();
            });
        pool
    }

    /// The pool of this process, made for its first tab. `Err` tells why there
    /// is none.
    pub(crate) fn of_process(paths: &AppPaths, wake: &AppWake) -> Result<Arc<Self>, String> {
        let mut pool = lock(&POOL);
        if let Some(pool) = pool.as_ref() {
            return Ok(Arc::clone(pool));
        }
        let tools = BrowserTools::packaged()
            .ok_or("browser unavailable: agent-browser is not beside Made")?;
        let places = Places {
            tools,
            run: paths.temp_dir.join(TOOLS_DIR),
            notes: paths.data_dir.join(TOOLS_DIR),
            home: std::env::home_dir().unwrap_or_default(),
        };
        let made = Self::new(places, wake.clone());
        made.serve(&paths.data_dir)?;
        *pool = Some(Arc::clone(&made));
        Ok(made)
    }

    /// Let the commands of the user's agents reach these browsers.
    pub(super) fn serve(self: &Arc<Self>, data_dir: &Path) -> Result<(), String> {
        let endpoint = commands::serve(self, data_dir)
            .map_err(|error| format!("browser unavailable: {error}"))?;
        *lock(&self.endpoint) = Some(endpoint);
        Ok(())
    }

    pub(super) fn cli(&self) -> &Path {
        &self.places.tools.cli
    }

    /// The conversation that `conversation` belongs to. May read a file.
    pub(super) fn root(&self, conversation: &Conversation) -> Conversation {
        let lookup = integration(conversation.agent).and_then(|entry| entry.root_conversation());
        if let Some(lookup) = lookup {
            if !matches!(
                lock(&self.state).roots.get(conversation),
                Some(Root::Found(_))
            ) {
                let root = lookup(&conversation.id)
                    .map_or_else(|| Root::Missing(Instant::now()), Root::Found);
                lock(&self.state).roots.insert(conversation.clone(), root);
            }
        }
        lock(&self.state).known_root(conversation)
    }

    pub(crate) fn open_tab(&self) -> TabId {
        let mut state = lock(&self.state);
        state.next += 1;
        let tab = TabId(state.next);
        state.tabs.insert(tab, Tab::default());
        tab
    }

    /// Ends the browsers that no other tab shows.
    pub(crate) fn close_tab(&self, tab: TabId) {
        let mut state = lock(&self.state);
        let closed = state.tabs.remove(&tab);
        let unused = state.unused();
        drop(state);
        drop((closed, unused));
    }

    pub(crate) fn set_root(&self, tab: TabId, root: Option<u32>) {
        if let Some(tab) = lock(&self.state).tabs.get_mut(&tab) {
            tab.root = root;
        }
    }

    /// `tab` was opened for the agent `nameless`, which names no conversation
    /// now, and the user last sent it a line at `enter`.
    pub(super) fn note(&self, tab: TabId, nameless: Option<&'static str>, enter: Option<Instant>) {
        let mut state = lock(&self.state);
        let Some(entry) = state.tabs.get_mut(&tab) else {
            return;
        };
        entry.nameless = nameless;
        if let Some(at) = enter.filter(|enter| entry.enter != Some(*enter)) {
            entry.enter = enter;
            if state.enters.len() == MAX_ENTERS {
                state.enters.pop_front();
            }
            state
                .enters
                .push_back((tab, SystemTime::now() - at.elapsed()));
        }
    }

    /// Find the tab of a conversation that its agent has not named yet: the
    /// user sent its message there, so its turn began right after an Enter in
    /// that tab. An Enter in any other tab at that time leaves it unknown,
    /// also when that tab was closed since. Reads a file.
    fn find_tab(&self, conversation: &Conversation) {
        let turn = integration(conversation.agent).and_then(|entry| entry.turn_start());
        if let Some(turn) = turn {
            self.find_tab_with(conversation, |id| turn(id, TURN_AFTER_ENTER));
        }
    }

    pub(super) fn find_tab_with(
        &self,
        conversation: &Conversation,
        turn: impl FnOnce(&str) -> Option<SystemTime>,
    ) {
        let shown = |state: &State| {
            let mut tabs = state.tabs.values();
            tabs.any(|tab| tab.shown.iter().any(|(shown, _)| shown == conversation))
        };
        if shown(&lock(&self.state)) {
            return;
        }
        let Some(began) = turn(&conversation.id) else {
            return;
        };
        let state = lock(&self.state);
        let first = began - TURN_AFTER_ENTER;
        let forgotten = state.enters.len() == MAX_ENTERS && state.enters[0].1 >= first;
        let mut senders = state
            .enters
            .iter()
            .filter(|(_, enter)| (first..=began + TURN_PRECISION).contains(enter))
            .map(|(tab, _)| *tab);
        let Some(id) = senders.next() else {
            return;
        };
        if forgotten || senders.any(|other| other != id) || shown(&state) {
            return;
        }
        let waits = |tab: &Tab| tab.nameless == Some(conversation.agent);
        if !state.tabs.get(&id).is_some_and(waits) {
            return;
        }
        drop(state);
        self.show_root(id, conversation.clone());
        self.wake.wake();
    }

    /// `tab` shows `conversation` now, or one that belongs to it.
    pub(crate) fn show(self: &Arc<Self>, tab: TabId, conversation: Conversation) {
        let mut state = lock(&self.state);
        let look = match state.roots.get(&conversation) {
            // Until it is known, the tab shows what it showed.
            Some(Root::Looking) => return,
            Some(Root::Found(_)) => false,
            Some(Root::Missing(at)) => at.elapsed() >= LOOK_AGAIN,
            None => integration(conversation.agent)
                .is_some_and(|entry| entry.root_conversation().is_some()),
        };
        if look {
            state.roots.insert(conversation.clone(), Root::Looking);
            drop(state);
            let pool = Arc::clone(self);
            let _ = std::thread::Builder::new()
                .name("made-browser-parent".to_owned())
                .spawn(move || {
                    pool.root(&conversation);
                    pool.wake.wake();
                });
            return;
        }
        let conversation = state.known_root(&conversation);
        drop(state);
        self.show_root(tab, conversation);
    }

    fn show_root(&self, tab: TabId, conversation: Conversation) {
        let mut state = lock(&self.state);
        let State { tabs, browsers, .. } = &mut *state;
        let Some(tab) = tabs.get_mut(&tab) else {
            return;
        };
        let now = Instant::now();
        if let Some((shown, at)) = tab.shown.last_mut() {
            *at = now;
            if *shown == conversation {
                return;
            }
        }
        let early = tab.early.take();
        tab.shown.retain(|(shown, _)| *shown != conversation);
        tab.shown.push((conversation.clone(), now));
        let mut replaced = None;
        if let Some(early) = early {
            if let std::collections::hash_map::Entry::Vacant(free) = browsers.entry(conversation) {
                free.insert(early);
            } else {
                replaced = Some(early);
            }
        }
        drop(state);
        drop(replaced);
        self.changed.notify_all();
    }

    pub(crate) fn shown(&self, tab: TabId) -> Option<Conversation> {
        let state = lock(&self.state);
        let (shown, _) = state.tabs.get(&tab)?.shown.last()?;
        Some(shown.clone())
    }

    /// The browser of what `tab` shows, if one was used.
    pub(super) fn browser(&self, tab: TabId) -> Option<Arc<Browser>> {
        let state = lock(&self.state);
        let tab = state.tabs.get(&tab)?;
        match tab.shown.last() {
            Some((conversation, _)) => state.browsers.get(conversation),
            None => tab.early.as_ref(),
        }
        .cloned()
    }

    /// The browser of a conversation of `tab` that waits for the user.
    pub(super) fn waiting(&self, tab: TabId) -> Option<Setup> {
        let state = lock(&self.state);
        let tab = state.tabs.get(&tab)?;
        tab.shown
            .iter()
            .filter_map(|(conversation, _)| state.browsers.get(conversation))
            .chain(tab.early.as_ref())
            .find_map(|browser| lock(&browser.shared.page).setup)
    }

    /// The browser of what `tab` shows, made if there is none.
    pub(super) fn obtain(&self, tab: TabId) -> Result<Arc<Browser>, String> {
        let mut state = lock(&self.state);
        let closed = state.closed;
        let State { tabs, browsers, .. } = &mut *state;
        let tab = tabs
            .get_mut(&tab)
            .filter(|_| !closed)
            .ok_or("browser unavailable: the tab is closed")?;
        match tab.shown.last() {
            Some((conversation, _)) => {
                if let Some(browser) = browsers.get(conversation) {
                    return Ok(Arc::clone(browser));
                }
                let browser = self.new_browser()?;
                browsers.insert(conversation.clone(), Arc::clone(&browser));
                Ok(browser)
            }
            None => {
                if tab.early.is_none() {
                    tab.early = Some(self.new_browser()?);
                }
                tab.early
                    .clone()
                    .ok_or_else(|| "browser unavailable".to_owned())
            }
        }
    }

    pub(super) fn choose_chrome(&self, download: bool) -> Result<(), String> {
        self.places.chrome().choose(download)
    }

    fn new_browser(&self) -> Result<Arc<Browser>, String> {
        let places = &self.places;
        let dir = places.run.join(folder_name());
        let density = f32::from_bits(self.density.load(Ordering::Relaxed));
        let chrome = places.chrome();
        Browser::new(places.tools.clone(), dir, chrome, density, &self.wake).map(Arc::new)
    }

    pub(super) fn set_density(&self, density: f32) {
        let density = density.clamp(0.5, 4.0);
        self.density.store(density.to_bits(), Ordering::Relaxed);
    }

    /// End the browser of what `tab` shows. The next use starts a new one.
    pub(crate) fn quit(&self, tab: TabId) {
        let mut state = lock(&self.state);
        let State { tabs, browsers, .. } = &mut *state;
        let ended = tabs.get_mut(&tab).and_then(|tab| match tab.shown.last() {
            Some((conversation, _)) => browsers.remove(conversation),
            None => tab.early.take(),
        });
        drop(state);
        drop(ended);
    }

    /// Draw what changed.
    pub(super) fn wake(&self) {
        self.wake.wake();
    }

    /// How well a command's conversation is known, waiting until `deadline` for
    /// the report of a new one: the first command can arrive before it.
    /// `ancestors` are the processes above the command, nearest first.
    pub(crate) fn known(
        &self,
        conversation: &Conversation,
        ancestors: &[u32],
        deadline: Instant,
    ) -> Known {
        self.find_tab(conversation);
        let mut state = lock(&self.state);
        loop {
            if state.browsers.contains_key(conversation) {
                return Known::HasBrowser;
            }
            let shown = state.tabs.values().filter_map(|tab| {
                let index = tab.shown.iter().position(|(key, _)| key == conversation)?;
                Some(if index + 1 == tab.shown.len() {
                    Duration::ZERO
                } else {
                    tab.shown[index].1.elapsed()
                })
            });
            if let Some(ago) = shown.min() {
                return Known::Shown(ago);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let nearest = state.tab_of(ancestors);
            if left.is_zero() || state.closed {
                return match nearest {
                    Some((tab, distance)) if state.tabs[&tab].shown.is_empty() => {
                        Known::Ancestor(distance)
                    }
                    _ => Known::No,
                };
            }
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// The browser for a command of `conversation`, made if there is none.
    /// `None` when no open tab is known to have shown it.
    pub(super) fn for_command(
        &self,
        conversation: &Conversation,
        ancestors: &[u32],
    ) -> Option<Result<Start, String>> {
        let mut state = lock(&self.state);
        let shown = |tab: &Tab| tab.shown.iter().any(|(key, _)| key == conversation);
        if !state.tabs.values().any(shown) {
            let (tab, _) = state.tab_of(ancestors)?;
            if !state.tabs[&tab].shown.is_empty() {
                return None;
            }
            drop(state);
            self.show_root(tab, conversation.clone());
            state = lock(&self.state);
        }
        if state.closed {
            return None;
        }
        if let Some(browser) = state.browsers.get(conversation) {
            return Some(Ok(browser.start()));
        }
        let made = self.new_browser().map(|browser| {
            let start = browser.start();
            state.browsers.insert(conversation.clone(), browser);
            start
        });
        drop(state);
        self.wake.wake();
        Some(made)
    }

    /// Made quits, or is about to be replaced: end every browser now.
    pub(crate) fn end_all(&self) {
        if let Some(endpoint) = lock(&self.endpoint).take() {
            endpoint.close();
        }
        let mut state = lock(&self.state);
        state.closed = true;
        let mut ended: Vec<_> = state.browsers.drain().map(|(_, browser)| browser).collect();
        ended.extend(state.tabs.values_mut().filter_map(|tab| tab.early.take()));
        drop(state);
        self.changed.notify_all();
        // Each one joins those that are closing.
        drop(ended);
        end_closing();
    }
}

static POOL: Mutex<Option<Arc<Pool>>> = Mutex::new(None);

/// End every browser of this process at once.
pub(crate) fn end_all() {
    let pool = lock(&POOL).clone();
    if let Some(pool) = pool {
        pool.end_all();
    }
}

impl Places {
    pub(super) fn chrome(&self) -> Chrome {
        Chrome::new(&self.tools.cli, &self.home, &self.notes, &self.run)
    }
}

/// Unique among running Mades, which `discard_left` tells from it, and short,
/// because it is part of a socket path.
fn folder_name() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.subsec_nanos());
    format!(
        "{:x}-{:x}-{:x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
        nanos & 0xf_ffff
    )
}

/// End the browsers of a Made that was killed, and remove what they left.
fn discard_left(places: &Places) {
    for entry in std::fs::read_dir(&places.run)
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name();
        let owner = name
            .to_str()
            .and_then(|name| name.split_once('-'))
            .and_then(|(owner, _)| u32::from_str_radix(owner, 16).ok());
        if owner.is_some_and(|owner| made_platform::process_parent(owner).is_none()) {
            Folder(entry.path()).discard(&places.tools.cli);
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
