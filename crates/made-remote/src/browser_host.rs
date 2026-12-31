//! The browsers of one SSH tab, on its server.
//!
//! They belong to the tab's supervisor: agents reach them as they reach those
//! of a local tab ([`made_platform::browser_endpoint`]), also while Made is not
//! connected, and Made shows them through a channel ([`crate::browser_link`]).
//! The browser command is not part of the companion: Made sends it when the
//! user agrees.

use crate::{
    browser_link::{
        BrowserInfo, Door, HostLink, HostState, Key, ServerChrome, ToHost, ToPanel, PART,
    },
    grok_subagents, sessions,
};
use made_platform::{
    browser_chrome::{self, Chrome, Step},
    browser_endpoint::{Answer, Claim, Endpoint, Incoming, Reply, Request, Tool},
    browser_folder::{run_folder, Folder},
    AppPaths, Environment,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::{self, Read, Write},
    net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream},
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant, SystemTime},
};

/// What the browser command is called where it is stored.
const CLI: &str = "agent-browser";
/// Containers often have a small `/dev/shm`, which Chrome would fill.
const CHROME_ARGS: [&str; 1] = ["--disable-dev-shm-usage"];
/// How long a command waits for the report of a new conversation. Well below
/// the helper's own limit for all of it.
const CLAIM_WAIT: Duration = Duration::from_secs(3);
/// A turn begins at most this long after the Enter that sent the message.
const TURN_AFTER_ENTER: Duration = Duration::from_secs(3);
/// Agents record the start of a turn in whole milliseconds.
const TURN_PRECISION: Duration = Duration::from_millis(1);
const LOOKUP_LIMIT: Duration = Duration::from_secs(1);
const MAX_ENTERS: usize = 64;
/// How often a running browser is checked, and one that may be starting.
const PRESENCE_POLL: Duration = Duration::from_secs(1);
/// How long a browser that was asked for may take to appear.
const STARTING: Duration = Duration::from_secs(120);
/// Most browsers of one tab, and commands and connections at once.
pub const MAX_BROWSERS: usize = 64;
const MAX_CALLS: usize = 64;
/// Most subagents that Made is told of.
pub const MAX_ROOTS: usize = 256;
const MAX_CONNECTIONS: usize = 64;
/// How long the end of the tab waits for browsers that were quit before it.
const END_WAIT: Duration = Duration::from_secs(5);
/// A stored browser command that no tab used for this long can go.
const UNUSED: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const MAX_CLI_BYTES: u64 = 256 * 1024 * 1024;

const NOT_CONNECTED: &str = "The browser is not on this server yet and Made is not connected to \
    ask the user: run this command again when they are back.";
const ENDED: &str = "The user closed this conversation's browser.";

/// Where browsers keep their files on the server.
#[derive(Debug, Clone)]
pub struct Places {
    /// Where this tab is published to the agents' commands.
    pub data: PathBuf,
    /// One folder per browser goes here.
    pub run: PathBuf,
    /// Where they went before [`run_folder`] could choose another place. A Made
    /// that was killed may have left some there.
    pub former_run: PathBuf,
    /// Looks for a Chrome that the user installed.
    pub chrome: fn() -> Option<PathBuf>,
    /// The user's home folder, where a download goes.
    pub home: PathBuf,
}

impl Places {
    pub fn new(paths: &AppPaths) -> Self {
        Self {
            data: paths.data_dir.clone(),
            run: run_folder(&paths.temp_dir),
            former_run: paths.temp_dir.join("browser"),
            chrome: made_platform::installed_chrome,
            home: std::env::home_dir().unwrap_or_else(|| paths.data_dir.clone()),
        }
    }

    /// The Chrome that `cli` downloads.
    fn download(&self, cli: &std::path::Path) -> Chrome {
        let notes = self.data.join("browser").join("chrome");
        Chrome::new(cli, &self.home, &notes, &self.run)
    }

    /// The Chrome for the next browser: an installed one before a downloaded
    /// one.
    fn chrome(&self) -> Option<PathBuf> {
        (self.chrome)().or_else(|| self.download(&PathBuf::new()).executable())
    }

    /// One folder per version of the browser command, named by its hash.
    fn store(&self) -> PathBuf {
        self.data.join("browser").join("cli")
    }

    fn stored(&self) -> Vec<String> {
        let mut stored: Vec<String> = fs::read_dir(self.store())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().join(CLI).is_file())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| is_hash(name))
            .collect();
        stored.sort();
        stored
    }

    fn cli(&self, hash: &str) -> PathBuf {
        self.store().join(hash).join(CLI)
    }

    /// Its time tells when the browser command was last in use. A program that
    /// may run must not be opened for writing: macOS ends it then.
    fn used(&self, hash: &str) -> PathBuf {
        self.store().join(hash).join("used")
    }

    /// Note that the browser command is in use, at most once a day.
    fn keep(&self, hash: &str) {
        const DAY: Duration = Duration::from_secs(24 * 60 * 60);
        if age(&self.used(hash)).is_none_or(|age| age > DAY) {
            let _ = fs::write(self.used(hash), "1");
        }
    }
}

/// How long ago `path` was written.
fn age(path: &std::path::Path) -> Option<Duration> {
    fs::metadata(path).ok()?.modified().ok()?.elapsed().ok()
}

