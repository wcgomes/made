//! One browser: how its CLI is started, its lifetime and its end.

use super::*;

/// A browser nobody uses closes itself, also when Made did not exit cleanly.
/// Commands and input are use.
const IDLE_TIMEOUT_MS: &str = "600000";
/// macOS limits a socket path to 104 bytes, Linux to 108.
const MAX_SOCKET_PATH: usize = 100;
/// The CLI's name of the browser. Each one has a folder of its own, so that a
/// command for all of a folder's browsers reaches no other conversation's.
const SESSION: &str = "b";

/// The files of one browser, in its own folder: the CLI's files, and Chrome's
/// temporary profile, by which its processes are recognized.
#[derive(Debug, Clone)]
pub(super) struct Folder(pub(super) PathBuf);

impl Folder {
    pub(super) fn pid_file(&self) -> PathBuf {
        self.0.join(format!("{SESSION}.pid"))
    }

    pub(super) fn port_file(&self) -> PathBuf {
        self.0.join(format!("{SESSION}.stream"))
    }

    fn config(&self) -> PathBuf {
        self.0.join("config.json")
    }

    /// Whether the CLI's background process runs. A crashed one leaves its
    /// files behind.
    pub(super) fn is_alive(&self) -> bool {
        std::fs::read_to_string(self.pid_file())
            .ok()
            .and_then(|pid| pid.trim().parse().ok())
            .is_some_and(|pid| made_platform::process_parent(pid).is_some())
    }

    /// End every process of the browser now.
    pub(super) fn end_processes(&self, cli: &Path) {
        let _ = made_platform::end_browser_processes(&self.0, &self.pid_file(), cli);
        for file in ["pid", "sock", "port", "stream"] {
            let _ = std::fs::remove_file(self.0.join(SESSION).with_extension(file));
        }
    }

