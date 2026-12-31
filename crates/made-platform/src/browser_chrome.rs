//! The Chrome a tab's browser runs. `agent-browser install` downloads Google's
//! "Chrome for Testing" into the user's `.agent-browser` folder, once the user
//! agreed to it. Without it the CLI finds the installed Chrome by itself.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::PlatformFamily;

/// How often a downloaded Chrome is updated: it never updates itself.
const UPDATE_EVERY: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// A download that stands still this long is given up.
const STALLED: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_millis(100);
const STOPPED: &str = "the download stopped";
/// How long the end of an installer may take.
const STOP_WAIT: Duration = Duration::from_secs(5);
/// The answer of a user who wants to be asked again, also when a Chrome that
/// another program downloaded is there.
const ASK: &str = "ask";
/// The note with the process id of a running installer. One that stays tells of
/// an installer that outlived its Made.
const INSTALLING: &str = "installing";
/// Begins the names of folders that are being deleted.
const REMOVED: &str = "made-removed-";

/// What a tab without a Chrome waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The user's answer: download one, or use the installed one.
    Ask,
    /// Megabytes so far and in all; zeros before the first is known.
    Download(u64, u64),
}

/// What may help when Chrome does not start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Repair {
    pub download: bool,
    /// Use the Chrome installed on this computer.
    pub installed: bool,
}

/// One run of the installer, watched by every tab that waits for it.
struct Attempt {
    home: PathBuf,
    /// A Chrome is there already: nobody waits.
    update: bool,
    progress: Mutex<(u64, u64)>,
    result: Mutex<Option<Result<(), String>>>,
    /// Nobody wants it any more.
    stop: AtomicBool,
}

static CURRENT: Mutex<Option<Arc<Attempt>>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Counts changes of the answer and of a download, for those who wait.
static CHANGES: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());

/// The answer was withdrawn this often: a browser that was ready asks again.
static WITHDRAWN: AtomicU64 = AtomicU64::new(1);

/// The variable by which the CLI finds the user's home folder.
pub fn home_variable() -> &'static str {
    match PlatformFamily::current() {
        PlatformFamily::Windows => "USERPROFILE",
        PlatformFamily::MacOs | PlatformFamily::Linux => "HOME",
    }
}

pub fn notify_change() {
    *lock(&CHANGES.0) += 1;
    CHANGES.1.notify_all();
}

/// Wait for a change, or a second: another Made may have changed the files.
pub fn wait_change() {
    let seen = lock(&CHANGES.0);
    let before = *seen;
    let _ = CHANGES
        .1
        .wait_timeout_while(seen, Duration::from_secs(1), |now| *now == before);
}

/// The Chrome of one browser.
#[derive(Debug, Clone)]
pub struct Chrome {
    cli: PathBuf,
    /// The user's home folder, where the CLI keeps what it downloads.
    home: PathBuf,
    /// Made's own notes: the user's answer, and the versions Made downloaded.
    notes: PathBuf,
    /// The folder of the browsers' own folders.
    run: PathBuf,
    /// [`WITHDRAWN`] when this browser was last allowed to start, or 0.
    ready: Arc<AtomicU64>,
}

impl Chrome {
    /// `run` is the folder of the browsers' own folders.
    pub fn new(cli: &Path, home: &Path, notes: &Path, run: &Path) -> Self {
        Self {
            cli: cli.to_path_buf(),
            home: home.to_path_buf(),
            notes: notes.to_path_buf(),
            run: run.to_path_buf(),
            ready: Arc::default(),
        }
    }

    #[must_use]
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// The Chrome to run, named because the CLI would take version 9 for newer
    /// than 10. Without one the CLI looks for an installed Chrome by itself.
    pub fn executable(&self) -> Option<PathBuf> {
        if self.note("choice") == "installed" {
            return crate::installed_chrome();
        }
        let version = self.versions().into_iter().next()?;
        program_in(&self.browsers().join(version))
    }

    #[must_use]
    pub fn is_installed(&self) -> bool {
        is_installed_chosen(&self.notes)
    }

    fn browsers(&self) -> PathBuf {
        browsers_in(&self.home)
    }

    fn versions(&self) -> Vec<String> {
        versions_in(&self.home, &self.notes)
    }

    fn note(&self, name: &str) -> String {
        std::fs::read_to_string(self.notes.join(name)).unwrap_or_default()
    }

    fn write_note(&self, name: &str, text: &str) -> Result<(), String> {
        crate::ensure_app_directory(&self.notes).map_err(|error| error.to_string())?;
        std::fs::write(self.notes.join(name), text).map_err(|error| error.to_string())
    }

    /// The versions Made downloaded; others belong to other programs.
    fn downloaded(&self) -> Vec<String> {
        self.note("versions").lines().map(str::to_owned).collect()
    }

