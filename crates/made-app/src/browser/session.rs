//! One browser: how its CLI is started, its lifetime and its end.

use super::*;

/// How the CLI is started for one browser, wherever it runs.
#[derive(Debug, Clone)]
pub(super) struct Launcher {
    pub(super) place: Place,
    /// Pixels of one page point, so that text is as sharp as the screen allows.
    pub(super) density: f32,
    /// No Chrome started, though the CLI's process runs: each command takes
    /// the Chrome that is chosen now.
    pub(super) failed: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
pub(super) enum Place {
    Local(Local),
    /// On the server of an SSH tab.
    Server(ServerBrowser),
}

/// A browser of this computer.
#[derive(Debug, Clone)]
pub(super) struct Local {
    pub(super) tools: BrowserTools,
    pub(super) folder: Folder,
    pub(super) chrome: Chrome,
    /// The Chrome this browser started with, once it did. The CLI starts a
    /// running one again, without its pages, when a command names another.
    pub(super) started: Arc<Mutex<Option<Started>>>,
}

/// How a running browser started. The CLI starts it again, too, when a command
/// names another look.
#[derive(Debug, Clone)]
pub(super) struct Started {
    /// `None` when the CLI looked for one.
    program: Option<PathBuf>,
    scheme: Option<SystemTheme>,
}

/// How a command of the CLI ended.
pub(super) struct Output {
    pub(super) success: bool,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
}

impl Launcher {
    /// The browser, when it is one of this computer.
    pub(super) fn local(&self) -> Option<&Local> {
        match &self.place {
            Place::Local(local) => Some(local),
            Place::Server(_) => None,
        }
    }

    pub(super) fn is_alive(&self) -> bool {
        match &self.place {
            Place::Local(local) => local.folder.is_alive(),
            Place::Server(browser) => browser.process().is_some(),
        }
    }

    /// Whether its commands reach it now.
    pub(super) fn is_reachable(&self) -> bool {
        match &self.place {
            Place::Local(_) => true,
            Place::Server(browser) => browser.is_connected(),
        }
    }

    /// The CLI's background process, which another one can replace.
    pub(super) fn process(&self) -> Option<u32> {
        match &self.place {
            Place::Local(local) => local.folder.process(),
            Place::Server(browser) => browser.process(),
        }
    }

    /// Whether it runs and streams its page.
    pub(super) fn streams(&self) -> bool {
        match &self.place {
            Place::Local(local) => {
                if local.folder.stream_port().is_none() {
                    return false;
                }
                let alive = local.folder.is_alive();
                if !alive {
                    // It crashed: its Chrome must not stay, nor stand in the
                    // next one's way.
                    self.end_processes();
                }
                alive
            }
            Place::Server(browser) => browser.streams(),
        }
    }

    /// Whether a change of the browser is only noticed by looking at it. A
    /// server tells it.
    pub(super) fn needs_polling(&self) -> bool {
        match &self.place {
            Place::Local(_) => true,
            Place::Server(browser) => browser.is_connected() && browser.streams(),
        }
    }

    pub(super) fn connect(&self, door: Door) -> std::io::Result<Line> {
        match &self.place {
            Place::Local(local) => {
                let port = match door {
                    Door::Stream => local.folder.stream_port(),
                    Door::Chrome => local.folder.chrome_port(),
                };
                Line::local(port.ok_or(ErrorKind::NotFound)?)
            }
            Place::Server(browser) => browser.connect(door),
        }
    }

    /// End every process of the browser now.
    pub(super) fn end_processes(&self) {
        match &self.place {
            Place::Local(local) => local.folder.end_processes(&local.tools.cli),
            Place::Server(browser) => browser.end_processes(),
        }
    }

    /// End the browser at once and remove all it kept, sign-ins included.
    pub(super) fn discard(&self) {
        match &self.place {
            Place::Local(local) => local.folder.discard(&local.tools.cli),
            Place::Server(browser) => browser.discard(),
        }
    }

    /// What may help when no Chrome starts.
    pub(super) fn repair(&self) -> Repair {
        self.local()
            .map_or_else(Repair::default, |local| local.chrome.repair())
    }

    /// The short time limit of a test, from its own home folder.
    #[cfg(test)]
    pub(super) fn test_idle(&self) -> Option<Duration> {
        self.local()?.test_idle()
    }