/// Remove what a sending left that its tab did not live to end.
fn discard_parts(store: &std::path::Path) {
    const HOUR: Duration = Duration::from_secs(60 * 60);
    for entry in fs::read_dir(store).into_iter().flatten().flatten() {
        let part = entry.file_name().to_string_lossy().starts_with("part-");
        if part && age(&entry.path()).is_some_and(|age| age > HOUR) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn is_hash(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}

struct Browser {
    id: u64,
    /// `None` while the user opened it before a conversation was known.
    key: Option<Key>,
    folder: Folder,
    /// What it was started with, by which its process is recognized.
    cli: PathBuf,
    /// The Chrome it was started with: another one would restart it.
    chrome: Option<PathBuf>,
    process: Option<u32>,
    streams: bool,
    commands: u64,
    /// Commands of agents that wait until the browser can start.
    waiting: usize,
    /// When something last could have started it.
    asked: Instant,
}

impl Browser {
    /// The Chrome for its next command.
    fn chrome(&mut self, places: &Places) -> Option<PathBuf> {
        if self.chrome.is_none() || !self.folder.is_alive() {
            self.chrome = places.chrome();
        }
        self.chrome.clone()
    }

    /// See whether it runs. Returns whether that changed.
    fn look(&mut self) -> bool {
        let alive = self.folder.is_alive();
        let port = self.folder.stream_port();
        if port.is_some() && !alive {
            // It crashed: its Chrome must not stay, nor stand in the next
            // one's way.
            self.folder.end_processes(&self.cli);
        }
        let process = self.folder.process().filter(|_| alive);
        let streams = alive && port.is_some();
        let changed = self.process != process || self.streams != streams;
        self.process = process;
        self.streams = streams;
        changed
    }
}

/// What a conversation of an agent belongs to.
enum Root {
    Found(String),
    Missing(Instant),
}

#[derive(Default)]
struct State {
    density: f32,
    /// The browser command that Made has. `None` before it was connected.
    offered: Option<String>,
    /// What the tab showed and when; the last one is on screen.
    shown: Vec<(Key, Instant)>,
    /// The agent the tab was opened for, while it names no conversation.
    nameless: Option<String>,
    /// When the user last sent lines to the terminal.
    enters: VecDeque<SystemTime>,
    browsers: Vec<Browser>,
    roots: HashMap<Key, Root>,
    made: u64,
    /// The tab ends: no browser starts any more.
    closed: bool,
    link: Option<HostLink>,
    /// What Made was told last.
    told: Option<HostState>,
    connections: HashMap<u64, Arc<TcpStream>>,
    calls: usize,
    /// Browsers that are ending.
    ending: usize,
    /// The user agreed to a download, which waits for the browser command.
    agreed: bool,
    /// Megabytes so far and in all, while a Chrome is downloaded.
    downloading: Option<(u64, u64)>,
    /// Why the last download failed.
    failure: Option<String>,
}

struct Inner {
    places: Places,
    endpoint: Endpoint,
    state: Mutex<State>,
    changed: Condvar,
    environment: Environment,
}

/// The browsers of this supervisor's tab.
pub struct BrowserHost {
    inner: Arc<Inner>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> bool {
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
        .is_ok()
}

impl BrowserHost {
    /// Publish the tab to the commands of the user's agents. `direct` is the
    /// agent it was opened for.
    ///
    /// # Errors
    ///
    /// Fails when the private folders or the address cannot be made. The tab
    /// then has no browser.
    pub fn start(places: Places, direct: Option<&str>) -> io::Result<Self> {
        let cli = match places.stored().first() {
            Some(hash) => places.cli(hash),
            // Not there yet; the helper looks at the file, not at the name.
            None => places.store().join(CLI),
        };
        let endpoint = Endpoint::publish(&places.data, Tool::Browser, &cli)?;
        let inner = Arc::new(Inner {
            places,
            endpoint,
            state: Mutex::new(State {
                density: 1.0,
                nameless: direct.map(str::to_owned),
                ..State::default()
            }),
            changed: Condvar::new(),
            environment: Environment::current(),
        });
        let (run, left) = (inner.places.run.clone(), cli);
        let former_run = inner.places.former_run.clone();
        let store = inner.places.store();
        let old = inner.places.download(&left);
        spawn("made-browser-cleanup", move || {
            Folder::discard_left(&run, &left);
            Folder::discard_left(&former_run, &left);
            discard_parts(&store);
            old.remove_old();
        });
        let watched = Arc::clone(&inner);
        spawn("made-browser-presence", move || watched.watch());
        let host = Arc::clone(&inner);
        spawn("made-browser-commands", move || {
            while let Some(question) = host.endpoint.next() {
                // One that waits for the user must not hold up the others. The
                // endpoint limits how many there are.
                let host = Arc::clone(&host);
                spawn("made-browser-command", move || match question {
                    Incoming::Claim(request, reply) => reply.send(host.claim(&request)),
                    Incoming::Command(request, reply) => host.answer(&request, reply),
                });
            }
        });
        Ok(Self { inner })
    }

    /// Made is connected and speaks through `link`.
    pub fn attach(&self, link: HostLink) {
        self.detach();
        lock(&self.inner.state).link = Some(link.clone());
        let host = Arc::clone(&self.inner);
        spawn("made-browser-link", move || host.serve(&link));
    }

    pub fn link(&self) -> Option<HostLink> {
        lock(&self.inner.state).link.clone()
    }

    /// The connection to Made ended. The browsers go on.
    pub fn detach(&self) {
        let mut state = lock(&self.inner.state);
        let link = state.link.take();
        state.told = None;
        let connections = std::mem::take(&mut state.connections);
        drop(state);
        if let Some(link) = link {
            link.close();
        }
        for (_, tcp) in connections {
            let _ = tcp.shutdown(Shutdown::Both);
        }
        // Commands that wait for the user hear that nobody is there.
        self.inner.changed.notify_all();
    }

    /// The user sent a line to the terminal.
    pub fn note_enter(&self) {
        let mut state = lock(&self.inner.state);
        if state.enters.len() == MAX_ENTERS {
            state.enters.pop_front();
        }
        state.enters.push_back(SystemTime::now());
    }

    /// The tab's program gave way to a shell, which is no agent.
    pub fn forget_program(&self) {
        lock(&self.inner.state).nameless = None;
    }

    /// End every browser and discard what it kept. Returns when they are gone.
    pub fn end(&self) {
        self.inner.endpoint.close();
        self.detach();
        let mut state = lock(&self.inner.state);
        state.closed = true;
        let browsers = std::mem::take(&mut state.browsers);
        drop(state);
        self.inner.changed.notify_all();
        thread::scope(|scope| {
            // An update runs without anyone who waits for it.
            scope.spawn(|| self.inner.places.download(&PathBuf::new()).stop());
            for browser in &browsers {
                scope.spawn(|| browser.folder.discard(&browser.cli));
            }
        });
        let ending = lock(&self.inner.state);
        drop(
            self.inner
                .changed
                .wait_timeout_while(ending, END_WAIT, |state| state.ending > 0),
        );
        for browser in browsers {
            // Its empty file kept late commands from starting it again. They
            // find no endpoint now.
            let _ = fs::remove_file(&browser.folder.0);
        }
    }
}

impl Drop for BrowserHost {
    fn drop(&mut self) {
        self.end();
    }
}

impl State {
    fn browser(&mut self, id: u64) -> Option<&mut Browser> {
        self.browsers.iter_mut().find(|browser| browser.id == id)
    }

    fn of(&mut self, key: &Key) -> Option<&mut Browser> {
        let mut browsers = self.browsers.iter_mut();
        browsers.find(|browser| browser.key.as_ref() == Some(key))
    }

    /// The tab shows `key`. Returns a browser that ends for it: one that was
    /// opened before, when the conversation has one already.
    fn show(&mut self, key: &Key) -> Option<Browser> {
        self.shown.retain(|(shown, _)| shown != key);
        self.shown.push((key.clone(), Instant::now()));
        let early = self.browsers.iter().position(|it| it.key.is_none())?;
        if self.of(key).is_some() {
            return Some(self.browsers.remove(early));
        }
        self.browsers[early].key = Some(key.clone());
        None
    }

    /// The browser command to run: the one that Made has, or any while Made is
    /// away.
    fn cli(&self, places: &Places) -> Option<PathBuf> {
        let stored = places.stored();
        let hash = match &self.offered {
            Some(offered) => stored.into_iter().find(|hash| hash == offered),
            None => stored.into_iter().next(),
        };
        hash.map(|hash| {
            places.keep(&hash);
            places.cli(&hash)
        })
    }
}

impl Inner {
    fn wait<'a>(&self, state: MutexGuard<'a, State>, time: Duration) -> MutexGuard<'a, State> {
        self.changed
            .wait_timeout(state, time)
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }

    /// Tell Made what changed, and wake those who wait for a change.
    fn tell(&self) {
        let mut state = lock(&self.state);
        if let Some(link) = state.link.clone().filter(|_| state.told.is_some()) {
            let now = HostState {
                chrome: self.chrome(&state),
                libraries: state
                    .cli(&self.places)
                    .and_then(|cli| browser_chrome::libraries_command(&cli)),
                stored: self.places.stored(),
                browsers: state
                    .browsers
                    .iter()
                    .map(|browser| BrowserInfo {
                        browser: browser.id,
                        key: browser.key.clone(),
                        process: browser.process,
                        streams: browser.streams,
                        commands: browser.commands,
                        waits: browser.waiting > 0,
                    })
                    .collect(),
                roots: state
                    .roots
                    .iter()
                    .filter_map(|(key, root)| match root {
                        Root::Found(id) if *id != key.id => Some((
                            key.clone(),
                            Key {
                                agent: key.agent.clone(),
                                id: id.clone(),
                            },
                        )),
                        _ => None,
                    })
                    .take(MAX_ROOTS)
                    .collect(),
            };
            if state.told.as_ref() != Some(&now) {
                link.send(&ToPanel::State(now.clone()));
                state.told = Some(now);
            }
        }
        drop(state);
        self.changed.notify_all();
    }

    fn chrome(&self, state: &State) -> ServerChrome {
        if self.places.chrome().is_some() {
            ServerChrome::Found
        } else if let Some((done, total)) = state.downloading {
            ServerChrome::Downloading { done, total }
        } else {
            ServerChrome::Missing {
                failure: state.failure.clone(),
            }
        }
    }

    /// Download a Chrome if the user agreed and the browser command, which does
    /// it, is there.
    fn download(self: &Arc<Self>) {
        let mut state = lock(&self.state);
        let Some(cli) = state.cli(&self.places).filter(|_| state.agreed) else {
            return;
        };
        state.agreed = false;
        if state.closed || state.downloading.is_some() || self.places.chrome().is_some() {
            // The panel takes it for running until it hears otherwise.
            state.told = state.told.take().map(|_| HostState::default());
            drop(state);
            return self.tell();
        }
        state.downloading = Some((0, 0));
        state.failure = None;
        // The end of the tab waits for it.
        state.ending += 1;
        drop(state);
        let host = Arc::clone(self);
        let started = spawn("made-browser-download", move || {
            let chrome = host.places.download(&cli);
            let result = chrome.choose(true).and_then(|()| {
                let mut follow = |step| {
                    let mut state = lock(&host.state);
                    if let Step::Download(done, total) = step {
                        state.downloading = Some((done, total));
                    }
                    let goes_on = !state.closed;
                    drop(state);
                    host.tell();
                    goes_on
                };
                chrome.prepare(&mut follow).unwrap_or(Ok(()))
            });
            if lock(&host.state).closed {
                chrome.stop();
            }
            let mut state = lock(&host.state);
            state.downloading = None;
            state.failure = result.err();
            state.ending -= 1;
            drop(state);
            host.tell();
        });
        if !started {
            let mut state = lock(&self.state);
            state.downloading = None;
            state.ending -= 1;
            state.failure = Some("no thread could be started".to_owned());
        }
        self.tell();
    }

    // Conversations.

    /// The conversation that `key` belongs to: that of the agent that started
    /// it when it is a subagent's. May read a file.
    fn root(&self, key: Key) -> Key {
        const LOOK_AGAIN: Duration = Duration::from_secs(2);
        let known = match lock(&self.state).roots.get(&key) {
            Some(Root::Found(root)) => Some(root.clone()),
            Some(Root::Missing(at)) if at.elapsed() < LOOK_AGAIN => Some(key.id.clone()),
            _ => None,
        };
        let id = known.unwrap_or_else(|| {
            let environment = &self.environment;
            let found = match key.agent.as_str() {
                "opencode" => {
                    sessions::opencode_root_session(environment, &key.id, LOOKUP_LIMIT).ok()
                }
                "grok" => Some(grok_subagents::root_session(environment, &key.id)),
                _ => return key.id.clone(),
            }
            .flatten();
            let (root, id) = match found {
                Some(id) => (Root::Found(id.clone()), id),
                None => (Root::Missing(Instant::now()), key.id.clone()),
            };
            lock(&self.state).roots.insert(key.clone(), root);
            id
        });
        Key {
            agent: key.agent,
            id,
        }
    }

    fn key(&self, request: &Request) -> Key {
        self.root(Key {
            agent: request.agent.clone(),
            id: request.conversation.clone(),
        })
    }

    /// An agent may name a new conversation to its terminal only after the
    /// first reply. Its turn began right after an Enter in the tab where the
    /// user sent the message.
    fn find_by_turn(self: &Arc<Self>, key: &Key) {
        let state = lock(&self.state);
        let waits = state.nameless.as_ref() == Some(&key.agent)
            && !state.enters.is_empty()
            && !state.shown.iter().any(|(shown, _)| shown == key);
        drop(state);
        if key.agent != "codex" || !waits {
            return;
        }
        let turn = sessions::codex_turn_in_made(
            &self.environment,
            &key.id,
            TURN_AFTER_ENTER,
            LOOKUP_LIMIT,
        );
        let Ok(Some(began)) = turn else {
            return;
        };
        let first = began - TURN_AFTER_ENTER;
        let state = lock(&self.state);
        let sent = |enter: &SystemTime| (first..=began + TURN_PRECISION).contains(enter);
        let sent = state.enters.iter().any(sent);
        drop(state);
        if sent {
            self.show(key);
        }
    }

    fn show(self: &Arc<Self>, key: &Key) {
        let ended = lock(&self.state).show(key);
        if let Some(ended) = ended {
            self.discard(ended);
        }
        self.tell();
    }

    /// How many processes above the command this supervisor is.
    fn distance(request: &Request) -> Option<usize> {
        let own = std::process::id();
        request.ancestors.iter().position(|pid| *pid == own)
    }

    fn claim(self: &Arc<Self>, request: &Request) -> Claim {
        let key = self.key(request);
        self.find_by_turn(&key);
        let deadline = Instant::now() + CLAIM_WAIT;
        let mut state = lock(&self.state);
        loop {
            if state.of(&key).is_some() {
                return Claim::InUse;
            }
            if let Some(at) = state.shown.iter().position(|(shown, _)| *shown == key) {
                let ago = if at + 1 == state.shown.len() {
                    Duration::ZERO
                } else {
                    state.shown[at].1.elapsed()
                };
                return Claim::Shown { ago };
            }
            let left = deadline.saturating_duration_since(Instant::now());
            // Only Made reports a conversation.
            if left.is_zero() || state.closed || state.link.is_none() {
                return match Self::distance(request) {
                    Some(distance) if state.shown.is_empty() => Claim::Ancestor { distance },
                    _ => Claim::None,
                };
            }
            state = self.wait(state, left);
        }
    }

    // Commands of agents.

    fn answer(self: &Arc<Self>, request: &Request, reply: Reply<Answer>) {
        let key = self.key(request);
        let mut state = lock(&self.state);
        if !state.shown.iter().any(|(shown, _)| *shown == key) {
            if !state.shown.is_empty() || Self::distance(request).is_none() {
                drop(state);
                return reply.send(Answer::Unknown);
            }
            drop(state);
            self.show(&key);
            state = lock(&self.state);
        }
        drop(state);
        let answer = self.prepare(&key, &|| !reply.is_gone());
        reply.send(answer.unwrap_or_else(|answer| answer));
    }

    /// Wait until the browser of `key` may start.
    fn prepare(&self, key: &Key, asking: &dyn Fn() -> bool) -> Result<Answer, Answer> {
        let refused = |reason: &str| Answer::Refused(reason.to_owned());
        let id = self.obtain(key).map_err(Answer::Refused)?;
        self.tell();
        let mut waits = false;
        let mut state = lock(&self.state);
        let result = loop {
            let cli = state.cli(&self.places);
            // A download goes on without Made.
            let connected = state.link.is_some() || state.downloading.is_some();
            let Some(browser) = state.browser(id) else {
                return Err(refused(ENDED));
            };
            browser.asked = Instant::now();
            if let Some((cli, chrome)) = cli.zip(browser.chrome(&self.places)) {
                browser.commands += 1;
                browser.cli.clone_from(&cli);
                let folder = browser.folder.clone();
                break Ok(Answer::Run {
                    cli,
                    env: folder.env(state.density, Some(&chrome), &CHROME_ARGS),
                });
            }
            if !connected {
                break Err(Answer::NotReady(NOT_CONNECTED.to_owned()));
            }
            if !asking() {
                break Err(refused(ENDED));
            }
            if !waits {
                waits = true;
                browser.waiting += 1;
                drop(state);
                self.tell();
                state = lock(&self.state);
                continue;
            }
            state = self.wait(state, Duration::from_secs(1));
        };
        if waits {
            if let Some(browser) = state.browser(id) {
                browser.waiting -= 1;
            }
        }
        let folder = state.browser(id).map(|browser| browser.folder.clone());
        drop(state);
        self.tell();
        if let (Ok(Answer::Run { cli, env }), Some(folder)) = (&result, folder) {
            // The command runs below the agent, which can be a service apart
            // from this tab. What it starts there loses its parent, and this
            // process could not collect it when it ends.
            if !folder.is_alive() {
                let _ = Folder::command(cli, env.clone(), &["stream", "status"])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        result
    }

    /// The browser of `key`, made if there is none.
    fn obtain(&self, key: &Key) -> Result<u64, String> {
        let mut state = lock(&self.state);
        if let Some(browser) = state.of(key) {
            return Ok(browser.id);
        }
        state.made += 1;
        // Those that Made creates have odd numbers.
        let id = state.made * 2;
        self.add(&mut state, id, Some(key.clone()))?;
        Ok(id)
    }

    fn add(&self, state: &mut State, id: u64, key: Option<Key>) -> Result<(), String> {
        if state.closed || state.browsers.len() >= MAX_BROWSERS {
            return Err("browser unavailable: this tab can have no more".to_owned());
        }
        let folder = Folder::new_in(&self.places.run);
        folder.create()?;
        state.browsers.push(Browser {
            id,
            key,
            folder,
            cli: PathBuf::new(),
            chrome: None,
            process: None,
            streams: false,
            commands: 0,
            waiting: 0,
            asked: Instant::now(),
        });
        Ok(())
    }

    fn discard(self: &Arc<Self>, browser: Browser) {
        // Its end takes a moment, for which only the end of the tab waits.
        let folder = browser.folder.clone();
        lock(&self.state).ending += 1;
        let host = Arc::clone(self);
        let done = move || {
            lock(&host.state).ending -= 1;
            host.changed.notify_all();
        };
        let ended = done.clone();
        if !spawn("made-browser-close", move || {
            browser.folder.discard(&browser.cli);
            ended();
        }) {
            let _ = fs::remove_dir_all(folder.0);
            done();
        }
    }

    /// Follow which browsers run, for as long as the tab is there.
    fn watch(&self) {
        let mut state = lock(&self.state);
        while !state.closed {
            let mut changed = false;
            let mut active = false;
            for browser in &mut state.browsers {
                changed |= browser.look();
                active |= browser.process.is_some() || browser.asked.elapsed() < STARTING;
            }
            if changed {
                let cli = active.then(|| state.cli(&self.places)).flatten();
                drop(state);
                self.tell();
                if let Some(cli) = cli.filter(|_| (self.places.chrome)().is_none()) {
                    self.places.download(&cli).update_if_due();
                }
                state = lock(&self.state);
            }
            state = if active {
                self.wait(state, PRESENCE_POLL)
            } else {
                self.changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner)
            };
        }
    }

    // Made's panel.

    fn serve(self: &Arc<Self>, link: &HostLink) {
        let mut store: Option<Store> = None;
        while let Some((message, data)) = link.receive() {
            match message {
                ToHost::Hello {
                    density,
                    offered,
                    shown,
                    nameless,
                } => {
                    if is_hash(&offered) && self.places.cli(&offered).is_file() {
                        let _ = fs::write(self.places.used(&offered), "1");
                    }
                    let mut state = lock(&self.state);
                    state.density = density.clamp(0.5, 4.0);
                    // What an earlier connection did not send may never come.
                    state.agreed = false;
                    state.offered = Some(offered);
                    state.nameless = nameless;
                    state.told = Some(HostState {
                        // Nothing real, so that the first state is sent.
                        stored: vec![String::new()],
                        ..HostState::default()
                    });
                    drop(state);
                    for key in shown {
                        self.show(&self.root(key));
                    }
                    self.tell();
                }
                ToHost::Density(density) => {
                    lock(&self.state).density = density.clamp(0.5, 4.0);
                }
                ToHost::Show(key) => self.show(&self.root(key)),
                ToHost::Nameless(agent) => lock(&self.state).nameless = agent,
                ToHost::Create { browser, key } => {
                    let mut state = lock(&self.state);
                    let taken = match &key {
                        Some(key) => state.of(key).is_some(),
                        None => state.browsers.iter().any(|it| it.key.is_none()),
                    };
                    // Otherwise the next state tells which one there is.
                    if !taken && browser % 2 == 1 && state.browser(browser).is_none() {
                        let _ = self.add(&mut state, browser, key);
                    }
                    state.told = Some(HostState::default());
                    drop(state);
                    self.tell();
                }
                ToHost::End { browser } => {
                    let mut state = lock(&self.state);
                    let at = state.browsers.iter().position(|it| it.id == browser);
                    let ended = at.map(|at| state.browsers.remove(at));
                    drop(state);
                    if let Some(ended) = ended {
                        self.discard(ended);
                    }
                    self.tell();
                }
                ToHost::EndProcesses { browser } => {
                    let mut state = lock(&self.state);
                    let found = state.browser(browser);
                    let found = found.map(|it| (it.folder.clone(), it.cli.clone()));
                    drop(state);
                    if let Some((folder, cli)) = found {
                        folder.end_processes(&cli);
                        if let Some(browser) = lock(&self.state).browser(browser) {
                            browser.look();
                        }
                    }
                    self.tell();
                }
                ToHost::Run {
                    call,
                    browser,
                    args,
                } => self.run(link, call, browser, args),
                ToHost::Connect {
                    connection,
                    browser,
                    door,
                } => self.connect(link, connection, browser, door),
                ToHost::Data { connection } => {
                    let tcp = lock(&self.state).connections.get(&connection).cloned();
                    if tcp.is_some_and(|tcp| (&*tcp).write_all(&data).is_err()) {
                        self.disconnect(connection);
                    }
                }
                ToHost::Close { connection } => self.disconnect(connection),
                ToHost::Store { size, sha256 } => {
                    // One that stopped half-way has the same file.
                    drop(store.take());
                    store = match Store::begin(&self.places, size, &sha256) {
                        Ok(store) => Some(store),
                        Err(error) => {
                            link.send(&ToPanel::Stored { error: Some(error) });
                            None
                        }
                    };
                }
                ToHost::Download => {
                    lock(&self.state).agreed = true;
                    self.download();
                }
                ToHost::Look => {
                    // Whoever asks waits for an answer.
                    lock(&self.state).told = Some(HostState {
                        stored: vec![String::new()],
                        ..HostState::default()
                    });
                    self.tell();
                }
                ToHost::StorePart => {
                    let Some(mut current) = store.take() else {
                        continue;
                    };
                    match current.add(&data) {
                        Ok(false) => store = Some(current),
                        result => {
                            let stored = result.and_then(|_| current.finish(&self.places));
                            if let Ok(cli) = &stored {
                                // For commands that need no browser.
                                let _ = self.endpoint.set_cli(cli);
                            }
                            let error = stored.err();
                            if error.is_some() {
                                lock(&self.state).agreed = false;
                            }
                            // Before the panel hears that it is stored, so that
                            // it does not ask in between.
                            self.download();
                            self.tell();
                            link.send(&ToPanel::Stored { error });
                        }
                    }
                }
            }
        }
        // Nonsense in the channel ends it too.
        let mut state = lock(&self.state);
        if state.link.as_ref().is_some_and(|now| now.is(link)) {
            for (_, tcp) in state.connections.drain() {
                let _ = tcp.shutdown(Shutdown::Both);
            }
        }
    }

    fn run(self: &Arc<Self>, link: &HostLink, call: u64, id: u64, args: Vec<String>) {
        let mut state = lock(&self.state);
        let cli = state.cli(&self.places);
        let density = state.density;
        let busy = state.calls >= MAX_CALLS;
        let browser = state.browser(id);
        let chrome = browser.map(|browser| browser.chrome(&self.places));
        let command = match (state.browser(id), cli, chrome.flatten()) {
            _ if busy => Err("The browser has too much to do."),
            (None, ..) => Err("The browser was closed."),
            (_, None, _) | (_, _, None) => Err("The browser is not on this server yet."),
            (Some(browser), Some(cli), Some(chrome)) => {
                browser.asked = Instant::now();
                browser.cli.clone_from(&cli);
                let env = browser.folder.env(density, Some(&chrome), &CHROME_ARGS);
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                Ok(Folder::command(&cli, env, &args))
            }
        };
        let not_run = move |link: &HostLink, reason: &str| {
            link.send(&ToPanel::NotRun {
                call,
                reason: reason.to_owned(),
            });
        };
        let mut command = match command {
            Ok(command) => command,
            Err(reason) => return not_run(link, reason),
        };
        state.calls += 1;
        drop(state);
        self.changed.notify_all();
        let (host, answers) = (Arc::clone(self), link.clone());
        let started = spawn("made-browser-run", move || {
            let output = command.output();
            // The panel compares the process before and after it.
            if lock(&host.state).browser(id).is_some_and(Browser::look) {
                host.tell();
            }
            match output {
                Ok(output) => {
                    let done = ToPanel::Ran {
                        call,
                        code: output.status.code(),
                        stdout: output.stdout.len(),
                    };
                    // More than a message holds is no answer to the panel.
                    if !answers.send_data(&done, &[&output.stdout, &output.stderr]) {
                        not_run(&answers, "The browser's answer is too long.");
                    }
                }
                Err(error) => {
                    not_run(
                        &answers,
                        &format!("The browser could not be started: {error}"),
                    );
                }
            }
            lock(&host.state).calls -= 1;
            host.changed.notify_all();
        });
        if !started {
            lock(&self.state).calls -= 1;
            not_run(link, "The browser could not be started.");
        }
    }

    fn connect(self: &Arc<Self>, link: &HostLink, connection: u64, id: u64, door: Door) {
        let mut state = lock(&self.state);
        let full = state.connections.len() >= MAX_CONNECTIONS;
        // Only a running browser's own port, which Made cannot name.
        let port = state.browser(id).and_then(|browser| match door {
            Door::Stream if browser.folder.is_alive() => browser.folder.stream_port(),
            Door::Chrome if browser.folder.is_alive() => browser.folder.chrome_port(),
            _ => None,
        });
        drop(state);
        let (host, link) = (Arc::clone(self), link.clone());
        let failed = link.clone();
        let started = port.filter(|_| !full).is_some_and(|port| {
            spawn("made-browser-door", move || {
                host.pass_on(&link, connection, port);
                host.disconnect(connection);
                link.send(&ToPanel::Close { connection });
            })
        });
        if !started {
            failed.send(&ToPanel::Close { connection });
        }
    }

    /// Pass on what the browser says, until either side ends it.
    fn pass_on(&self, link: &HostLink, connection: u64, port: u16) {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let Ok(tcp) = TcpStream::connect_timeout(&address, Duration::from_secs(1)) else {
            return;
        };
        let _ = tcp.set_nodelay(true);
        // A browser that takes nothing must not stop the others' input.
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(5)));
        let tcp = Arc::new(tcp);
        let mut state = lock(&self.state);
        if link.is_closed() {
            return;
        }
        state.connections.insert(connection, Arc::clone(&tcp));
        drop(state);
        if !link.send(&ToPanel::Connected { connection }) {
            return;
        }
        let mut buffer = vec![0; PART];
        while let Ok(read @ 1..) = (&*tcp).read(&mut buffer) {
            if !link.send_data(&ToPanel::Data { connection }, &[&buffer[..read]]) {
                return;
            }
        }
    }

    fn disconnect(&self, connection: u64) {
        let tcp = lock(&self.state).connections.remove(&connection);
        if let Some(tcp) = tcp {
            let _ = tcp.shutdown(Shutdown::Both);
        }
    }
}