    /// End the browser at once and remove all it kept, sign-ins included.
    ///
    /// An empty file takes the folder's place until a later Made clears it: a
    /// command that still waits for the browser would otherwise start another
    /// one there, which nobody ends. So it is there before the processes end.
    pub(super) fn discard(&self, cli: &Path) {
        let gone = self.0.with_extension("gone");
        for _ in 0..20 {
            // Windows refuses to move a folder that a process uses.
            let moved = std::fs::rename(&self.0, &gone);
            eprintln!("DIAG {:?} {:?} rename {moved:?}", Instant::now(), self.0);
            if !self.0.is_file() && moved.is_err() {
                let pid = std::fs::read_to_string(self.pid_file());
                let ended = made_platform::end_browser_processes(&self.0, &self.pid_file(), cli);
                eprintln!("DIAG pid {pid:?} ended {ended:?}");
                self.end_processes(cli);
                let removed = std::fs::remove_dir_all(&self.0);
                eprintln!("DIAG removed {removed:?}");
                if removed.is_err() {
                    let out = Command::new("powershell").args(["-NoProfile", "-Command", &format!(
                        "Get-ChildItem -Recurse -Force '{}' | Select-Object -First 15 -ExpandProperty FullName; Get-CimInstance Win32_Process | Where-Object {{ $_.Name -match 'chrome|agent' }} | ForEach-Object {{ \"$($_.ProcessId) $($_.ParentProcessId) $($_.CommandLine)\".Substring(0, [Math]::Min(300, \"$($_.ProcessId) $($_.ParentProcessId) $($_.CommandLine)\".Length)) }}; whoami; (Get-Acl '{}').Access | Out-String", self.0.display(), self.0.display())]).output();
                    if let Ok(out) = out { eprintln!("DIAG left {} {}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)); }
                }
            }
            let replaced = self.0.is_file() || std::fs::File::create_new(&self.0).is_ok();
            // Another thread may still be at it.
            if gone.is_dir() {
                let pid_file = Self(gone.clone()).pid_file();
                let ended = made_platform::end_browser_processes(&self.0, &pid_file, cli);
                // Chrome may still write while its processes end.
                let removed = std::fs::remove_dir_all(&gone);
                eprintln!("DIAG gone: ended {ended:?} removed {removed:?}");
            }
            if replaced && !gone.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

/// How the CLI is started for one browser.
#[derive(Debug, Clone)]
pub(super) struct Launcher {
    pub(super) tools: BrowserTools,
    pub(super) folder: Folder,
    pub(super) chrome: Chrome,
    /// Pixels of one page point, so that text is as sharp as the screen allows.
    pub(super) density: f32,
    /// The Chrome this browser started with, once it did. The CLI starts a
    /// running one again, without its pages, when a command names another.
    pub(super) started: Arc<Mutex<Option<Started>>>,
    /// No Chrome started, though the CLI's process runs: each command takes
    /// the Chrome that is chosen now.
    pub(super) failed: Arc<AtomicBool>,
}

/// The program of a running browser; `None` when the CLI looked for one.
#[derive(Debug, Clone)]
pub(super) struct Started(Option<PathBuf>);

impl Launcher {
    fn executable(&self) -> Option<PathBuf> {
        let mut started = lock(&self.started);
        if self.failed.load(Ordering::Acquire) || !self.folder.is_alive() {
            *started = None;
        }
        started
            .get_or_insert_with(|| Started(self.chrome.executable()))
            .0
            .clone()
    }

    /// The variables that make the CLI use this browser and no other. They
    /// replace every variable of the CLI that the caller inherited.
    pub(super) fn env(&self) -> Vec<(OsString, OsString)> {
        let dir = self.folder.0.as_os_str();
        let scale = format!("--force-device-scale-factor={}", self.density);
        let config = self.folder.config();
        let mut pairs: Vec<(&str, &OsStr)> = vec![
            ("AGENT_BROWSER_SESSION", SESSION.as_ref()),
            ("AGENT_BROWSER_SOCKET_DIR", dir),
            // An explicit file replaces the user's and the project's, which
            // could name another browser or a saved profile.
            ("AGENT_BROWSER_CONFIG", config.as_os_str()),
            ("AGENT_BROWSER_ARGS", scale.as_ref()),
            ("AGENT_BROWSER_IDLE_TIMEOUT_MS", IDLE_TIMEOUT_MS.as_ref()),
            ("AGENT_BROWSER_NO_VERSION_CHECK", "1".as_ref()),
            ("AGENT_BROWSER_STREAM_QUALITY", "85".as_ref()),
            // Above any page Made asks for, so that frames keep every pixel.
            ("AGENT_BROWSER_STREAM_MAX_WIDTH", "7680".as_ref()),
            ("AGENT_BROWSER_STREAM_MAX_HEIGHT", "4320".as_ref()),
        ];
        // The profile is made in the temporary folder.
        if PlatformFamily::current() == PlatformFamily::Windows {
            pairs.extend([("TMP", dir), ("TEMP", dir)]);
        } else {
            pairs.push(("TMPDIR", dir));
        }
        let executable = self.executable();
        if let Some(executable) = &executable {
            pairs.push(("AGENT_BROWSER_EXECUTABLE_PATH", executable.as_os_str()));
        }
        pairs
            .into_iter()
            .map(|(key, value)| (key.into(), value.to_owned()))
            .collect()
    }

    pub(super) fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.tools.cli);
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("AGENT_BROWSER_") {
                command.env_remove(key);
            }
        }
        // With it the CLI turns Chrome's sandbox off.
        command.env_remove("CI");
        command.envs(self.env()).args(args).stdin(Stdio::null());
        // An installed Chrome does not start on Windows with another home.
        #[cfg(test)]
        if PlatformFamily::current() != PlatformFamily::Windows || !self.chrome.is_installed() {
            command.env(chrome::home_variable(), self.chrome.home());
        }
        made_platform::hide_console_window(&mut command);
        command
    }

    pub(super) fn run(&self, args: &[&str]) -> Result<String, String> {
        let output = self
            .command(args)
            .output()
            .map_err(|error| format!("The browser could not be started: {error}"))?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        let text = String::from_utf8_lossy(&output.stderr);
        if let Some(error) = start_error(&text) {
            return Err(error);
        }
        let line = text.lines().rfind(|line| !line.trim().is_empty());
        Err(line.map_or_else(
            || "The browser did not answer.".to_owned(),
            |line| line.trim().trim_start_matches("✗ ").to_owned(),
        ))
    }
}

/// The CLI's report that no browser could be started, in short.
pub(super) fn start_error(text: &str) -> Option<String> {
    if text.contains("engine_not_installed:") {
        return Some(format!("{NOT_FOUND}."));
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
            "{NOT_STARTED}: this computer lacks the library {library}"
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
    /// `None` once it ends.
    tasks: Option<Sender<Task>>,
    runner: Option<std::thread::JoinHandle<()>>,
}

impl Browser {
    pub(super) fn new(
        tools: BrowserTools,
        dir: PathBuf,
        chrome: Chrome,
        density: f32,
        wake: &AppWake,
    ) -> Result<Self, String> {
        let folder = Folder(dir);
        let socket = folder.0.join(format!("{SESSION}.sock"));
        // Windows uses a port in place of the socket.
        if PlatformFamily::current() != PlatformFamily::Windows
            && socket.as_os_str().len() > MAX_SOCKET_PATH
        {
            return Err(format!(
                "browser unavailable: the socket path is too long ({} bytes)",
                socket.as_os_str().len()
            ));
        }
        let failed = |error: std::io::Error| format!("browser unavailable: {error}");
        made_platform::ensure_app_directory(&folder.0)
            .map_err(|error| format!("browser unavailable: {error}"))?;
        std::fs::write(folder.config(), "{}").map_err(failed)?;
        let launcher = Launcher {
            tools,
            folder,
            chrome,
            density,
            started: Arc::default(),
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
            tasks: Some(tasks),
            runner: Some(runner),
        })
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
        let chrome = &self.launcher.chrome;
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
        let ending = Ending::new(&launcher);
        // The tab does not wait for it.
        let _ = std::thread::Builder::new()
            .name("made-browser-close".to_owned())
            .spawn(move || {
                launcher.folder.discard(&launcher.tools.cli);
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
    fn new(launcher: &Launcher) -> Self {
        let dir = launcher.folder.0.clone();
        lock(&ENDING).push((dir.clone(), launcher.tools.cli.clone()));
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
pub(super) fn prepare_chrome(chrome: &Chrome, shared: &Shared, wake: &AppWake) -> bool {
    let show = |setup: Option<Setup>| {
        let mut page = lock(&shared.page);
        if page.setup != setup {
            page.setup = setup;
            drop(page);
            wake.wake();
        }
    };
    let result = chrome.prepare(&mut |setup| {
        show(Some(setup));
        !shared.stop.load(Ordering::Acquire)
    });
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
