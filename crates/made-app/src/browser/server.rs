//! The browsers of an SSH tab, which run on its server
//! ([`made_remote::browser_host`]), as the panel reaches them: through a
//! channel inside the tab's connection, which can drop and come back.

use made_remote::browser_host::{MAX_BROWSERS, MAX_ROOTS};
use made_remote::browser_link::{
    BrowserInfo, Door, HostState, Key, PanelLink, ServerChrome, ToHost, ToPanel,
};
use sha2::{Digest as _, Sha256};

use super::*;

/// How long a connection to a browser may take to come about.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Received bytes that nobody read, after which a connection is given up.
const MAX_UNREAD: usize = 32 * 1024 * 1024;

/// How long the server may take to say what it has.
const LOOK_WAIT: Duration = Duration::from_secs(3);
/// How often to see whether another tab sent the browser command.
const STORED_POLL: Duration = Duration::from_secs(2);

pub(super) const NOT_CONNECTED: &str = "Made is not connected to the server.";
pub(super) const UNSUPPORTED: &str = "The Linux of this server cannot run the browser: it needs \
    the GNU C library (glibc), which Alpine Linux, for one, does not have.";

/// What the user is asked before anything is brought to a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerQuestion {
    /// The user's name for it.
    pub server: String,
    /// The size of the browser command in megabytes, unless it is there.
    pub send: Option<u64>,
    /// A Chrome has to be downloaded there.
    pub download: bool,
    /// Why the last try failed.
    pub failure: Option<String>,
}

/// The browser command to send to the server.
enum Sending {
    /// The user did not say yes yet.
    No,
    /// Bytes so far.
    Yes(u64),
}

struct State {
    link: Option<PanelLink>,
    /// What the server said last. Kept while it cannot be reached.
    told: HostState,
    /// It said something since the last connection began.
    heard: bool,
    /// Counts the connections.
    connections: u64,
    sending: Sending,
    /// Why the last sending failed.
    failure: Option<String>,
    /// How many times it was sent.
    attempts: u64,
    /// The last number given to a browser: odd, unlike the server's own.
    browser: u64,
    /// The last number given to a command or connection.
    number: u64,
    calls: HashMap<u64, Sender<Result<Output, String>>>,
    lines: HashMap<u64, Arc<ServerLine>>,
    /// What the server forgets with the connection: the conversations that the
    /// tab showed, the last one on screen, and the agent that names none yet.
    shown: Vec<Key>,
    nameless: Option<String>,
    density: f32,
    /// Browsers that the user closed, until the server no longer has them.
    ended: Vec<u64>,
    /// How many times the server said what it has.
    answers: u64,
}

impl State {
    fn is_sending(&self, attempt: u64) -> bool {
        matches!(self.sending, Sending::Yes(_)) && self.attempts == attempt
    }
}

/// The browsers of one SSH tab on its server.
pub(crate) struct Host {
    /// The user's name for the server.
    name: String,
    /// The browser command for the server's system, and its size.
    cli: PathBuf,
    size: u64,
    hash: Mutex<Option<String>>,
    /// Held while the browser command is sent.
    sends: Mutex<()>,
    state: Mutex<State>,
    changed: Condvar,
    wake: AppWake,
}

impl Host {
    pub(super) fn new(name: String, cli: PathBuf, wake: AppWake) -> Self {
        let size = std::fs::metadata(&cli).map_or(0, |file| file.len());
        Self {
            name,
            cli,
            size,
            hash: Mutex::default(),
            sends: Mutex::default(),
            state: Mutex::new(State {
                link: None,
                told: HostState::default(),
                heard: false,
                connections: 0,
                sending: Sending::No,
                failure: None,
                attempts: 0,
                browser: 1,
                number: 0,
                calls: HashMap::new(),
                lines: HashMap::new(),
                shown: Vec::new(),
                nameless: None,
                density: 1.0,
                ended: Vec::new(),
                answers: 0,
            }),
            changed: Condvar::new(),
            wake,
        }
    }

    pub(super) fn cli(&self) -> &Path {
        &self.cli
    }

    fn hash(&self) -> std::io::Result<String> {
        let mut hash = lock(&self.hash);
        if let Some(hash) = hash.as_ref() {
            return Ok(hash.clone());
        }
        let mut digest = Sha256::new();
        std::io::copy(&mut std::fs::File::open(&self.cli)?, &mut digest)?;
        let digest = digest.finalize();
        let made: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        *hash = Some(made.clone());
        Ok(made)
    }