    /// Record the user's answer, for every tab and later runs.
    pub fn choose(&self, download: bool) -> Result<(), String> {
        let saved = self.write_note("choice", if download { "download" } else { "installed" });
        notify_change();
        saved
    }

    fn is_settled(&self) -> bool {
        waited_for(&self.home).is_none()
            && match self.note("choice").as_str() {
                "installed" => true,
                ASK => false,
                _ => !self.versions().is_empty(),
            }
    }

    fn set_ready(&self) {
        self.ready
            .store(WITHDRAWN.load(Ordering::Acquire), Ordering::Release);
        notify_change();
    }

    /// Whether the browser may start without waiting for anything.
    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire) == WITHDRAWN.load(Ordering::Acquire) || self.is_settled()
    }

    /// Wait until the browser can start. `waiting` receives what for, and
    /// returns whether to keep waiting. An error is why a download failed, in
    /// which case this tab stays with the installed Chrome; `None` means that
    /// nobody waits any more.
    pub fn prepare(&self, waiting: &mut dyn FnMut(Step) -> bool) -> Option<Result<(), String>> {
        let mut attempt: Option<Arc<Attempt>> = None;
        while self.ready.load(Ordering::Acquire) != WITHDRAWN.load(Ordering::Acquire) {
            attempt = attempt.or_else(|| waited_for(&self.home));
            let step = if let Some(attempt) = &attempt {
                if let Some(result) = lock(&attempt.result).clone() {
                    self.set_ready();
                    return Some(result);
                }
                let (done, total) = *lock(&attempt.progress);
                Step::Download(done, total)
            } else if self.is_settled() {
                self.set_ready();
                break;
            } else if self.note("choice") == "download" {
                attempt = Some(self.install(false));
                continue;
            } else {
                Step::Ask
            };
            if !waiting(step) {
                return None;
            }
            wait_change();
        }
        Some(Ok(()))
    }

    /// Whether the next browser runs a downloaded Chrome.
    fn runs_downloaded(&self) -> bool {
        !self.versions().is_empty() && self.note("choice") != "installed"
    }

    /// Whether Made downloaded the Chrome that the next browser runs.
    fn runs_own(&self) -> bool {
        let versions = self.versions();
        self.runs_downloaded()
            && versions
                .first()
                .is_some_and(|version| self.downloaded().contains(version))
    }

    /// What may help when the Chrome in use does not start.
    pub fn repair(&self) -> Repair {
        Repair {
            // Another program's download is not Made's to replace.
            download: !self.runs_downloaded() || self.runs_own(),
            installed: self.runs_downloaded() && crate::installed_chrome().is_some(),
        }
    }

    /// Download a Chrome in place of the one that does not start. `own` is
    /// this browser's process file.
    pub fn reinstall(&self, own: &Path) -> Result<(), String> {
        let broken = self.runs_own().then(|| self.versions().swap_remove(0));
        if broken.is_some() && self.is_in_use(Some(own)) {
            return Err("Close the other browsers before downloading again.".to_owned());
        }
        self.choose(true)?;
        if let Some(version) = broken {
            std::fs::remove_dir_all(self.browsers().join(version))
                .map_err(|error| error.to_string())?;
        }
        self.ready.store(0, Ordering::Release);
        if self.versions().is_empty() {
            self.install(false);
        }
        Ok(())
    }

    /// Look for a newer version now and then, while a browser is in use. The
    /// next browser that starts runs it.
    pub fn update_if_due(&self) {
        let checked = std::fs::metadata(self.notes.join("checked"))
            .and_then(|file| file.modified())
            .ok()
            .and_then(|time| time.elapsed().ok());
        if self.note("choice") == "download"
            && self.runs_own()
            && checked.is_none_or(|age| age > UPDATE_EVERY)
        {
            self.install(true);
        }
    }

    /// The running installer, or a new one.
    fn install(&self, update: bool) -> Arc<Attempt> {
        let mut current = lock(&CURRENT);
        if let Some(attempt) = current.as_ref() {
            if attempt.home == self.home && lock(&attempt.result).is_none() {
                return Arc::clone(attempt);
            }
        }
        let attempt = Arc::new(Attempt {
            home: self.home.clone(),
            update,
            progress: Mutex::new((0, 0)),
            result: Mutex::new(None),
            stop: AtomicBool::new(false),
        });
        *current = Some(Arc::clone(&attempt));
        let (chrome, worker) = (self.clone(), Arc::clone(&attempt));
        let spawned = std::thread::Builder::new()
            .name("made-browser-install".to_owned())
            .spawn(move || {
                let result = chrome.run_installer(&worker);
                *lock(&worker.result) = Some(result);
                notify_change();
            });
        if let Err(error) = spawned {
            *lock(&attempt.result) = Some(Err(error.to_string()));
        }
        attempt
    }

    /// End the download that this process runs, and wait until nothing of it
    /// is left. Tabs that wait for it hear that it stopped.
    pub fn stop(&self) {
        let current = lock(&CURRENT).clone();
        let Some(attempt) = current.filter(|attempt| attempt.home == self.home) else {
            return;
        };
        attempt.stop.store(true, Ordering::Release);
        let deadline = Instant::now() + STOP_WAIT;
        while lock(&attempt.result).is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn run_installer(&self, attempt: &Attempt) -> Result<(), String> {
        let text = |error: std::io::Error| error.to_string();
        crate::ensure_app_directory(&self.notes).map_err(|error| error.to_string())?;
        let stopped = || attempt.stop.load(Ordering::Acquire);
        let lock = std::fs::File::create(self.notes.join("lock")).map_err(text)?;
        // Another tab or Made may be downloading.
        while let Err(error) = lock.try_lock() {
            if let std::fs::TryLockError::Error(error) = error {
                return Err(error.to_string());
            }
            if stopped() {
                return Err(STOPPED.to_owned());
            }
            self.note_progress(attempt);
            std::thread::sleep(POLL);
        }
        if let Some(pid) = self.installer() {
            // Of a Made that quit. One that stands still is not waited for.
            let _ = self.follow(attempt, &mut || Ok(!is_running(pid)));
        }
        if stopped() {
            // That installer may still be writing: the next one settles it.
            return Err(STOPPED.to_owned());
        }
        self.settle_install();
        // A failure counts too: once a week is enough.
        self.write_note("checked", "")?;
        // A file, not a pipe: the installer finishes also when Made exits.
        let log = self.notes.join("install.log");
        let output = std::fs::File::create(&log).map_err(text)?;
        let mut command = Command::new(&self.cli);
        command
            .arg("install")
            .env(home_variable(), &self.home)
            .stdin(Stdio::null())
            .stdout(output.try_clone().map_err(text)?)
            .stderr(output);
        crate::hide_console_window(&mut command);
        let mut child = command.spawn().map_err(text)?;
        self.write_note(INSTALLING, &child.id().to_string())?;
        let mut status = None;
        let finished = self.follow(attempt, &mut || {
            status = child.try_wait()?;
            Ok(status.is_some())
        });
        if !matches!(finished, Ok(true)) {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.settle_install();
        if !finished.map_err(text)? {
            return Err(STOPPED.to_owned());
        }
        if status.is_some_and(|status| status.success()) {
            return Ok(());
        }
        let log = std::fs::read_to_string(&log).unwrap_or_default();
        let reason = log.lines().rfind(|line| !line.trim().is_empty());
        Err(reason.map_or_else(
            || "the installer failed".to_owned(),
            |line| line.trim().trim_start_matches("✗ ").to_owned(),
        ))
    }

    /// Report the installer's progress until it ended. Returns whether it did:
    /// one that stands still, or that nobody wants, is given up.
    fn follow(
        &self,
        attempt: &Attempt,
        ended: &mut dyn FnMut() -> std::io::Result<bool>,
    ) -> std::io::Result<bool> {
        let log = self.notes.join("install.log");
        let mut size = 0;
        let mut moved = Instant::now();
        while !ended()? {
            let written = std::fs::metadata(&log).map_or(0, |log| log.len());
            if written != size {
                size = written;
                moved = Instant::now();
                self.note_progress(attempt);
            } else if moved.elapsed() > STALLED {
                return Ok(false);
            }
            if attempt.stop.load(Ordering::Acquire) {
                return Ok(false);
            }
            std::thread::sleep(POLL);
        }
        Ok(true)
    }

    /// Take the progress from what the running installer wrote.
    fn note_progress(&self, attempt: &Attempt) {
        let Some(now) = last_progress(&self.note("install.log")) else {
            return;
        };
        if std::mem::replace(&mut *lock(&attempt.progress), now) != now {
            notify_change();
        }
    }

    /// The installer that runs, or did when its Made ended.
    fn installer(&self) -> Option<u32> {
        self.note(INSTALLING).trim().parse().ok()
    }

    /// Record what an ended installer left: a version that is Made's from now
    /// on, or an incomplete one to delete.
    fn settle_install(&self) {
        if self.installer().is_none() {
            return;
        }
        if let Some(version) = being_installed(&self.notes) {
            let log = self.note("install.log");
            if log.contains("installed successfully") {
                let mut versions = self.downloaded();
                versions.retain(|known| *known != version);
                versions.push(version);
                let _ = self.write_note("versions", &versions.join("\n"));
            } else {
                let _ = std::fs::remove_dir_all(self.browsers().join(version));
            }
        }
        let _ = std::fs::remove_file(self.notes.join(INSTALLING));
        notify_change();
    }

    /// One Made at a time changes the downloaded versions.
    fn alone(&self) -> std::io::Result<std::fs::File> {
        let mut file = std::fs::File::create(self.notes.join("lock"))?;
        file.lock()?;
        file.flush()?;
        Ok(file)
    }

    /// Finish what an earlier Made left, and remove what Made downloaded before
    /// the version in use.
    pub fn remove_old(&self) {
        remove_removed(&self.home);
        if self.downloaded().len() < 2 && self.installer().is_none() {
            return;
        }
        let Ok(_alone) = self.alone() else {
            return;
        };
        if self.installer().is_some_and(is_running) {
            return;
        }
        self.settle_install();
        if self.is_in_use(None) {
            return;
        }
        let Some(newest) = self.versions().into_iter().next() else {
            return;
        };
        let mut kept = self.downloaded();
        kept.retain(|version| {
            // Only a plain folder name is one of these.
            let ours = version.starts_with("chrome-") && !version.contains(['/', '\\']);
            *version == newest
                || (ours && std::fs::remove_dir_all(self.browsers().join(version)).is_err())
        });
        let _ = self.write_note("versions", &kept.join("\n"));
    }

    fn is_in_use(&self, own: Option<&Path>) -> bool {
        in_use(&self.home, &self.run, own)
    }
}

/// The command by which the user installs the libraries that Chrome needs,
/// where `cli` knows how to. It asks for administrator rights itself.
#[must_use]
pub fn libraries_command(cli: &Path) -> Option<String> {
    let cli = cli.to_str()?;
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"/._-".contains(&byte);
    let cli = if cli.bytes().all(plain) {
        cli.to_owned()
    } else {
        format!("'{}'", cli.replace('\'', r"'\''"))
    };
    (PlatformFamily::current() == PlatformFamily::Linux)
        .then(|| format!("{cli} install --with-deps"))
}

/// Whether a browser other than `own` runs, of Made or of another program.
fn in_use(home: &Path, run: &Path, own: Option<&Path>) -> bool {
    let files = |folder: &Path| std::fs::read_dir(folder).into_iter().flatten().flatten();
    let own_folders = crate::browser_folder::is_own(run)
        .then(|| files(run).map(|entry| entry.path()))
        .into_iter()
        .flatten();
    own_folders
        .chain([home.join(".agent-browser")])
        .flat_map(|folder| files(&folder).collect::<Vec<_>>())
        .any(|entry| {
            let path = entry.path();
            path.extension().is_some_and(|extension| extension == "pid")
                && Some(path.as_path()) != own
                && std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|pid| pid.trim().parse().ok())
                    .is_some_and(|pid| crate::process_parent(pid).is_some())
        })
}