/// The browser command on its way to the server.
struct Store {
    partial: PathBuf,
    file: fs::File,
    left: u64,
    digest: Sha256,
    hash: String,
}

impl Store {
    fn begin(places: &Places, size: u64, hash: &str) -> Result<Self, String> {
        if !is_hash(hash) || size == 0 || size > MAX_CLI_BYTES {
            return Err("it is not the browser command".to_owned());
        }
        let folder = places.store();
        made_platform::ensure_app_directory(&folder).map_err(|error| error.to_string())?;
        let partial = folder.join(format!("part-{}", std::process::id()));
        let _ = fs::remove_file(&partial);
        let file = fs::File::create_new(&partial).map_err(|error| error.to_string())?;
        Ok(Self {
            partial,
            file,
            left: size,
            digest: Sha256::new(),
            hash: hash.to_owned(),
        })
    }

    /// Whether it is complete.
    fn add(&mut self, data: &[u8]) -> Result<bool, String> {
        self.left = self
            .left
            .checked_sub(data.len() as u64)
            .ok_or("more came than was announced")?;
        self.digest.update(data);
        self.file
            .write_all(data)
            .map_err(|error| error.to_string())?;
        Ok(self.left == 0)
    }

    fn finish(self, places: &Places) -> Result<PathBuf, String> {
        let text = |error: io::Error| error.to_string();
        let digest = self.digest.clone().finalize();
        let hash: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        if hash != self.hash {
            return Err("it did not arrive whole".to_owned());
        }
        made_platform::set_private_executable(&self.file).map_err(text)?;
        self.file.sync_all().map_err(text)?;
        let folder = places.store().join(&hash);
        made_platform::ensure_app_directory(&folder).map_err(|error| error.to_string())?;
        fs::rename(&self.partial, folder.join(CLI)).map_err(text)?;
        let _ = fs::write(places.used(&hash), "1");
        // Another computer of the user may have another version of Made.
        for old in places.stored().into_iter().filter(|old| *old != hash) {
            if age(&places.used(&old)).is_some_and(|age| age > UNUSED) {
                let _ = fs::remove_dir_all(places.store().join(old));
            }
        }
        Ok(places.cli(&hash))
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // Nothing is there any more once it was stored.
        let _ = fs::remove_file(&self.partial);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_link::{Link, PanelLink};
    use std::net::TcpListener;

    /// Stands for the browser command: `open` leaves a process that streams at
    /// the port given, and everything tells what it was asked.
    // Its browser has a process group of its own. Made stops a browser before it
    // ends it, and a group that loses its owner while one of it is stopped gets
    // `SIGHUP`, which would reach the test. It is known by its arguments, so the
    // command waits until it has them.
    const STAND_IN: &str = r#"#!/bin/sh
dir="$AGENT_BROWSER_SOCKET_DIR"
case "$1" in
  open|stream)
    if ! [ -f "$dir/b.pid" ]; then
      perl -e 'setpgrp; open F, ">", shift; print F $$; close F; exec @ARGV' \
        "$dir/b.pid" sh -c 'sleep 600; :' "$dir/profile" >/dev/null 2>&1 &
      while ! [ -s "$dir/b.pid" ]; do sleep 0.01; done
    fi
    [ "$1" = stream ] || echo "$2" > "$dir/b.stream" ;;
  close) kill "$(cat "$dir/b.pid")" ;;
  fail) echo "no such command" >&2; exit 3 ;;
