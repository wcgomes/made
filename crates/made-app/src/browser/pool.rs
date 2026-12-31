//! The browsers of this Made: one per conversation of an agent, whichever tab
//! shows it.
//!
//! A tab names the conversations it shows, and gets the browser of the last
//! one. A conversation's browser ends with the last tab that showed it.

use made_platform::browser_endpoint::Endpoint;
use made_remote::browser_link::{Key, PanelLink};

use super::*;
use crate::desktop::Desktops;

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

    /// Whether an open tab shows `conversation` or did.
    fn is_shown(&self, conversation: &Conversation) -> bool {
        let mut tabs = self.tabs.values();
        tabs.any(|tab| tab.shown.iter().any(|(shown, _)| shown == conversation))
    }

    /// Take out the browsers of conversations that no tab shows any more.
    fn unused(&mut self) -> Vec<Arc<Browser>> {
        let unused: Vec<Conversation> = self
            .browsers
            .keys()
            .filter(|key| !self.is_shown(key))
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
    /// It has a browser here, or may control the desktop.
    InUse,
    /// A tab shows it, or did this long ago.
    Shown(Duration),
    /// A tab this many processes away shows no conversation yet.
    Ancestor(usize),
    No,
}

/// Where the browsers of a pool run.
enum Site {
    Here(Places),
    /// On the server of an SSH tab, which has a pool of its own.
    Server(Arc<Host>),
}

/// Where browsers keep their files and what they run.
#[derive(Debug, Clone)]
pub(crate) struct Places {
    /// None where they are not packaged.
    pub(crate) tools: Option<BrowserTools>,
    /// One folder per browser goes here.
    pub(crate) run: PathBuf,
    /// Where they went before [`run_folder`] could choose another place. A Made
    /// that was killed may have left some there.
    pub(crate) former_run: PathBuf,
    pub(crate) notes: PathBuf,
    pub(crate) home: PathBuf,
}

pub(crate) struct Pool {
    site: Site,
    wake: AppWake,
    state: Mutex<State>,
    changed: Condvar,
    /// Pixels per point of the screen in use, as the bits of an `f32`.
    density: AtomicU32,
    /// Where agents' commands arrive.
    endpoints: Mutex<Vec<(Tool, Arc<Endpoint>)>>,
    /// The tools whose commands cannot arrive.
    failed: Mutex<Vec<Tool>>,
    /// None in the pool of a server.
    desktops: Option<Desktops>,
}

const ABSENT: &str = "browser unavailable: agent-browser is not beside Made";

impl Pool {
    fn at(site: Site, desktops: Option<Desktops>, wake: AppWake) -> Arc<Self> {
        Arc::new(Self {
            site,
            wake,
            state: Mutex::default(),
            changed: Condvar::new(),
            density: AtomicU32::new(1.0_f32.to_bits()),
            endpoints: Mutex::default(),
            failed: Mutex::default(),
            desktops,
        })
    }

    #[cfg(test)]
    pub(crate) fn new(places: Places, wake: AppWake) -> Arc<Self> {
        Self::with_desktops(places, None, wake)
    }

    pub(crate) fn with_desktops(
        places: Places,
        desktops: Option<Desktops>,
        wake: AppWake,
    ) -> Arc<Self> {
        let pool = Self::at(Site::Here(places.clone()), desktops, wake);
        if let Some(tools) = places.tools.clone() {
            let _ = std::thread::Builder::new()
                .name("made-browser-cleanup".to_owned())
                .spawn(move || {
                    Folder::discard_left(&places.run, &tools.cli);
                    Folder::discard_left(&places.former_run, &tools.cli);
                    places.chrome(&tools).remove_old();
                });
        }
        pool
    }

    pub(crate) fn desktops(&self) -> Option<&Desktops> {
        self.desktops.as_ref()
    }

    /// Whether the tabs of this pool can have `tool`.
    pub(super) fn offers(&self, tool: Tool) -> bool {
        self.cli(tool).is_some() && !lock(&self.failed).contains(&tool)
    }