/// The installer that tabs without a Chrome wait for.
fn waited_for(home: &Path) -> Option<Arc<Attempt>> {
    let current = lock(&CURRENT);
    let attempt = current.as_ref()?;
    (attempt.home == home && !attempt.update && lock(&attempt.result).is_none())
        .then(|| Arc::clone(attempt))
}

/// The last `10/192 MB (5%)` of the installer's output.
fn last_progress(log: &str) -> Option<(u64, u64)> {
    let line = log
        .rsplit(['\r', '\n'])
        .find(|line| line.contains(" MB ("))?;
    let (done, rest) = line.trim().split_once('/')?;
    let (total, _) = rest.split_once(' ')?;
    Some((done.parse().ok()?, total.parse().ok()?))
}

fn browsers_in(home: &Path) -> PathBuf {
    home.join(".agent-browser").join("browsers")
}

fn is_running(pid: u32) -> bool {
    crate::process_parent(pid).is_some()
}

/// The version that an installer downloads now, from its own words. One that
/// was there already is another program's.
fn being_installed(notes: &Path) -> Option<String> {
    let note = |name: &str| std::fs::read_to_string(notes.join(name)).ok();
    note(INSTALLING)?;
    let log = note("install.log")?;
    let (_, version) = log.split_once("Downloading Chrome ")?;
    let version = version.split_whitespace().next()?;
    let plain = |byte: u8| byte.is_ascii_digit() || byte == b'.';
    version
        .bytes()
        .all(plain)
        .then(|| format!("chrome-{version}"))
}