esac
echo "$@ with $AGENT_BROWSER_EXECUTABLE_PATH"
"#;

    struct Tab {
        host: BrowserHost,
        panel: PanelLink,
        state: HostState,
        _temp: tempfile::TempDir,
        places: Places,
        /// The browser command that Made has.
        offers: String,
    }

    fn chrome() -> Option<PathBuf> {
        Some("/chrome".into())
    }

    fn places(temp: &tempfile::TempDir) -> Places {
        Places {
            data: temp.path().join("data"),
            run: temp.path().join("run"),
            former_run: temp.path().join("former"),
            chrome,
            home: temp.path().join("home"),
        }
    }

    fn hash_of(data: &[u8]) -> String {
        let digest = Sha256::digest(data);
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn key(id: &str) -> Key {
        Key {
            agent: "claude-code".into(),
            id: id.into(),
        }
    }

    impl Tab {
        fn new(places: impl FnOnce(&tempfile::TempDir) -> Places) -> Self {
            // Short, because it becomes part of a socket path.
            let temp = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
            let places = places(&temp);
            let host = BrowserHost::start(places.clone(), None).unwrap();
            let mut tab = Self {
                host,
                panel: Link::new(|| {}),
                state: HostState::default(),
                _temp: temp,
                places,
                offers: STAND_IN.to_owned(),
            };
            tab.connect(&[]);
            tab
        }

        /// Connect Made anew.
        fn connect(&mut self, shown: &[Key]) {
            let panel = PanelLink::new(|| {});
            let link = HostLink::new(|| {});
            self.host.attach(link.clone());
            crate::browser_link::carry(panel.clone(), link);
            panel.send(&ToHost::Hello {
                density: 2.0,
                offered: hash_of(self.offers.as_bytes()),
                shown: shown.to_vec(),
                nameless: None,
            });
            self.panel = panel;
            self.until(|message, _| matches!(message, ToPanel::State(_)));
        }

        /// The next message for which `wanted` holds, following the state.
        fn until(&mut self, wanted: impl Fn(&ToPanel, &HostState) -> bool) -> (ToPanel, Vec<u8>) {
            loop {
                let next = self.panel.receive_timeout(Duration::from_secs(10));
                let (message, data) = next.expect("nothing came");
                if let ToPanel::State(state) = &message {
                    self.state = state.clone();
                }
                if wanted(&message, &self.state) {
                    return (message, data);
                }
            }
        }

        fn settle(&mut self, wanted: impl Fn(&HostState) -> bool) {
            if !wanted(&self.state) {
                self.until(|message, state| matches!(message, ToPanel::State(_)) && wanted(state));
            }
        }

        /// Send the browser command that Made has.
        fn send(&mut self) -> Option<String> {
            let cli = self.offers.clone();
            self.store(cli.as_bytes(), hash_of(cli.as_bytes()))
        }

        fn store(&mut self, data: &[u8], hash: String) -> Option<String> {
            let size = data.len() as u64;
            self.panel.send(&ToHost::Store { size, sha256: hash });
            for part in data.chunks(100) {
                self.panel.send_data(&ToHost::StorePart, &[part]);
            }
            match self.until(|message, _| matches!(message, ToPanel::Stored { .. })) {
                (ToPanel::Stored { error }, _) => error,
                _ => unreachable!(),
            }
        }

        fn stored(mut self) -> Self {
            let error = self.store(STAND_IN.as_bytes(), hash_of(STAND_IN.as_bytes()));
            assert_eq!(error, None);
            self
        }

        fn run(&mut self, browser: u64, args: &[&str]) -> Result<(Option<i32>, String), String> {
            static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let number = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.panel.send(&ToHost::Run {
                call: number,
                browser,
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            });
            let (answer, data) = self.until(|message, _| {
                matches!(message, ToPanel::Ran { call, .. } | ToPanel::NotRun { call, .. } if *call == number)
            });
            match answer {
                ToPanel::Ran { code, .. } => Ok((code, String::from_utf8(data).unwrap())),
                ToPanel::NotRun { reason, .. } => Err(reason),
                _ => unreachable!(),
            }
        }

        fn folder(&self, browser: u64) -> Folder {
            let mut state = lock(&self.host.inner.state);
            state.browser(browser).unwrap().folder.clone()
        }

        fn request(id: &str) -> Request {
            Request {
                agent: "claude-code".into(),
                conversation: id.into(),
                application: None,
                ancestors: vec![1_000_000, std::process::id()],
            }
        }
    }

    /// Whether its dead process is collected depends on who runs the tests:
    /// `tests/browser_orphans.rs` sees to that.
    fn gone(folder: &Folder, process: u32) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while folder.is_alive()
            || folder.0.is_dir()
            || made_platform::process_parent(process).is_some_and(|parent| parent > 1)
        {
            assert!(Instant::now() < deadline, "the browser stays");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_browser_runs_streams_and_ends_with_the_tab() {
        if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
            return;
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let mut tab = Tab::new(places).stored();
        tab.panel.send(&ToHost::Create {
            browser: 1,
            key: None,
        });
        tab.settle(|state| state.browsers.len() == 1);
        assert_eq!(
            tab.run(1, &["open", &port]),
            Ok((Some(0), format!("open {port} with /chrome\n")))
        );
        assert_eq!(
            tab.run(1, &["fail"]),
            Ok((Some(3), "no such command\n".into()))
        );
        assert!(tab.run(9, &["open", &port]).is_err());
        tab.settle(|state| state.browsers[0].streams && state.browsers[0].process.is_some());

        tab.panel.send(&ToHost::Connect {
            connection: 5,
            browser: 1,
            door: Door::Stream,
        });
        let (mut page, _) = listener.accept().unwrap();
        tab.until(|message, _| *message == ToPanel::Connected { connection: 5 });
        page.write_all(b"image").unwrap();
        let (_, data) = tab.until(|message, _| *message == ToPanel::Data { connection: 5 });
        assert_eq!(data, b"image");
        tab.panel
            .send_data(&ToHost::Data { connection: 5 }, &[b"click"]);
        let mut click = [0; 5];
        page.read_exact(&mut click).unwrap();
        assert_eq!(&click, b"click");
        drop(page);
        tab.until(|message, _| *message == ToPanel::Close { connection: 5 });
        // Nothing answers at Chrome's own door.
        tab.panel.send(&ToHost::Connect {
            connection: 6,
            browser: 1,
            door: Door::Chrome,
        });
        tab.until(|message, _| *message == ToPanel::Close { connection: 6 });

        let (folder, process) = (tab.folder(1), tab.state.browsers[0].process.unwrap());
        tab.host.end();
        assert!(!folder.0.exists());
        gone(&folder, process);
    }

    #[test]
    fn a_browser_and_its_agent_go_on_while_made_is_away() {
        if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
            return;
        }
        let mut tab = Tab::new(places).stored();
        tab.connect(&[key("a")]);
        let inner = Arc::clone(&tab.host.inner);
        let Ok(Answer::Run { cli, env }) = inner.prepare(&key("a"), &|| true) else {
            panic!("refused");
        };
        // It runs before the agent's command, which would start it elsewhere.
        assert!(tab.folder(2).is_alive());
        assert!(Folder::command(&cli, env, &["open", "1"])
            .status()
            .unwrap()
            .success());
        tab.settle(|state| {
            state
                .browsers
                .first()
                .is_some_and(|it| it.process.is_some())
        });
        let before = tab.state.clone();
        assert_eq!(before.browsers[0].commands, 1);

        tab.host.detach();
        assert_eq!(inner.claim(&Tab::request("a")), Claim::InUse);
        assert!(inner.prepare(&key("a"), &|| true).is_ok());
        tab.connect(&[key("a")]);
        assert_eq!(tab.state.browsers[0].process, before.browsers[0].process);
        assert_eq!(tab.state.browsers[0].commands, 2);

        let folder = tab.folder(before.browsers[0].browser);
        tab.panel.send(&ToHost::End {
            browser: before.browsers[0].browser,
        });
        tab.settle(|state| state.browsers.is_empty());
        gone(&folder, before.browsers[0].process.unwrap());
    }

    #[test]
    fn an_agent_waits_until_the_user_sends_the_command_and_not_while_away() {
        if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
            return;
        }
        let mut tab = Tab::new(places);
        tab.connect(&[key("a")]);
        let inner = Arc::clone(&tab.host.inner);
        let agent = thread::spawn(move || inner.prepare(&key("a"), &|| true).is_ok());
        tab.settle(|state| state.browsers.first().is_some_and(|it| it.waits));
        assert!(tab.state.stored.is_empty() && tab.state.chrome == ServerChrome::Found);

        // One that arrives broken is not kept, and nothing of it is left.
        let broken = tab.store(b"#!/bin/sh", hash_of(STAND_IN.as_bytes()));
        assert_eq!(broken.as_deref(), Some("it did not arrive whole"));
        assert!(tab.store(b"x", "../../evil".into()).is_some());
        assert_eq!(fs::read_dir(tab.places.store()).unwrap().count(), 0);
        assert!(!agent.is_finished());

        let mut tab = tab.stored();
        assert!(agent.join().unwrap());
        tab.settle(|state| state.stored.len() == 1 && !state.browsers[0].waits);

        // One of another computer goes only when nobody used it for long.
        let other = |digit: &str, used: Duration| {
            let hash = digit.repeat(64);
            fs::create_dir_all(tab.places.store().join(&hash)).unwrap();
            fs::write(tab.places.cli(&hash), "x").unwrap();
            let file = fs::File::create(tab.places.used(&hash)).unwrap();
            file.set_modified(SystemTime::now() - used).unwrap();
        };
        other("a", UNUSED * 2);
        other("b", UNUSED / 2);
        let mut tab = tab.stored();
        tab.settle(|state| state.stored.len() == 2);
        assert!(!tab.state.stored.contains(&"a".repeat(64)));

        let mut away = Tab::new(places);
        away.connect(&[key("b")]);
        let inner = Arc::clone(&away.host.inner);
        let agent = thread::spawn(move || inner.prepare(&key("b"), &|| true));
        away.settle(|state| state.browsers.first().is_some_and(|it| it.waits));
        away.host.detach();
        assert!(matches!(agent.join().unwrap(), Err(Answer::NotReady(_))));
    }

    #[test]
    fn a_half_sent_command_is_gone_with_the_connection() {
        if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
            return;
        }
        let mut tab = Tab::new(places);
        tab.panel.send(&ToHost::Store {
            size: 100,
            sha256: hash_of(b"x"),
        });
        tab.panel.send_data(&ToHost::StorePart, &[b"x"]);
        let store = tab.places.store();
        let files = |wanted: usize| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while fs::read_dir(&store).map_or(0, Iterator::count) != wanted {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(5));
            }
        };
        files(1);
        tab.host.detach();
        files(0);
        tab.connect(&[]);
        assert!(tab.state.stored.is_empty());
    }

    /// A browser command that also downloads, as the real one tells it.
    fn downloads(how: &str) -> String {
        let how = format!("if [ \"$1\" = install ]; then\n{how}\nfi\n");
        STAND_IN.replacen("#!/bin/sh\n", &format!("#!/bin/sh\n{how}"), 1)
    }

    const WORKS: &str = r#"echo '  Downloading Chrome 2 for this server'
        printf '\r  10/192 MB (5%%)' >&2; sleep 0.5
        P="$HOME/.agent-browser/browsers/chrome-2"
        D="$P/Google Chrome for Testing.app/Contents/MacOS"; mkdir -p "$D"
        : > "$D/Google Chrome for Testing"; : > "$P/chrome"
        echo '✓ Chrome 2 installed successfully'; exit 0"#;

    /// The download is one per process: these tests take turns.
    static TURN: Mutex<()> = Mutex::new(());

    /// A tab of a server without a Chrome, where `how` downloads one.
    fn bare(how: &str) -> Option<Tab> {
        if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
            return None;
        }
        let mut tab = Tab::new(|temp| Places {
            chrome: || None,
            ..places(temp)
        });
        tab.offers = downloads(how);
        tab.connect(&[key("a")]);
        assert_eq!(tab.state.chrome, ServerChrome::default());
        Some(tab)
    }

    fn missing(failure: &str) -> ServerChrome {
        ServerChrome::Missing {
            failure: Some(failure.to_owned()),
        }
    }

    #[test]
    fn a_server_without_chrome_downloads_one_after_the_user_agreed() {
        let _turn = lock(&TURN);
        let Some(mut tab) = bare(WORKS) else {
            return;
        };
        let inner = Arc::clone(&tab.host.inner);
        let agent = thread::spawn(move || inner.prepare(&key("a"), &|| true));
        tab.settle(|state| state.browsers.iter().any(|it| it.waits));
        assert!(!agent.is_finished() && !tab.places.home.exists());

        // Agreed before the browser command is there: that comes first.
        tab.panel.send(&ToHost::Download);
        assert_eq!(tab.send(), None);
        // The panel would ask again if it heard of the command alone.
        assert!(matches!(tab.state.chrome, ServerChrome::Downloading { .. }));
        let progress = ServerChrome::Downloading {
            done: 10,
            total: 192,
        };
        tab.settle(|state| state.chrome == progress);
        tab.settle(|state| state.chrome == ServerChrome::Found);
        let Ok(Answer::Run { env, .. }) = agent.join().unwrap() else {
            panic!("the command did not get its browser");
        };
        let chrome = env
            .iter()
            .find(|(name, _)| name == "AGENT_BROWSER_EXECUTABLE_PATH");
        let chrome = PathBuf::from(&chrome.unwrap().1);
        assert!(chrome.starts_with(tab.places.home.join(".agent-browser/browsers/chrome-2")));
    }

    #[test]
    fn who_agrees_after_another_tab_downloaded_hears_of_it() {
        let _turn = lock(&TURN);
        let Some(mut tab) = bare("echo ran > \"$HOME.ran\"") else {
            return;
        };
        assert_eq!(tab.send(), None);
        let version = tab.places.home.join(".agent-browser/browsers/chrome-2");
        let app = version.join("Google Chrome for Testing.app/Contents/MacOS");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("Google Chrome for Testing"), "").unwrap();
        fs::write(version.join("chrome"), "").unwrap();
        tab.panel.send(&ToHost::Download);
        tab.settle(|state| state.chrome == ServerChrome::Found);
        assert!(!tab.places.home.with_extension("ran").exists());

        // An installed one wins from the next browser on.
        let mut places = tab.places.clone();
        assert!(places.chrome().unwrap().starts_with(&version));
        places.chrome = chrome;
        assert_eq!(places.chrome(), chrome());
    }

    #[test]
    fn a_failed_download_says_why_and_can_be_tried_again() {
        let _turn = lock(&TURN);
        let once = format!(
            "if mkdir \"$HOME.tried\" 2>/dev/null; then echo '✗ no network' >&2; exit 1; fi\n{WORKS}"
        );
        let Some(mut tab) = bare(&once) else {
            return;
        };
        assert_eq!(tab.send(), None);
        assert!(!tab.places.home.exists(), "nobody agreed");
        tab.panel.send(&ToHost::Download);
        tab.settle(|state| state.chrome == missing("no network"));
        tab.panel.send(&ToHost::Download);
        tab.settle(|state| state.chrome == ServerChrome::Found);
    }

    #[test]
    fn a_download_goes_on_without_made_and_ends_with_the_tab() {
        let _turn = lock(&TURN);
        let slow = format!(
            "mkdir -p \"$HOME/.agent-browser/browsers/chrome-2\"
            echo $$ > \"$HOME/pid\"; echo '  Downloading Chrome 2 for this server'; exec sleep 60\n{WORKS}"
        );
        let Some(mut tab) = bare(&slow) else {
            return;
        };
        assert_eq!(tab.send(), None);
        tab.panel.send(&ToHost::Download);
        let note = tab.places.home.join("pid");
        let pid: u32 = loop {
            if let Ok(pid) = fs::read_to_string(&note).unwrap_or_default().trim().parse() {
                break pid;
            }
            thread::sleep(Duration::from_millis(20));
        };
        tab.host.detach();
        thread::sleep(Duration::from_millis(300));
        assert!(made_platform::process_parent(pid).is_some());
        tab.connect(&[key("a")]);
        assert!(matches!(tab.state.chrome, ServerChrome::Downloading { .. }));
        tab.host.end();
        assert!(made_platform::process_parent(pid).is_none());
        let browsers = tab.places.home.join(".agent-browser/browsers");
        assert_eq!(fs::read_dir(browsers).unwrap().count(), 0);
    }

    #[test]
    fn a_look_finds_what_was_installed_or_stored_from_elsewhere() {
        static INSTALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
            return;
        }
        let mut tab = Tab::new(|temp| Places {
            chrome: || {
                INSTALLED
                    .load(std::sync::atomic::Ordering::Relaxed)
                    .then(|| "/chrome".into())
            },
            ..places(temp)
        });
        assert!(tab.state.chrome != ServerChrome::Found && tab.state.stored.is_empty());
        INSTALLED.store(true, std::sync::atomic::Ordering::Relaxed);
        // As another tab stores it.
        let hash = hash_of(STAND_IN.as_bytes());
        let mut store = Store::begin(&tab.places, STAND_IN.len() as u64, &hash).unwrap();
        assert_eq!(store.add(STAND_IN.as_bytes()), Ok(true));
        store.finish(&tab.places).unwrap();
        tab.panel.send(&ToHost::Look);
        tab.settle(|state| state.chrome == ServerChrome::Found && state.stored == [hash.clone()]);
        // Also when nothing changed, for whoever waits for the answer.
        tab.panel.send(&ToHost::Look);
        tab.until(|message, _| matches!(message, ToPanel::State(_)));
    }

    #[test]
    fn the_end_of_the_tab_waits_for_a_browser_quit_just_before() {
        if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
            return;
        }
        let mut tab = Tab::new(places).stored();
        tab.panel.send(&ToHost::Create {
            browser: 1,
            key: None,
        });
        tab.settle(|state| state.browsers.len() == 1);
        tab.run(1, &["open", "1"]).unwrap();
        let folder = tab.folder(1);
        assert!(folder.is_alive());
        tab.panel.send(&ToHost::End { browser: 1 });
        tab.settle(|state| state.browsers.is_empty());
        tab.host.end();
        assert!(!folder.is_alive() && !folder.0.is_dir());
    }

    #[test]
    fn commands_reach_only_the_browser_of_their_conversation() {
        if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
            return;
        }
        let mut tab = Tab::new(places).stored();
        let inner = Arc::clone(&tab.host.inner);
        // Opened by the user before the conversation had a name.
        tab.panel.send(&ToHost::Create {
            browser: 1,
            key: None,
        });
        tab.settle(|state| state.browsers.len() == 1);
        tab.panel.send(&ToHost::Show(key("a")));
        tab.settle(|state| state.browsers[0].key == Some(key("a")));
        assert_eq!(inner.obtain(&key("a")), Ok(1));
        assert_eq!(inner.claim(&Tab::request("a")), Claim::InUse);

        tab.panel.send(&ToHost::Show(key("b")));
        tab.panel.send(&ToHost::Create {
            browser: 3,
            key: Some(key("b")),
        });
        tab.settle(|state| state.browsers.len() == 2);
        assert_ne!(tab.folder(1).0, tab.folder(3).0);
        // A conversation that the tab never showed.
        tab.host.detach();
        assert_eq!(inner.claim(&Tab::request("c")), Claim::None);

        // The first one of a new tab, which Made did not report yet.
        let fresh = Tab::new(places);
        fresh.host.detach();
        let inner = &fresh.host.inner;
        assert_eq!(
            inner.claim(&Tab::request("c")),
            Claim::Ancestor { distance: 1 }
        );
        let stranger = Request {
            ancestors: vec![1_000_000],
            ..Tab::request("c")
        };
        assert_eq!(inner.claim(&stranger), Claim::None);
    }

    #[test]
    fn what_a_killed_tab_left_in_the_former_place_is_removed() {
        if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
            return;
        }
        // No process has this number.
        let mut left = PathBuf::new();
        let tab = Tab::new(|temp| {
            let places = places(temp);
            left = places.former_run.join("7fffffff-0-1");
            fs::create_dir_all(left.join("profile")).unwrap();
            places
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while left.exists() {
            assert!(Instant::now() < deadline, "still there");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(tab);
    }
}