    /// The pool of an SSH tab: its browsers run on the server that the user
    /// calls `name`. `cli` is the browser command for that server.
    pub(super) fn of_server(name: String, cli: PathBuf, wake: &AppWake) -> Arc<Self> {
        let host = Arc::new(Host::new(name, cli, wake.clone()));
        Self::at(Site::Server(host), None, wake.clone())
    }

    pub(super) fn server(&self) -> Option<&Arc<Host>> {
        match &self.site {
            Site::Here(_) => None,
            Site::Server(host) => Some(host),
        }
    }

    /// The tab is connected to its server, and `link` leads to its browsers.
    pub(super) fn connect(self: &Arc<Self>, link: PanelLink) {
        if let Some(host) = self.server() {
            let pool = Arc::downgrade(self);
            host.connect(link, move || {
                if let Some(pool) = pool.upgrade() {
                    pool.follow_server();
                }
            });
        }
    }

    /// Have the browsers that the server has.
    pub(super) fn follow_server(&self) {
        let Some(host) = self.server() else {
            return;
        };
        let told = host.told();
        let own = |key: &Key| {
            Some(Conversation {
                agent: integration(&key.agent)?.descriptor().key,
                id: key.id.clone(),
            })
        };
        let mut guard = lock(&self.state);
        let state = &mut *guard;
        // Here only the server tells them.
        state.roots.clear();
        for (key, root) in &told.roots {
            if let Some(key) = own(key) {
                state.roots.insert(key, Root::Found(root.id.clone()));
            }
        }
        // The only one of this pool.
        let Some(tab) = state.tabs.values_mut().next() else {
            return;
        };
        let mut before: Vec<(Option<Conversation>, Arc<Browser>)> = state
            .browsers
            .drain()
            .map(|(key, browser)| (Some(key), browser))
            .collect();
        before.extend(tab.early.take().map(|browser| (None, browser)));
        for info in &told.browsers {
            let id = |browser: &Browser| match &browser.launcher.place {
                Place::Server(browser) => Some(browser.id),
                Place::Local(_) => None,
            };
            let known = before
                .iter()
                .position(|(_, browser)| id(browser) == Some(info.browser));
            let browser = if let Some(index) = known {
                before.swap_remove(index).1
            } else {
                let place = Place::Server(host.browser(info.browser));
                match Browser::new(place, self.density(), &self.wake) {
                    Ok(browser) => Arc::new(browser),
                    Err(_) => continue,
                }
            };
            browser.follow(info);
            match info.key.as_ref().map(own) {
                Some(Some(key)) => {
                    if tab.shown.is_empty() {
                        // An agent used it before it named its conversation.
                        tab.shown.push((key.clone(), Instant::now()));
                    }
                    state.browsers.insert(key, browser);
                }
                Some(None) => {}
                None => tab.early = Some(browser),
            }
        }
        // Those the server does not know yet stay, unless it had another one
        // for the same conversation. The others ended there.
        for (key, browser) in before {
            let expected = match &browser.launcher.place {
                Place::Server(browser) => browser.is_expected(),
                Place::Local(_) => false,
            };
            if browser.told.load(Ordering::Acquire) || !expected {
                continue;
            }
            match key {
                Some(key) => {
                    state.browsers.entry(key).or_insert(browser);
                }
                None => {
                    tab.early.get_or_insert(browser);
                }
            }
        }
        drop(guard);
        self.changed.notify_all();
    }

    fn density(&self) -> f32 {
        f32::from_bits(self.density.load(Ordering::Relaxed))
    }