    /// Use `link` from now on. `told` hears what the server says.
    pub(super) fn connect(self: &Arc<Self>, link: PanelLink, told: impl Fn() + Send + 'static) {
        let host = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("made-browser-server".to_owned())
            .spawn(move || {
                // Without it nothing can be sent, but what is there works on.
                let offered = host.hash().unwrap_or_default();
                let mut state = lock(&host.state);
                state.heard = false;
                state.connections += 1;
                state.link = Some(link.clone());
                link.send(&ToHost::Hello {
                    density: state.density,
                    offered,
                    shown: state.shown.clone(),
                    nameless: state.nameless.clone(),
                });
                drop(state);
                while let Some((message, data)) = link.receive() {
                    host.receive(message, data, &told);
                }
                host.disconnect(&link);
            });
    }

    fn receive(&self, message: ToPanel, data: Vec<u8>, told: &dyn Fn()) {
        let mut state = lock(&self.state);
        match message {
            ToPanel::State(mut now) => {
                // Each one takes threads here, whatever the server says.
                now.browsers.truncate(MAX_BROWSERS);
                now.roots.truncate(MAX_ROOTS);
                state.answers += 1;
                let numbers = now.browsers.iter().map(|it| it.browser);
                // Another Made may have given numbers before this one.
                let last = numbers.filter(|number| number % 2 == 1).max();
                state.browser = state.browser.max(last.unwrap_or(1));
                let has = |id: &u64| now.browsers.iter().any(|it| it.browser == *id);
                state.ended.retain(has);
                if !state.heard {
                    // It may have missed these.
                    if let Some(link) = &state.link {
                        for browser in &state.ended {
                            link.send(&ToHost::End { browser: *browser });
                        }
                    }
                }
                state.heard = true;
                state.told = now;
                drop(state);
                told();
            }
            ToPanel::Ran { call, code, stdout } => {
                let call = state.calls.remove(&call);
                drop(state);
                let (stdout, stderr) = data.split_at(stdout.min(data.len()));
                let output = Output {
                    success: code == Some(0),
                    stdout: stdout.to_vec(),
                    stderr: stderr.to_vec(),
                };
                if let Some(call) = call {
                    let _ = call.send(Ok(output));
                }
            }
            ToPanel::NotRun { call, reason } => {
                if let Some(call) = state.calls.remove(&call) {
                    let _ = call.send(Err(reason));
                }
            }
            ToPanel::Connected { connection } => {
                if let Some(line) = state.lines.get(&connection) {
                    line.change(|line| line.open = true);
                }
            }
            ToPanel::Data { connection } => {
                if let Some(line) = state.lines.get(&connection) {
                    line.change(|line| {
                        line.unread.extend(data);
                        line.closed |= line.unread.len() > MAX_UNREAD;
                    });
                }
            }
            ToPanel::Close { connection } => {
                if let Some(line) = state.lines.remove(&connection) {
                    line.change(|line| line.closed = true);
                }
            }
            ToPanel::Stored { error } => {
                state.sending = Sending::No;
                if error.is_none() {
                    // The server's own list follows.
                    let hash = lock(&self.hash).clone();
                    state.told.stored.extend(hash);
                }
                state.failure = error;
            }
        }
        self.changed.notify_all();
        self.wake.wake();
    }

    fn disconnect(&self, link: &PanelLink) {
        link.close();
        let mut state = lock(&self.state);
        // Another one may have taken its place.
        let same = |now: &PanelLink| now.is(link);
        if !state.link.as_ref().is_some_and(same) {
            return;
        }
        state.link = None;
        state.sending = Sending::No;
        state.calls.clear();
        for (_, line) in state.lines.drain() {
            line.change(|line| line.closed = true);
        }
        drop(state);
        self.changed.notify_all();
        self.wake.wake();
    }

    fn send(&self, message: &ToHost) {
        if let Some(link) = &lock(&self.state).link {
            link.send(message);
        }
    }

    /// What the server said last.
    pub(super) fn told(&self) -> HostState {
        let state = lock(&self.state);
        let mut told = state.told.clone();
        told.browsers
            .retain(|it| !state.ended.contains(&it.browser));
        told
    }

    /// Whether what it said is from this connection.
    pub(super) fn is_connected(&self) -> bool {
        let state = lock(&self.state);
        state.link.is_some() && state.heard
    }

    pub(super) fn show(&self, conversation: &Conversation) {
        let key = Key {
            agent: conversation.agent.to_owned(),
            id: conversation.id.clone(),
        };
        let mut state = lock(&self.state);
        state.shown.retain(|shown| *shown != key);
        state.shown.push(key.clone());
        drop(state);
        self.send(&ToHost::Show(key));
    }