/// The program in a downloaded version, where the CLI looks for it.
fn program_in(version: &Path) -> Option<PathBuf> {
    let app = "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing";
    let (folders, program): (&[&str], &str) = match PlatformFamily::current() {
        PlatformFamily::MacOs => (&["", "chrome-mac-arm64", "chrome-mac-x64"], app),
        PlatformFamily::Linux => (&["", "chrome-linux64", "chrome-linux-arm64"], "chrome"),
        PlatformFamily::Windows => (&["", "chrome-win64"], "chrome.exe"),
    };
    folders
        .iter()
        .map(|folder| version.join(folder).join(program))
        .find(|program| program.is_file())
}

/// Downloaded versions that can run, the newest first.
fn versions_in(home: &Path, notes: &Path) -> Vec<String> {
    let incomplete = being_installed(notes);
    let mut versions = folders_in(home);
    versions.retain(|version| {
        Some(version) != incomplete.as_ref()
            && program_in(&browsers_in(home).join(version)).is_some()
    });
    versions
}

/// The folders of all versions, the newest first.
fn folders_in(home: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(browsers_in(home));
    let mut names: Vec<String> = entries
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with("chrome-"))
        .collect();
    names.sort_by_cached_key(|name| {
        let numbers = name.trim_start_matches("chrome-").split('.');
        let numbers: Vec<u64> = numbers.map(|part| part.parse().unwrap_or(0)).collect();
        std::cmp::Reverse(numbers)
    });
    names
}