    /// The pool of this process, made for its first tab, unless no tool is
    /// packaged. Also tells why a tool is not there.
    pub(crate) fn of_process(paths: &AppPaths, wake: &AppWake) -> (Option<Arc<Self>>, Vec<String>) {
        let mut shared = lock(&POOL);
        let pool = shared.clone().or_else(|| {
            let places = Places {
                tools: BrowserTools::packaged(),
                run: run_folder(&paths.temp_dir),
                former_run: paths.temp_dir.join(TOOLS_DIR),
                notes: paths.data_dir.join(TOOLS_DIR),
                home: std::env::home_dir().unwrap_or_default(),
            };
            let desktop = crate::desktop::Places::of(paths);
            (places.tools.is_some() || desktop.cli.is_some()).then(|| {
                let desktops = Desktops::new(desktop, wake.clone());
                Self::with_desktops(places, Some(desktops), wake.clone())
            })
        });
        shared.clone_from(&pool);
        let failures = match &pool {
            Some(pool) => pool.serve(&paths.data_dir),
            None => vec![ABSENT.to_owned()],
        };
        (pool, failures)
    }

    /// Let the commands of the user's agents reach the tools of this pool.
    /// Returns why some of them cannot.
    pub(crate) fn serve(self: &Arc<Self>, data_dir: &Path) -> Vec<String> {
        let mut failures = Vec::new();
        for (tool, name) in [
            (Tool::Browser, "browser"),
            (Tool::Desktop, "desktop control"),
        ] {
            let Some(cli) = self.cli(tool) else {
                if tool == Tool::Browser {
                    failures.push(ABSENT.to_owned());
                }
                continue;
            };
            let mut endpoints = lock(&self.endpoints);
            if endpoints.iter().any(|(served, _)| *served == tool) {
                continue;
            }
            let mut failed = lock(&self.failed);
            failed.retain(|it| *it != tool);
            match commands::serve(self, data_dir, tool, cli) {
                Ok(endpoint) => endpoints.push((tool, endpoint)),
                Err(error) => {
                    failed.push(tool);
                    failures.push(format!("{name} unavailable: {error}"));
                }
            }
        }
        failures
    }