    pub(super) fn set_nameless(&self, agent: Option<&str>) {
        let mut state = lock(&self.state);
        if state.nameless.as_deref() != agent {
            state.nameless = agent.map(str::to_owned);
            let message = ToHost::Nameless(state.nameless.clone());
            drop(state);
            self.send(&message);
        }
    }

    pub(super) fn set_density(&self, density: f32) {
        let mut state = lock(&self.state);
        if state.density.to_bits() != density.to_bits() {
            state.density = density;
            drop(state);
            self.send(&ToHost::Density(density));
        }
    }

    /// A new browser, for `conversation` or for the next one.
    pub(super) fn create(
        self: &Arc<Self>,
        conversation: Option<&Conversation>,
    ) -> Result<ServerBrowser, String> {
        if !self.is_connected() {
            return Err(NOT_CONNECTED.to_owned());
        }
        let mut state = lock(&self.state);
        state.browser += 2;
        let id = state.browser;
        let connection = state.connections;
        drop(state);
        self.send(&ToHost::Create {
            browser: id,
            key: conversation.map(|conversation| Key {
                agent: conversation.agent.to_owned(),
                id: conversation.id.clone(),
            }),
        });
        Ok(ServerBrowser {
            asked_in: Some(connection),
            ..self.browser(id)
        })
    }

    /// One that the server has.
    pub(super) fn browser(self: &Arc<Self>, id: u64) -> ServerBrowser {
        ServerBrowser {
            host: Arc::clone(self),
            id,
            asked_in: None,
        }
    }

    // The browser command.

    /// Have the server say again what it has, and wait for that a moment.
    fn look(&self) {
        let state = lock(&self.state);
        let Some(link) = state.link.clone().filter(|_| state.heard) else {
            return;
        };
        let before = state.answers;
        link.send(&ToHost::Look);
        drop(self.changed.wait_timeout_while(state, LOOK_WAIT, |state| {
            state.link.is_some() && state.answers == before
        }));
    }

    /// What a browser waits for, if it does.
    pub(super) fn setup(&self) -> Option<Setup> {
        const MEGABYTE: u64 = 1024 * 1024;
        let state = lock(&self.state);
        if state.link.is_none() || !state.heard {
            return None;
        }
        match (&state.sending, &state.told.chrome) {
            (_, ServerChrome::Unsupported) => None,
            (Sending::Yes(sent), _) => Some(Setup::Sending(
                sent / MEGABYTE,
                self.size.div_ceil(MEGABYTE),
            )),
            (_, ServerChrome::Downloading { done, total }) => Some(Setup::Download(*done, *total)),
            (_, ServerChrome::Missing { .. }) => Some(Setup::Send),
            (_, ServerChrome::Found) => (!self.is_stored(&state)).then_some(Setup::Send),
        }
    }

    fn is_stored(&self, state: &State) -> bool {
        lock(&self.hash)
            .as_ref()
            .is_some_and(|hash| state.told.stored.contains(hash))
    }

    /// What an agent's command waits for.
    pub(super) fn wanted(&self) -> Option<Setup> {
        let waits = self.told().browsers.iter().any(|browser| browser.waits);
        waits.then(|| self.setup()).flatten()
    }

    pub(super) fn question(&self) -> ServerQuestion {
        let state = lock(&self.state);
        let sending = state.failure.as_ref();
        let sending = sending.map(|error| format!("It could not be sent: {error}"));
        let (download, failed) = match &state.told.chrome {
            ServerChrome::Missing { failure } => (true, failure.as_ref()),
            _ => (false, None),
        };
        let failed = failed.map(|error| format!("The browser could not be downloaded: {error}"));
        ServerQuestion {
            server: self.name.clone(),
            send: (!self.is_stored(&state)).then(|| self.size.div_ceil(1_000_000)),
            download,
            failure: sending.or(failed),
        }
    }

    /// The user agreed to bring what is missing to the server.
    pub(super) fn agree(self: &Arc<Self>) {
        let mut state = lock(&self.state);
        if matches!(state.told.chrome, ServerChrome::Missing { .. }) {
            if let Some(link) = &state.link {
                // It waits there for the browser command.
                link.send(&ToHost::Download);
            }
            if self.is_stored(&state) {
                // The server says so in a moment.
                state.told.chrome = ServerChrome::Downloading { done: 0, total: 0 };
            }
        }
        let stored = self.is_stored(&state);
        drop(state);
        if !stored {
            self.send_cli();
        }
        self.changed.notify_all();
    }