/// The versions that Made downloaded and are still there; others belong to
/// other programs.
fn own_versions(home: &Path, notes: &Path) -> Vec<String> {
    let own = std::fs::read_to_string(notes.join("versions")).unwrap_or_default();
    let mut versions = folders_in(home);
    versions.retain(|version| own.lines().any(|line| line == version));
    versions
}

/// Whether there is a Chrome that Made downloaded, to remove.
pub fn is_downloaded(home: &Path, notes: &Path) -> bool {
    !own_versions(home, notes).is_empty()
}

/// Whether the user chose the installed Chrome over a download.
pub fn is_installed_chosen(notes: &Path) -> bool {
    std::fs::read_to_string(notes.join("choice")).is_ok_and(|choice| choice == "installed")
}

/// Forget the user's answer: the next use asks again. `run` is the folder
/// of the browsers' own folders.
pub fn ask_again(home: &Path, notes: &Path, run: &Path) -> Result<(), String> {
    withdraw(home, notes, run).map(drop)
}

/// As [`ask_again`]. No Made changes the versions while the result lives.
fn withdraw(home: &Path, notes: &Path, run: &Path) -> Result<std::fs::File, String> {
    let saving = |error: &dyn std::fmt::Display| format!("The answer could not be saved: {error}");
    crate::ensure_app_directory(notes).map_err(|error| saving(&error))?;
    let alone = std::fs::File::create(notes.join("lock")).map_err(|error| saving(&error))?;
    let orphan = std::fs::read_to_string(notes.join(INSTALLING))
        .ok()
        .and_then(|pid| pid.trim().parse().ok())
        .is_some_and(is_running);
    if orphan || alone.try_lock().is_err() {
        return Err("The browser is being downloaded. Try again when it is done.".to_owned());
    }
    if in_use(home, run, None) {
        return Err("Close the browser in every tab first.".to_owned());
    }
    std::fs::write(notes.join("choice"), ASK).map_err(|error| saving(&error))?;
    // Browsers that were allowed to start ask too.
    WITHDRAWN.fetch_add(1, Ordering::AcqRel);
    notify_change();
    Ok(alone)
}

/// Remove every Chrome that Made downloaded, and ask again on the next use.
/// The files, hundreds of megabytes, go in the background.
pub fn uninstall(home: &Path, notes: &Path, run: &Path) -> Result<(), String> {
    let _alone = withdraw(home, notes, run)?;
    let browsers = browsers_in(home);
    for version in own_versions(home, notes) {
        std::fs::rename(
            browsers.join(&version),
            browsers.join(format!("{REMOVED}{version}")),
        )
        .map_err(|error| format!("The browser could not be removed: {error}"))?;
    }
    for note in ["versions", "checked"] {
        let _ = std::fs::remove_file(notes.join(note));
    }
    let home = home.to_path_buf();
    // The next Made finishes what this one does not.
    let _ = std::thread::Builder::new()
        .name("made-browser-uninstall".to_owned())
        .spawn(move || remove_removed(&home));
    Ok(())
}