    pub(super) fn cli(&self, tool: Tool) -> Option<&Path> {
        match (&self.site, tool) {
            (Site::Here(places), Tool::Browser) => Some(&places.tools.as_ref()?.cli),
            (Site::Server(host), Tool::Browser) => Some(host.cli()),
            (_, Tool::Desktop) => self.desktops.as_ref()?.cli(),
        }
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
        if let Some(desktops) = &self.desktops {
            desktops.close_tab(tab, |conversation| state.is_shown(conversation));
        }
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
        if let Some(host) = self.server() {
            // It sees the Enters itself.
            host.set_nameless(nameless);
            return;
        }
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
        if lock(&self.state).is_shown(conversation) {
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
        if forgotten || senders.any(|other| other != id) || state.is_shown(conversation) {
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
            // A server looks in its own files and tells what it found.
            None => {
                self.server().is_none()
                    && integration(conversation.agent)
                        .is_some_and(|entry| entry.root_conversation().is_some())
            }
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

    fn show_root(&self, id: TabId, conversation: Conversation) {
        let mut state = lock(&self.state);
        let State { tabs, browsers, .. } = &mut *state;
        let Some(tab) = tabs.get_mut(&id) else {
            return;
        };
        let now = Instant::now();
        if let Some((shown, at)) = tab.shown.last_mut() {
            *at = now;
            if *shown == conversation {
                return;
            }
        }
        if let Some(desktops) = &self.desktops {
            desktops.show(id, &conversation);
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
        let shown = tab.shown.last().map(|(shown, _)| shown.clone());
        drop(state);
        drop(replaced);
        if let (Some(host), Some(shown)) = (self.server(), shown) {
            host.show(&shown);
        }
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
            .or_else(|| self.server()?.wanted())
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
                let browser = self.new_browser(Some(conversation))?;
                browsers.insert(conversation.clone(), Arc::clone(&browser));
                Ok(browser)
            }
            None => {
                if tab.early.is_none() {
                    tab.early = Some(self.new_browser(None)?);
                }
                tab.early
                    .clone()
                    .ok_or_else(|| "browser unavailable".to_owned())
            }
        }
    }

    pub(super) fn choose_chrome(&self, download: bool) -> Result<(), String> {
        match &self.site {
            Site::Here(places) => {
                let tools = places.tools.as_ref().ok_or(ABSENT)?;
                places.chrome(tools).choose(download)
            }
            Site::Server(host) => {
                host.agree();
                Ok(())
            }
        }
    }

    fn new_browser(&self, conversation: Option<&Conversation>) -> Result<Arc<Browser>, String> {
        let density = self.density();
        match &self.site {
            Site::Here(places) => {
                let tools = places.tools.clone().ok_or(ABSENT)?;
                let chrome = places.chrome(&tools);
                Browser::local(tools, &places.run, chrome, density, &self.wake)
            }
            Site::Server(host) => {
                let place = Place::Server(host.create(conversation)?);
                Browser::new(place, density, &self.wake)
            }
        }
        .map(Arc::new)
    }

    pub(super) fn set_density(&self, density: f32) {
        let density = density.clamp(0.5, 4.0);
        self.density.store(density.to_bits(), Ordering::Relaxed);
        if let Some(host) = self.server() {
            host.set_density(density);
        }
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
        tool: Tool,
        conversation: &Conversation,
        ancestors: &[u32],
        deadline: Instant,
    ) -> Known {
        self.find_tab(conversation);
        let mut state = lock(&self.state);
        loop {
            let in_use = match tool {
                Tool::Browser => state.browsers.contains_key(conversation),
                Tool::Desktop => {
                    let desktops = self.desktops.as_ref();
                    desktops.is_some_and(|desktops| desktops.is_on(conversation))
                }
            };
            if in_use {
                return Known::InUse;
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

    /// The state, if an open tab is known to have shown `conversation`. A tab
    /// above a command that has shown none yet takes it.
    fn with_tab(
        &self,
        conversation: &Conversation,
        ancestors: &[u32],
    ) -> Option<MutexGuard<'_, State>> {
        let mut state = lock(&self.state);
        if !state.is_shown(conversation) {
            let (tab, _) = state.tab_of(ancestors)?;
            if !state.tabs[&tab].shown.is_empty() {
                return None;
            }
            drop(state);
            self.show_root(tab, conversation.clone());
            state = lock(&self.state);
        }
        (!state.closed).then_some(state)
    }

    /// The switches, for a desktop command of `conversation`. `None` when no
    /// open tab is known to have shown it.
    pub(crate) fn desktops_for_command(
        &self,
        conversation: &Conversation,
        ancestors: &[u32],
    ) -> Option<&Desktops> {
        drop(self.with_tab(conversation, ancestors)?);
        self.desktops()
    }

    /// The browser for a command of `conversation`, made if there is none.
    /// `None` when no open tab is known to have shown it.
    pub(super) fn for_command(
        &self,
        conversation: &Conversation,
        ancestors: &[u32],
    ) -> Option<Result<Start, String>> {
        let mut state = self.with_tab(conversation, ancestors)?;
        if let Some(browser) = state.browsers.get(conversation) {
            return Some(Ok(browser.start()));
        }
        let made = self.new_browser(Some(conversation)).map(|browser| {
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
        for (_, endpoint) in lock(&self.endpoints).drain(..) {
            endpoint.close();
        }
        let mut state = lock(&self.state);
        state.closed = true;
        let mut ended: Vec<_> = state.browsers.drain().map(|(_, browser)| browser).collect();
        ended.extend(state.tabs.values_mut().filter_map(|tab| tab.early.take()));
        drop(state);
        self.changed.notify_all();
        if let Some(desktops) = &self.desktops {
            desktops.end_all();
        }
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
    pub(super) fn chrome(&self, tools: &BrowserTools) -> Chrome {
        Chrome::new(&tools.cli, &self.home, &self.notes, &self.run)
    }
}