    pub(super) fn run(&self, args: &[&str]) -> Result<String, String> {
        self.answer(&self.output(args)?)
    }

    pub(super) fn output(&self, args: &[&str]) -> Result<Output, String> {
        match &self.place {
            Place::Local(local) => local.output(self.env_of(local), args),
            Place::Server(browser) => browser.output(args),
        }
    }

    fn env_of(&self, local: &Local) -> Vec<(OsString, OsString)> {
        let started = local.started(self.failed.load(Ordering::Acquire));
        let program = started.program.as_deref();
        let mut env = local.folder.env(self.density, program, &[]);
        env.extend(started.scheme.map(|scheme| {
            let scheme = scheme::word(scheme);
            ("AGENT_BROWSER_COLOR_SCHEME".into(), scheme.into())
        }));
        env
    }

    /// The look that the browser's pages have until they are told another.
    /// Chrome's own, where it was given none, is light.
    pub(super) fn scheme(&self) -> SystemTheme {
        self.local()
            .and_then(|local| lock(&local.started).as_ref()?.scheme)
            .unwrap_or(SystemTheme::Light)
    }

    /// The variables that make the CLI use this browser and no other.
    pub(super) fn env(&self) -> Vec<(OsString, OsString)> {
        self.local()
            .map_or_else(Vec::new, |local| self.env_of(local))
    }

    /// What a command printed, or its error in short.
    pub(super) fn answer(&self, output: &Output) -> Result<String, String> {
        if output.success {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        let text = String::from_utf8_lossy(&output.stderr);
        let computer = match self.place {
            Place::Local(_) => "computer",
            Place::Server(_) => "server",
        };
        if let Some(error) = start_error(&text, computer) {
            return Err(error);
        }
        let line = text.lines().rfind(|line| !line.trim().is_empty());
        Err(line.map_or_else(
            || "The browser did not answer.".to_owned(),
            |line| line.trim().trim_start_matches("✗ ").to_owned(),
        ))
    }
}

impl Local {
    fn started(&self, failed: bool) -> Started {
        let mut started = lock(&self.started);
        if failed || !self.folder.is_alive() {
            *started = None;
        }
        started
            .get_or_insert_with(|| Started {
                program: self.chrome.executable(),
                scheme: scheme::system(),
            })
            .clone()
    }

    pub(super) fn command(&self, env: Vec<(OsString, OsString)>, args: &[&str]) -> Command {
        #[cfg_attr(not(test), allow(unused_mut))]
        let mut command = Folder::command(&self.tools.cli, env, args);
        // An installed Chrome does not start on Windows with another home.
        #[cfg(test)]
        if PlatformFamily::current() != PlatformFamily::Windows || !self.chrome.is_installed() {
            command.env(chrome::home_variable(), self.chrome.home());
        }
        #[cfg(test)]
        if let Some(idle) = self.test_idle() {
            command.env(
                "AGENT_BROWSER_IDLE_TIMEOUT_MS",
                idle.as_millis().to_string(),
            );
        }
        command
    }

    #[cfg(test)]
    fn test_idle(&self) -> Option<Duration> {
        let idle = std::fs::read_to_string(self.chrome.home().join("idle")).ok()?;
        idle.parse().ok().map(Duration::from_millis)
    }