fn remove_removed(home: &Path) {
    let entries = std::fs::read_dir(browsers_in(home));
    for entry in entries.into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(REMOVED) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The Chrome that the next browser runs, for About.
pub fn describe(home: &Path, notes: &Path) -> String {
    let choice = std::fs::read_to_string(notes.join("choice")).unwrap_or_default();
    let versions = versions_in(home, notes);
    let version = versions
        .first()
        .and_then(|name| name.strip_prefix("chrome-"));
    match (choice.as_str(), version) {
        ("installed", _) => "Chrome installed on this computer".to_owned(),
        (ASK, _) | ("", None) => "Not chosen yet, the next use asks".to_owned(),
        (_, Some(version)) => format!("Chrome for Testing {version}"),
        (_, None) => "Chrome for Testing not downloaded yet".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The installer is one per process: these tests take turns.
    static TURN: Mutex<()> = Mutex::new(());

    struct Fixture {
        temp: tempfile::TempDir,
    }

    impl Fixture {
        /// `None` on Windows, which runs no shell script as the installer.
        fn new(installer: &str) -> Option<Self> {
            if cfg!(windows) {
                return None;
            }
            // Not in `TMPDIR`: another test changes it and removes that folder.
            let temp = tempfile::tempdir_in("/tmp").unwrap();
            let cli = temp.path().join("agent-browser");
            let mut file = std::fs::File::create(&cli).unwrap();
            crate::set_private_executable(&file).unwrap();
            write!(
                file,
                "#!/bin/sh\n[ \"$1\" = install ] || exit 9\nB=\"$HOME/.agent-browser/browsers\"\n{installer}\n"
            )
            .unwrap();
            drop(file);
            std::fs::create_dir(temp.path().join("run")).unwrap();
            Some(Self { temp })
        }

        fn chrome(&self) -> Chrome {
            let at = |name: &str| self.temp.path().join(name);
            Chrome::new(&at("agent-browser"), &at("home"), &at("notes"), &at("run"))
        }

        fn add(&self, version: &str) {
            let folder = self.temp.path().join("home/.agent-browser/browsers");
            // A folder inside a version stands for what is wrong with it.
            std::fs::create_dir_all(folder.join(version)).unwrap();
            let version = folder.join(version.split('/').next().unwrap());
            let program = version.join(PROGRAM);
            std::fs::create_dir_all(program.parent().unwrap()).unwrap();
            std::fs::write(program, "").unwrap();
        }
    }

    const PROGRAM: &str = if cfg!(target_os = "macos") {
        "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"
    } else {
        "chrome"
    };

    /// As the pinned CLI writes it.
    const WORKS: &str = r#"
        echo '  Downloading Chrome 2 for this computer'
        printf '\r  10/192 MB (5%%)' >&2; sleep 0.3
        P="$B/chrome-2/Google Chrome for Testing.app/Contents/MacOS"
        mkdir -p "$P"; : > "$P/Google Chrome for Testing"; : > "$B/chrome-2/chrome"
        echo '✓ Chrome 2 installed successfully'"#;

    #[test]
    fn nothing_is_downloaded_before_the_user_agrees() {
        let _turn = lock(&TURN);
        let Some(fixture) = Fixture::new(WORKS) else {
            return;
        };
        let chrome = fixture.chrome();
        let mut asked = 0;
        let left = chrome.prepare(&mut |step| {
            assert_eq!(step, Step::Ask);
            asked += 1;
            asked < 3
        });
        assert_eq!(left, None);
        assert!(chrome.versions().is_empty() && !chrome.is_ready());
        let shown = || describe(&chrome.home, &chrome.notes);
        assert_eq!(shown(), "Not chosen yet, the next use asks");

        chrome.choose(true).unwrap();
        let mut steps = Vec::new();
        let done = chrome.prepare(&mut |step| {
            steps.push(step);
            true
        });
        assert_eq!(done, Some(Ok(())));
        assert!(steps.contains(&Step::Download(10, 192)), "{steps:?}");
        assert_eq!(chrome.versions(), ["chrome-2"]);
        assert_eq!(shown(), "Chrome for Testing 2");
        // The next browser waits for nothing.
        assert!(fixture.chrome().is_ready());
    }

    #[test]
    fn uninstalling_removes_the_download_and_asks_again() {
        let _turn = lock(&TURN);
        let Some(fixture) = Fixture::new(WORKS) else {
            return;
        };
        fixture.add("chrome-2");
        let chrome = fixture.chrome();
        chrome.choose(true).unwrap();
        chrome.write_note("versions", "chrome-2").unwrap();
        fixture.add("chrome-1");
        let sessions = chrome.run.as_path();
        std::fs::create_dir(sessions.join("one")).unwrap();
        let pid = sessions.join("one/b.pid");
        std::fs::write(&pid, std::process::id().to_string()).unwrap();
        assert!(uninstall(&chrome.home, &chrome.notes, sessions).is_err());
        assert!(is_downloaded(&chrome.home, &chrome.notes));
        std::fs::remove_file(pid).unwrap();
        uninstall(&chrome.home, &chrome.notes, sessions).unwrap();
        assert!(!is_downloaded(&chrome.home, &chrome.notes));
        assert_eq!(chrome.versions(), ["chrome-1"], "another program's stays");
        let mut step = None;
        let left = chrome.prepare(&mut |now| {
            step = Some(now);
            false
        });
        assert_eq!((left, step), (None, Some(Step::Ask)));
    }

    #[test]
    fn a_refusal_holds_for_every_tab() {
        let _turn = lock(&TURN);
        let Some(fixture) = Fixture::new(WORKS) else {
            return;
        };
        fixture.chrome().choose(false).unwrap();
        let chrome = fixture.chrome();
        assert_eq!(chrome.prepare(&mut |_| panic!("waits")), Some(Ok(())));
        assert!(chrome.versions().is_empty());
        let shown = describe(&chrome.home, &chrome.notes);
        assert_eq!(shown, "Chrome installed on this computer");

        // Until the user wants to choose again, in open tabs too.
        let sessions = chrome.run.as_path();
        ask_again(&chrome.home, &chrome.notes, sessions).unwrap();
        assert!(!is_installed_chosen(&chrome.notes));
        let mut step = None;
        let left = chrome.prepare(&mut |now| {
            step = Some(now);
            false
        });
        assert_eq!((left, step), (None, Some(Step::Ask)));
    }

    #[test]
    fn a_failed_download_says_why_and_lets_the_tab_go_on() {
        let _turn = lock(&TURN);
        let Some(fixture) = Fixture::new("echo '✗ no network' >&2; exit 1") else {
            return;
        };
        let chrome = fixture.chrome();
        chrome.choose(true).unwrap();
        let result = chrome.prepare(&mut |_| true);
        assert_eq!(result, Some(Err("no network".to_owned())));
        assert_eq!(chrome.prepare(&mut |_| panic!("waits")), Some(Ok(())));
    }

    #[test]
    fn a_stopped_download_leaves_nothing_behind() {
        let _turn = lock(&TURN);
        let slow = format!("mkdir -p \"$B/chrome-2\"; echo '  Downloading Chrome 2 for this'\necho $$ > \"$HOME/pid\"; exec sleep 60\n{WORKS}");
        let Some(fixture) = Fixture::new(&slow) else {
            return;
        };
        let chrome = fixture.chrome();
        std::fs::create_dir(&chrome.home).unwrap();
        chrome.choose(true).unwrap();
        let waiting = chrome.clone();
        let waiting = std::thread::spawn(move || waiting.prepare(&mut |_| true));
        let pid = loop {
            let pid = std::fs::read_to_string(chrome.home.join("pid")).unwrap_or_default();
            if let Ok(pid) = pid.trim().parse() {
                break pid;
            }
            std::thread::sleep(POLL);
        };
        chrome.stop();
        assert!(!is_running(pid));
        assert!(folders_in(&chrome.home).is_empty() && chrome.installer().is_none());
        assert_eq!(waiting.join().unwrap(), Some(Err(STOPPED.to_owned())));
    }

    #[test]
    fn a_tab_that_waits_for_another_shows_its_progress_and_uses_what_it_got() {
        let _turn = lock(&TURN);
        let Some(fixture) = Fixture::new("echo again > \"$HOME.ran\"") else {
            return;
        };
        let chrome = fixture.chrome();
        chrome.choose(true).unwrap();
        // As another process that downloads.
        let other = std::fs::File::create(chrome.notes.join("lock")).unwrap();
        other.lock().unwrap();
        let log = "  Downloading Chrome 2 for this\n\r  10/192 MB (5%)";
        chrome.write_note("install.log", log).unwrap();
        let mut other = Some(other);
        let done = chrome.prepare(&mut |step| {
            if step == Step::Download(10, 192) && other.is_some() {
                fixture.add("chrome-2");
                other = None;
            }
            true
        });
        assert_eq!((done, other.is_none()), (Some(Ok(())), true));
        assert_eq!(chrome.versions(), ["chrome-2"]);
    }

    #[test]
    fn stopping_leaves_an_installer_of_another_process_alone() {
        let _turn = lock(&TURN);
        let Some(fixture) = Fixture::new(WORKS) else {
            return;
        };
        fixture.add("chrome-3");
        let chrome = fixture.chrome();
        chrome.choose(true).unwrap();
        let log = "  Downloading Chrome 3 for this computer\n";
        chrome.write_note("install.log", log).unwrap();
        let own = std::process::id().to_string();
        chrome.write_note(INSTALLING, &own).unwrap();
        let waiting = chrome.clone();
        let waiting = std::thread::spawn(move || waiting.prepare(&mut |_| true));
        while waited_for(&chrome.home).is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(POLL * 2);
        chrome.stop();
        assert_eq!(waiting.join().unwrap(), Some(Err(STOPPED.to_owned())));
        assert!(chrome.installer().is_some() && chrome.versions().is_empty());
        assert_eq!(folders_in(&chrome.home), ["chrome-3"]);
    }

    #[test]
    fn the_command_for_the_libraries_can_be_pasted_into_a_shell() {
        if PlatformFamily::current() != PlatformFamily::Linux {
            return;
        }
        let command = |cli: &str| libraries_command(Path::new(cli)).unwrap();
        let plain = "/home/me/.local/agent-browser";
        assert_eq!(command(plain), format!("{plain} install --with-deps"));
        let quoted = r"'/home/my '\''s; x/agent-browser' install --with-deps";
        assert_eq!(command("/home/my 's; x/agent-browser"), quoted);
    }

    #[test]
    fn a_broken_version_is_downloaded_again_unless_a_browser_runs() {
        let _turn = lock(&TURN);
        let Some(fixture) = Fixture::new(WORKS) else {
            return;
        };
        fixture.add("chrome-2/broken");
        let chrome = fixture.chrome();
        chrome.write_note("versions", "chrome-2").unwrap();
        for folder in ["own", "other"] {
            std::fs::create_dir(chrome.run.join(folder)).unwrap();
        }
        let own = chrome.run.join("own/b.pid");
        std::fs::write(&own, std::process::id().to_string()).unwrap();
        let other = chrome.run.join("other/b.pid");
        std::fs::copy(&own, &other).unwrap();
        assert!(chrome.reinstall(&own).is_err());
        assert!(chrome.browsers().join("chrome-2/broken").exists());
        std::fs::remove_file(other).unwrap();
        chrome.reinstall(&own).unwrap();
        assert_eq!(chrome.prepare(&mut |_| true), Some(Ok(())));
        assert_eq!(chrome.versions(), ["chrome-2"]);
        assert!(!chrome.browsers().join("chrome-2/broken").exists());
    }

    #[test]
    fn the_newest_version_is_the_highest_number() {
        let _turn = lock(&TURN);
        let Some(fixture) = Fixture::new(WORKS) else {
            return;
        };
        let (old, new) = ("chrome-143.0.7499.40", "chrome-143.0.7499.192");
        fixture.add(old);
        fixture.add(new);
        let chrome = fixture.chrome();
        chrome
            .write_note("versions", &format!("{old}\n{new}"))
            .unwrap();
        let program = chrome.browsers().join(new).join(PROGRAM);
        assert_eq!(chrome.executable(), Some(program));
        chrome.remove_old();
        assert_eq!(chrome.versions(), [new]);
    }

    #[test]
    fn an_installer_that_outlived_its_made_is_accounted_for() {
        let _turn = lock(&TURN);
        let Some(fixture) = Fixture::new(WORKS) else {
            return;
        };
        fixture.add("chrome-3");
        let chrome = fixture.chrome();
        let log = "  Downloading Chrome 3 for this computer\n";
        chrome.write_note("install.log", log).unwrap();
        let own = std::process::id().to_string();
        chrome.write_note(INSTALLING, &own).unwrap();
        // While it runs, its version is incomplete.
        chrome.remove_old();
        assert!(chrome.versions().is_empty() && !chrome.is_ready());
        assert!(uninstall(&chrome.home, &chrome.notes, &chrome.run).is_err());
        // It was stopped.
        chrome.write_note(INSTALLING, "4294967294").unwrap();
        chrome.remove_old();
        assert!(folders_in(&chrome.home).is_empty() && chrome.downloaded().is_empty());
        // It finished.
        fixture.add("chrome-3");
        let log = format!("{log}✓ Chrome 3 installed successfully\n");
        chrome.write_note("install.log", &log).unwrap();
        chrome.write_note(INSTALLING, "4294967294").unwrap();
        chrome.remove_old();
        assert_eq!(chrome.downloaded(), ["chrome-3"]);
        assert_eq!(chrome.versions(), ["chrome-3"]);
    }

    #[test]
    fn an_update_keeps_other_programs_versions_and_removes_its_own_old_one() {
        let _turn = lock(&TURN);
        let Some(fixture) = Fixture::new(WORKS) else {
            return;
        };
        fixture.add("chrome-0");
        fixture.add("chrome-1");
        let chrome = fixture.chrome();
        chrome.write_note("versions", "chrome-1").unwrap();
        chrome.update_if_due();
        assert_eq!(chrome.versions().len(), 2, "the user did not agree");
        chrome.choose(true).unwrap();
        chrome.update_if_due();
        let attempt = lock(&CURRENT).clone().unwrap();
        assert!(attempt.update && waited_for(&chrome.home).is_none());
        while lock(&attempt.result).is_none() {
            std::thread::sleep(POLL);
        }
        assert_eq!(chrome.versions(), ["chrome-2", "chrome-1", "chrome-0"]);
        chrome.remove_old();
        assert_eq!(chrome.versions(), ["chrome-2", "chrome-0"]);
        assert_eq!(chrome.downloaded(), ["chrome-2"]);
        // Not due again.
        chrome.update_if_due();
        assert!(Arc::ptr_eq(&attempt, lock(&CURRENT).as_ref().unwrap()));
    }
}