    /// Send the browser command to the server.
    fn send_cli(self: &Arc<Self>) {
        let mut state = lock(&self.state);
        let Some(link) = state.link.clone() else {
            return;
        };
        if matches!(state.sending, Sending::Yes(_)) {
            return;
        }
        state.sending = Sending::Yes(0);
        state.failure = None;
        state.attempts += 1;
        let attempt = state.attempts;
        drop(state);
        self.changed.notify_all();
        let host = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("made-browser-send".to_owned())
            .spawn(move || {
                if let Err(error) = host.send_file(&link, attempt) {
                    let mut state = lock(&host.state);
                    if !state.is_sending(attempt) {
                        return;
                    }
                    state.sending = Sending::No;
                    state.failure = Some(error.to_string());
                    drop(state);
                    host.changed.notify_all();
                    host.wake.wake();
                }
            });
    }

    fn send_file(&self, link: &PanelLink, attempt: u64) -> std::io::Result<()> {
        const STEP: u64 = 1024 * 1024;
        // The parts of one that failed must not get between those of the next.
        let _alone = lock(&self.sends);
        let sha256 = self.hash()?;
        let mut file = std::fs::File::open(&self.cli)?;
        link.send(&ToHost::Store {
            size: self.size,
            sha256,
        });
        let mut part = vec![0; made_remote::browser_link::PART];
        let mut sent = 0;
        loop {
            let read = file.read(&mut part)?;
            // Closed: the end of the connection tells the rest. The server may
            // also have refused it already.
            let goes_on = lock(&self.state).is_sending(attempt);
            if read == 0 || !goes_on || !link.send_data(&ToHost::StorePart, &[&part[..read]]) {
                return Ok(());
            }
            let before = sent;
            sent += read as u64;
            if before / STEP != sent / STEP {
                let mut state = lock(&self.state);
                if matches!(state.sending, Sending::Yes(_)) {
                    state.sending = Sending::Yes(sent);
                }
                drop(state);
                self.changed.notify_all();
                self.wake.wake();
            }
        }
    }
}

impl std::fmt::Debug for ServerBrowser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ServerBrowser").field(&self.id).finish()
    }
}

/// One browser on the server.
#[derive(Clone)]
pub(super) struct ServerBrowser {
    host: Arc<Host>,
    pub(super) id: u64,
    /// The connection in which the server was asked for it.
    asked_in: Option<u64>,
}

impl ServerBrowser {
    fn info(&self) -> Option<BrowserInfo> {
        let state = lock(&self.host.state);
        let mut browsers = state.told.browsers.iter();
        browsers.find(|it| it.browser == self.id).cloned()
    }

    /// Whether the server may still answer the request for it.
    pub(super) fn is_expected(&self) -> bool {
        self.asked_in == Some(lock(&self.host.state).connections)
    }

    pub(super) fn process(&self) -> Option<u32> {
        self.info()?.process
    }

    pub(super) fn streams(&self) -> bool {
        self.info().is_some_and(|browser| browser.streams)
    }

    /// Whether what is known of it is from this connection.
    pub(super) fn is_connected(&self) -> bool {
        self.host.is_connected()
    }

    /// Wait until its command is on the server, if it can run there. `waiting`
    /// receives what for, and returns whether to keep waiting, which this
    /// returns too.
    pub(super) fn prepare(&self, waiting: &mut dyn FnMut(Setup) -> bool) -> bool {
        // The user may have installed a Chrome since.
        if matches!(self.host.told().chrome, ServerChrome::Missing { .. }) {
            self.host.look();
        }
        // Otherwise the command itself says why it does not run.
        let mut looked = Instant::now();
        while let Some(step) = self.host.setup() {
            // Another tab may have sent it.
            if matches!(step, Setup::Send) && looked.elapsed() > STORED_POLL {
                self.host.look();
                looked = Instant::now();
            }
            if !waiting(step) {
                return false;
            }
            let state = lock(&self.host.state);
            drop(
                self.host
                    .changed
                    .wait_timeout(state, Duration::from_millis(500)),
            );
        }
        true
    }

    pub(super) fn output(&self, args: &[&str]) -> Result<Output, String> {
        let (sender, answer) = mpsc::channel();
        let mut state = lock(&self.host.state);
        let link = state.link.clone().filter(|_| state.heard);
        let link = link.ok_or(NOT_CONNECTED)?;
        if state.told.chrome == ServerChrome::Unsupported {
            return Err(UNSUPPORTED.to_owned());
        }
        state.number += 1;
        let call = state.number;
        state.calls.insert(call, sender);
        drop(state);
        link.send(&ToHost::Run {
            call,
            browser: self.id,
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        });
        // The end of the connection drops the other end.
        answer
            .recv()
            .unwrap_or_else(|_| Err("The connection to the server was lost.".to_owned()))
    }