    fn output(&self, env: Vec<(OsString, OsString)>, args: &[&str]) -> Result<Output, String> {
        let mut command = self.command(env, args);
        let output = if PlatformFamily::current() == PlatformFamily::Windows {
            made_platform::browser_helper::output_with_repeat(&mut command, &self.folder.0)
        } else {
            command.output()
        };
        let output =
            output.map_err(|error| format!("The browser could not be started: {error}"))?;
        Ok(Output {
            success: output.status.success(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

/// The CLI's report that no browser could be started, in short.
pub(super) fn start_error(text: &str, computer: &str) -> Option<String> {
    if text.contains("engine_not_installed:") {
        return Some(format!("{NOT_FOUND} on this {computer}."));
    }
    let (_, reason) = text.split_once("driver_failed_to_start:")?;
    if reason.contains("apparmor_restrict_unprivileged_userns=1") {
        return Some(format!(
            "{NOT_STARTED}: this Linux blocks the sandbox of a downloaded Chrome (AppArmor). \
             An installed Google Chrome works"
        ));
    }
    // What Chrome itself said tells more, such as a missing library.
    let mut lines = reason.lines();
    let first = lines.next().unwrap_or_default();
    let said = lines
        .skip_while(|line| !line.starts_with("Chrome stderr"))
        .nth(1);
    let said = said.unwrap_or(first).trim();
    // Without the process, time and source line of Chrome's own log.
    let said = said
        .strip_prefix('[')
        .and_then(|rest| rest.split_once("] "))
        .map_or(said, |(_, message)| message);
    // The loader names Chrome's long path before the library.
    if let Some((_, missing)) = said.split_once("error while loading shared libraries: ") {
        let library = missing.split(':').next().unwrap_or(missing);
        return Some(format!(
            "{NOT_STARTED}: this {computer} {LACKS_LIBRARY} {library}"
        ));
    }
    Some(format!("{NOT_STARTED}: {said}"))
}

/// The browser of one conversation. Nothing runs before its first command.
/// Dropping it ends its processes and discards its profile.
pub(super) struct Browser {
    pub(super) launcher: Launcher,
    pub(super) shared: Arc<Shared>,
    pub(super) signals: Sender<Signal>,
    /// A server said that it has it.
    pub(super) told: AtomicBool,
    /// How many commands of agents that server counted.
    commands: AtomicU64,
    /// `None` once it ends.
    tasks: Option<Sender<Task>>,
    runner: Option<std::thread::JoinHandle<()>>,
}

impl Browser {
    /// One of this computer, with a folder of its own below `run`.
    pub(super) fn local(
        tools: BrowserTools,
        run: &Path,
        chrome: Chrome,
        density: f32,
        wake: &AppWake,
    ) -> Result<Self, String> {
        let folder = Folder::new_in(run);
        folder.create()?;
        let local = Local {
            tools,
            folder,
            chrome,
            started: Arc::default(),
        };
        Self::new(Place::Local(local), density, wake)
    }

    pub(super) fn new(place: Place, density: f32, wake: &AppWake) -> Result<Self, String> {
        let failed = |error: std::io::Error| format!("browser unavailable: {error}");
        let launcher = Launcher {
            place,
            density,
            failed: Arc::default(),
        };
        let shared = Arc::new(Shared::default());
        let (signals, signals_rx) = mpsc::channel();
        let (tasks, tasks_rx) = mpsc::channel();
        let watcher = Watcher {
            launcher: launcher.clone(),
            labels: Mutex::default(),
            icons: Mutex::default(),
            shared: Arc::clone(&shared),
            signals: signals.clone(),
            tasks: tasks.clone(),
            wake: wake.clone(),
        };
        std::thread::Builder::new()
            .name("made-browser-stream".to_owned())
            .spawn(move || watcher.run(&signals_rx))
            .map_err(failed)?;
        let runner = TaskRunner {
            launcher: launcher.clone(),
            shared: Arc::clone(&shared),
            wake: wake.clone(),
            signals: signals.clone(),
        };
        let runner = std::thread::Builder::new()
            .name("made-browser-tasks".to_owned())
            .spawn(move || runner.run(&tasks_rx))
            .map_err(failed)?;
        Ok(Self {
            launcher,
            shared,
            signals,
            told: AtomicBool::default(),
            commands: AtomicU64::default(),
            tasks: Some(tasks),
            runner: Some(runner),
        })
    }

    /// Take over what the server says of it.
    pub(super) fn follow(&self, info: &BrowserInfo) {
        self.told.store(true, Ordering::Release);
        if self.commands.swap(info.commands, Ordering::AcqRel) < info.commands {
            *lock(&self.shared.used) = Some(Instant::now());
        }
        let mut page = lock(&self.shared.page);
        // It is connected again.
        page.error
            .take_if(|error| error == super::server::NOT_CONNECTED);
        drop(page);
        let _ = self.signals.send(Signal::Look);
    }

    /// Run `task` after those asked before.
    pub(super) fn task(&self, task: Task) {
        if task.is_navigation() {
            let mut page = lock(&self.shared.page);
            page.busy = true;
            page.error = None;
            page.repair = None;
            if matches!(task, Task::Reinstall | Task::UseInstalled) {
                page.notice = None;
            }
        }
        if let Some(tasks) = &self.tasks {
            let _ = tasks.send(task);
        }
    }

    /// What a command needs to start this browser. It does not keep it open.
    pub(super) fn start(&self) -> Start {
        Start {
            launcher: self.launcher.clone(),
            shared: Arc::clone(&self.shared),
            signals: self.signals.clone(),
            tasks: self.tasks.clone(),
        }
    }
}

/// Starts a browser for an agent's command.
pub(super) struct Start {
    pub(super) launcher: Launcher,
    pub(super) shared: Arc<Shared>,
    signals: Sender<Signal>,
    tasks: Option<Sender<Task>>,
}

impl Start {
    /// Wait until the browser may start, asking the user if needed. Returns
    /// whether it may; `asking` tells whether the caller still waits.
    pub(super) fn wait_ready(&self, asking: &dyn Fn() -> bool) -> bool {
        let Some(Local { chrome, .. }) = self.launcher.local() else {
            // The server answers the commands of its agents.
            return false;
        };
        if chrome.is_ready() {
            let _ = self.signals.send(Signal::Look);
            if self.launcher.failed.load(Ordering::Acquire) {
                // This command may be the one that gets a Chrome to start.
                if let Some(tasks) = &self.tasks {
                    let _ = tasks.send(Task::CheckStart);
                }
            }
            return true;
        }
        self.shared.wanted.store(true, Ordering::Release);
        let _ = self.signals.send(Signal::Look);
        while asking() && !self.shared.stop.load(Ordering::Acquire) {
            if chrome.is_ready() {
                return true;
            }
            chrome::wait_change();
        }
        false
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        // Whoever asked for this browser may still hold a sender.
        if let Some(tasks) = self.tasks.take() {
            let _ = tasks.send(Task::EndFailed);
        }
        let _ = self.signals.send(Signal::Look);
        chrome::notify_change();
        let launcher = self.launcher.clone();
        let runner = self.runner.take();
        let ending = launcher.local().map(Ending::new);
        // The tab does not wait for it.
        let _ = std::thread::Builder::new()
            .name("made-browser-close".to_owned())
            .spawn(move || {
                launcher.discard();
                // A command that was running fails now.
                if let Some(runner) = runner {
                    let _ = runner.join();
                }
                drop(ending);
            });
    }
}

/// Browsers that are closing, which quitting Made ends at once.
static ENDING: Mutex<Vec<(PathBuf, PathBuf)>> = Mutex::new(Vec::new());

struct Ending(PathBuf);

impl Ending {
    fn new(local: &Local) -> Self {
        let dir = local.folder.0.clone();
        lock(&ENDING).push((dir.clone(), local.tools.cli.clone()));
        Self(dir)
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        lock(&ENDING).retain(|(dir, _)| *dir != self.0);
    }
}

/// End the browsers that are still closing.
pub(super) fn end_closing() {
    let closing = std::mem::take(&mut *lock(&ENDING));
    for (dir, cli) in closing {
        Folder(dir).discard(&cli);
    }
}

/// Wait until the browser may start and show what for. Returns whether it is
/// still wanted.
pub(super) fn prepare(launcher: &Launcher, shared: &Shared, wake: &AppWake) -> bool {
    let show = |setup: Option<Setup>| {
        let mut page = lock(&shared.page);
        if page.setup != setup {
            page.setup = setup;
            drop(page);
            wake.wake();
        }
    };
    let mut waiting = |setup| {
        show(Some(setup));
        !shared.stop.load(Ordering::Acquire)
    };
    let result = match &launcher.place {
        Place::Local(local) => local.chrome.prepare(&mut |step| waiting(step.into())),
        Place::Server(browser) => browser.prepare(&mut waiting).then_some(Ok(())),
    };
    show(None);
    if let Some(Err(reason)) = &result {
        let mut notice = format!(
            "The browser could not be downloaded: {}.",
            reason.trim_end_matches('.')
        );
        if made_platform::installed_chrome().is_some() {
            notice.push_str(" Using the Chrome installed on this computer.");
        }
        lock(&shared.page).notice = Some(notice);
        wake.wake();
    }
    result.is_some()
}