    pub(super) fn connect(&self, door: Door) -> std::io::Result<Line> {
        let mut state = lock(&self.host.state);
        let link = state.link.clone().ok_or(ErrorKind::NotConnected)?;
        state.number += 1;
        let line = Arc::new(ServerLine {
            link: link.clone(),
            number: state.number,
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        state.lines.insert(line.number, Arc::clone(&line));
        drop(state);
        link.send(&ToHost::Connect {
            connection: line.number,
            browser: self.id,
            door,
        });
        let line = Line::Server(Arc::new(HeldLine {
            line,
            host: Arc::clone(&self.host),
        }));
        let Line::Server(held) = &line else {
            return Err(ErrorKind::NotConnected.into());
        };
        let waits = |line: &mut LineState| !line.open && !line.closed;
        let waited = held
            .line
            .changed
            .wait_timeout_while(lock(&held.line.state), CONNECT_TIMEOUT, waits)
            .unwrap_or_else(PoisonError::into_inner);
        let open = waited.0.open;
        drop(waited);
        if open {
            Ok(line)
        } else {
            Err(ErrorKind::ConnectionRefused.into())
        }
    }

    pub(super) fn end_processes(&self) {
        self.host.send(&ToHost::EndProcesses { browser: self.id });
    }

    /// End it for good, also when the server hears that only later.
    pub(super) fn discard(&self) {
        let mut state = lock(&self.host.state);
        if !state.ended.contains(&self.id) {
            state.ended.push(self.id);
        }
        drop(state);
        self.host.send(&ToHost::End { browser: self.id });
    }
}

#[derive(Default)]
struct LineState {
    open: bool,
    closed: bool,
    unread: VecDeque<u8>,
    timeout: Option<Duration>,
}

/// A connection to a browser on the server.
struct ServerLine {
    link: PanelLink,
    number: u64,
    state: Mutex<LineState>,
    changed: Condvar,
}

impl ServerLine {
    fn change(&self, change: impl FnOnce(&mut LineState)) {
        change(&mut lock(&self.state));
        self.changed.notify_all();
    }

    fn read(&self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let mut state = lock(&self.state);
        let deadline = state.timeout.map(|timeout| Instant::now() + timeout);
        while state.unread.is_empty() && !state.closed {
            state = match deadline {
                None => self
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(ErrorKind::TimedOut.into());
                    }
                    self.changed
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
        state.unread.read(buffer)
    }

    fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
        let message = ToHost::Data {
            connection: self.number,
        };
        for part in bytes.chunks(made_remote::browser_link::PART) {
            if lock(&self.state).closed || !self.link.send_data(&message, &[part]) {
                return Err(ErrorKind::BrokenPipe.into());
            }
        }
        Ok(())
    }
}

/// Ends the connection with its last user.
pub(super) struct HeldLine {
    line: Arc<ServerLine>,
    host: Arc<Host>,
}

impl HeldLine {
    fn shutdown(&self) {
        let known = lock(&self.host.state).lines.remove(&self.line.number);
        if known.is_some() {
            self.line.link.send(&ToHost::Close {
                connection: self.line.number,
            });
        }
        self.line.change(|line| line.closed = true);
    }
}

impl Drop for HeldLine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// A connection to a browser, wherever it runs. Clones share it.
#[derive(Clone)]
pub(super) enum Line {
    Local(Arc<TcpStream>),
    Server(Arc<HeldLine>),
}

impl Line {
    /// Connect to `port` of this computer.
    pub(super) fn local(port: u16) -> std::io::Result<Self> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let tcp = TcpStream::connect_timeout(&address, Duration::from_secs(1))?;
        tcp.set_nodelay(true)?;
        Ok(Self::Local(Arc::new(tcp)))
    }

    pub(super) fn set_read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        match self {
            Self::Local(tcp) => tcp.set_read_timeout(timeout),
            Self::Server(held) => {
                held.line.change(|line| line.timeout = timeout);
                Ok(())
            }
        }
    }

    pub(super) fn shutdown(&self) {
        match self {
            Self::Local(tcp) => {
                let _ = tcp.shutdown(Shutdown::Both);
            }
            Self::Server(held) => held.shutdown(),
        }
    }
}

impl std::io::Read for Line {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Local(tcp) => (&**tcp).read(buffer),
            Self::Server(held) => held.line.read(buffer),
        }
    }
}

impl std::io::Write for Line {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Local(tcp) => (&**tcp).write(bytes),
            Self::Server(held) => held.line.write(bytes).map(|()| bytes.len()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
