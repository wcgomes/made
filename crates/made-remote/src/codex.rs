//! Codex plugin setup and the private per-tab spool shared by both hosts.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use made_codex_hook::{parse_record, Record, State, MAX_RECORD, MAX_SPOOL};
use made_explorer::Wake;
use made_platform::Environment;
use made_terminal::ResumeReport;
use serde_json::{json, Value};

use crate::filesystem::FileWatch;
use crate::protocol::CodexSetup;
use crate::sanitize::sanitize_display;

pub use made_codex_hook::SPOOL_ENV;

const MARKETPLACE: &str = "made-local";
const PLUGIN_ID: &str = "made-codex@made-local";
const MARKETPLACE_FILE: &str = ".agents/plugins/marketplace.json";
const PLUGIN_MANIFEST: &str = "plugins/made-codex/plugin.json";
const HOOKS_FILE: &str = "plugins/made-codex/hooks/hooks.json";
const HOOK_BINARY: &str = "plugins/made-codex/bin/made-codex-status";
/// The browser skill, below a plugin's folder. A package from before it has none.
const SKILL: &str = "skills/made-browser/SKILL.md";
const SKILL_AGENT: &str = "skills/made-browser/bin/agent";
const SKILL_BINARY: &str = "skills/made-browser/bin/made-browser";
/// The desktop skill, which only the desktop app's package has.
const DESKTOP_SKILL: &str = "skills/made-desktop/SKILL.md";
const DESKTOP_SKILL_AGENT: &str = "skills/made-desktop/bin/agent";
const DESKTOP_SKILL_BINARY: &str = "skills/made-desktop/bin/made-desktop";
const PLUGIN: &str = "plugins/made-codex";

pub const ARTIFACTS: &[&str] = &[
    "plugins/codex-made/.agents/plugins/marketplace.json",
    "plugins/codex-made/plugins/made-codex/plugin.json",
    "plugins/codex-made/plugins/made-codex/hooks/hooks.json",
    "plugins/codex-made/plugins/made-codex/bin/made-codex-status",
];

const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const IDLE_POLL_INTERVAL: Duration = Duration::from_secs(2);
const MAX_REPLY: u64 = 128 * 1024;

pub fn detect_codex(environment: &Environment) -> Option<PathBuf> {
    crate::grok::detect_on_path(environment, "codex").or_else(|| {
        let home = Path::new(environment.get("HOME")?);
        home.is_absolute().then_some(())?;
        made_platform::find_executable_on_path(
            OsStr::new("codex"),
            home.join(".local/bin").as_os_str(),
        )
    })
}

/// Install using Codex's CLI. Serialize Made's setup across tabs and processes.
/// Codex itself records the marketplace, plugin enablement and hook trust.
pub fn install(program: &Path, shipped_marketplace: &Path, data_dir: &Path) -> CodexSetup {
    install_inner(program, shipped_marketplace, data_dir).unwrap_or(CodexSetup::Unavailable)
}

fn install_inner(program: &Path, source: &Path, data: &Path) -> Option<CodexSetup> {
    let market = data.join("codex/marketplace");
    let lock = made_platform::open_private_log(data.join("codex/setup.lock")).ok()?;
    let started = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if started.elapsed() < COMMAND_TIMEOUT => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return None,
        }
    }
    let shipped_version = manifest_version(&source.join(PLUGIN_MANIFEST))?;
    let lacks_skill =
        |plugin: &Path| source.join(PLUGIN).join(SKILL).is_file() && !plugin.join(SKILL).is_file();
    if manifest_version(&market.join(PLUGIN_MANIFEST)).is_none_or(|v| {
        v < shipped_version || v == shipped_version && lacks_skill(&market.join(PLUGIN))
    }) {
        stage_marketplace(source, &market).ok()?;
    }
    let list = || {
        run_command(
            program,
            &["plugin", "list", "--json", "--marketplace", MARKETPLACE],
            None,
        )
    };
    let register = || {
        let path = fs::canonicalize(&market).ok()?;
        run_command(
            program,
            &["plugin", "marketplace", "add", "--json", path.to_str()?],
            None,
        )
    };
    let initial = list();
    let registered = initial.is_none();
    let report = initial.or_else(|| {
        register()?;
        list()
    })?;
    let listing: Value = serde_json::from_slice(&report).ok()?;
    if let Some(installed) = listing["installed"]
        .as_array()?
        .iter()
        .find(|plugin| plugin["pluginId"] == PLUGIN_ID)
    {
        if !installed["enabled"].as_bool()? {
            return Some(CodexSetup::Disabled);
        }
        let raw = installed["version"].as_str()?;
        let version = version(raw)?;
        let outdated = version < shipped_version
            || version == shipped_version
                && installed_copy(raw).is_some_and(|copy| lacks_skill(&copy));
        if !outdated {
            return Some(CodexSetup::Available);
        }
    }
    if !registered {
        register()?;
    }
    run_command(program, &["plugin", "add", "--json", PLUGIN_ID], None)?;
    Some(CodexSetup::Available)
}

/// Codex's own copy of the installed plugin, if it is where Codex keeps it.
fn installed_copy(version: &str) -> Option<PathBuf> {
    let home = std::env::var_os("CODEX_HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(std::env::home_dir()?.join(".codex")))?;
    let copy = home
        .join("plugins/cache")
        .join(MARKETPLACE)
        .join("made-codex")
        .join(version);
    copy.is_dir().then_some(copy)
}

fn version(raw: &str) -> Option<[u64; 3]> {
    let mut parts = raw.split(['-', '+']).next()?.split('.');
    let result = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];
    parts.next().is_none().then_some(result)
}

fn manifest_version(path: &Path) -> Option<[u64; 3]> {
    let file = made_platform::open_regular_file_nofollow(path, false).ok()?;
    let manifest: Value = serde_json::from_reader(file.take(16 * 1024)).ok()?;
    (manifest["name"] == "made-codex").then_some(())?;
    version(manifest["version"].as_str()?)
}

fn stage_marketplace(source: &Path, market: &Path) -> io::Result<()> {
    let exe = if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows
    {
        ".exe"
    } else {
        ""
    };
    let hook = format!("{HOOK_BINARY}{exe}");
    let mut helpers = Vec::new();
    let mut skills = Vec::new();
    for (skill, agent, binary) in [
        (SKILL, SKILL_AGENT, SKILL_BINARY),
        (DESKTOP_SKILL, DESKTOP_SKILL_AGENT, DESKTOP_SKILL_BINARY),
    ] {
        if source.join(PLUGIN).join(skill).is_file() {
            let helper = format!("{PLUGIN}/{binary}{exe}");
            skills.extend([
                helper.clone(),
                format!("{PLUGIN}/{agent}"),
                format!("{PLUGIN}/{skill}"),
            ]);
            helpers.push(helper);
        }
    }
    // Publish the manifest last so Codex does not pick up a new version until
    // the hook and its configuration are in place.
    for relative in skills.iter().map(String::as_str).chain([
        hook.as_str(),
        HOOKS_FILE,
        PLUGIN_MANIFEST,
        MARKETPLACE_FILE,
    ]) {
        let target = market.join(relative);
        let temporary = target.with_extension("made-stage");
        let mut input = made_platform::open_regular_file_nofollow(&source.join(relative), false)?;
        drop(made_platform::open_private_log(&temporary).map_err(io::Error::other)?);
        // Windows locks and empties no file that is open for appending only.
        let mut file = made_platform::open_regular_file_nofollow(&temporary, true)?;
        file.try_lock().map_err(io::Error::other)?;
        file.set_len(0)?;
        io::copy(&mut input, &mut file)?;
        file.sync_all()?;
        if relative == hook || helpers.iter().any(|helper| relative == helper) {
            made_platform::set_private_executable(&file)?;
        }
        drop(file);
        fs::rename(temporary, target)?;
    }
    Ok(())
}

/// Run an official Codex CLI command off the UI thread with a bounded reply.
/// For app-server requests, collect the requested JSON-RPC response and stop
/// the server as soon as it arrives.
fn run_command(program: &Path, args: &[&str], rpc: Option<&str>) -> Option<Vec<u8>> {
    let mut command = Command::new(program);
    command
        .args(args)
        .env_remove(SPOOL_ENV)
        .stdin(if rpc.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    made_platform::hide_console_window(&mut command);
    let mut child = command.spawn().ok()?;
    let result = read_command(&mut child, rpc);
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn read_command(child: &mut Child, rpc: Option<&str>) -> Option<Vec<u8>> {
    let is_rpc = rpc.is_some();
    if let Some(input) = rpc {
        child.stdin.as_mut()?.write_all(input.as_bytes()).ok()?;
    }
    let stdout = child.stdout.take()?;
    let (send, receive) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout.take(MAX_REPLY + 1));
        let mut output = Vec::new();
        if is_rpc {
            while reader.read_until(b'\n', &mut output).unwrap_or(0) != 0 {
                if serde_json::from_slice::<Value>(&output)
                    .is_ok_and(|response| response["id"] == 2)
                {
                    let _ = send.send(output);
                    return;
                }
                output.clear();
            }
        } else if reader.read_to_end(&mut output).is_ok() && output.len() as u64 <= MAX_REPLY {
            let _ = send.send(output);
        }
    });
    let start = Instant::now();
    let output = receive.recv_timeout(COMMAND_TIMEOUT).ok()?;
    if is_rpc {
        return Some(output);
    }
    while start.elapsed() < COMMAND_TIMEOUT {
        if let Some(status) = child.try_wait().ok()? {
            return status.success().then_some(output);
        }
        thread::sleep(Duration::from_millis(10));
    }
    None
}

fn lookup_title(program: &Path, id: &str) -> Option<String> {
    let initialize = json!({"id": 1, "method": "initialize",
        "params": {"clientInfo": {"name": "made", "version": env!("CARGO_PKG_VERSION")}}});
    let initialized = json!({"method": "initialized"});
    let request = json!({"id": 2, "method": "thread/read",
        "params": {"threadId": id, "includeTurns": false}});
    let rpc = format!("{initialize}\n{initialized}\n{request}\n");
    let output = run_command(program, &["app-server", "--stdio"], Some(&rpc))?;
    let response: Value = serde_json::from_slice(&output).ok()?;
    let title = response["result"]["thread"]["name"].as_str()?;
    let title = sanitize_display(title, 120);
    (!title.trim().is_empty()).then_some(title)
}

/// A spool belongs to one terminal lifetime. Dropping it invalidates the
/// path supplied in that terminal's environment even on a shell replacement.
pub struct Spool {
    path: PathBuf,
    owner: Option<File>,
}

impl Spool {
    pub fn new(parent: &Path) -> io::Result<Self> {
        if !parent.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "relative spool parent",
            ));
        }
        let tag = getrandom::u64().map_err(io::Error::other)?;
        let directory = parent.join(format!("codex-{tag:016x}"));
        let mut spool = Self {
            path: directory.join("status.jsonl"),
            owner: None,
        };
        // Keep a handle in the unique per-terminal directory so Drop can
        // release it before removing the files on Windows.
        let owner = made_platform::open_private_log(directory.join("owner.lock"))
            .map_err(io::Error::other)?;
        made_platform::try_lock_file(&owner)?;
        spool.owner = Some(owner);
        made_platform::open_private_log(&spool.path).map_err(io::Error::other)?;
        Ok(spool)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Spool {
    fn drop(&mut self) {
        self.owner.take();
        if let Some(directory) = self.path.parent() {
            let _ = fs::remove_file(&self.path);
            let _ = fs::remove_file(directory.join("owner.lock"));
            let _ = fs::remove_dir(directory);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub cwd: PathBuf,
    pub title: Option<String>,
    pub working: bool,
    pub hooks_observed: bool,
}

struct Owned {
    id: String,
    pid: u32,
    view: Session,
}

pub struct Tracker {
    spool: Spool,
    program: Option<PathBuf>,
    direct: bool,
    root: Option<u32>,
    offset: u64,
    owned: Option<Owned>,
    displayed: Option<(String, u32)>,
    identified_session: bool,
    wake: Option<Wake>,
    watch: Option<FileWatch>,
    title_requested: bool,
    title_result: Option<mpsc::Receiver<(String, Option<String>)>>,
    last_liveness: Option<Instant>,
    spool_retry: bool,
}

impl Tracker {
    pub fn set_direct(&mut self, direct: bool) {
        self.direct = direct;
    }
    pub fn new(spool: Spool, program: Option<PathBuf>) -> Self {
        Self {
            spool,
            program,
            direct: false,
            root: None,
            offset: 0,
            owned: None,
            displayed: None,
            identified_session: false,
            wake: None,
            watch: None,
            title_requested: false,
            title_result: None,
            last_liveness: None,
            spool_retry: false,
        }
    }

    pub fn spool_path(&self) -> &Path {
        self.spool.path()
    }

    pub fn set_root(&mut self, root: Option<u32>) {
        if self.root != root {
            self.root = root;
            self.identified_session = false;
            self.owned = None;
            self.displayed = None;
        }
    }

    pub fn set_wake(&mut self, wake: Wake) {
        self.watch = FileWatch::start(self.spool.path(), Arc::clone(&wake));
        self.wake = Some(wake);
    }

    pub fn next_wake(&self, now: Instant) -> Option<Instant> {
        self.root?;
        if self.owned.is_some() || self.displayed.is_some() || self.spool_retry {
            Some(now + POLL_INTERVAL)
        } else if self.watch.as_ref().is_some_and(FileWatch::is_live) {
            None
        } else {
            Some(now + IDLE_POLL_INTERVAL)
        }
    }

    /// The identifier of the session [`Self::session`] describes.
    pub fn session_id(&self) -> Option<&str> {
        self.owned.as_ref().map(|owned| owned.id.as_str())
    }

    /// The terminal's displayed thread, or the one owned through hooks.
    pub fn displayed_session_id(&self) -> Option<&str> {
        self.displayed
            .as_ref()
            .map(|(id, _)| id.as_str())
            .or_else(|| self.session_id())
    }

    /// Whether the current terminal has identified a thread, even if it has
    /// since closed that thread.
    pub fn has_identified_session(&self) -> bool {
        self.identified_session
    }

    pub fn session(&self) -> Option<&Session> {
        self.owned.as_ref().map(|owned| &owned.view)
    }

    pub fn poll(&mut self, now: Instant) -> bool {
        let before = self.session().cloned();
        let Some(root) = self.root else { return false };
        let spool_changed = self
            .watch
            .as_ref()
            .is_none_or(|watch| watch.take_changed() || !watch.is_live());
        let records = if spool_changed || self.spool_retry {
            self.read_spool()
        } else {
            Vec::new()
        };
        let liveness_due = self
            .last_liveness
            .is_none_or(|last| now.saturating_duration_since(last) >= POLL_INTERVAL);
        if !records.is_empty()
            || (liveness_due && (self.owned.is_some() || self.displayed.is_some()))
        {
            let parents = made_platform::process_parent_map();
            self.last_liveness = Some(now);
            if self
                .owned
                .as_ref()
                .is_some_and(|owned| !reaches_root(owned.pid, root, &parents))
            {
                self.owned = None;
            }
            if self
                .displayed
                .as_ref()
                .is_some_and(|(_, pid)| !reaches_root(*pid, root, &parents))
            {
                self.displayed = None;
            }
            for record in records {
                self.apply(record, root, &parents);
            }
        }
        self.update_title();
        before.as_ref() != self.session()
    }

    /// Native terminal reports name the thread being displayed, while hooks
    /// name the thread doing work. Displayed identity wins during a switch.
    pub fn observe_resume(&mut self, reports: impl IntoIterator<Item = ResumeReport>) {
        let Some(root) = self.root else { return };
        let mut reports = reports.into_iter().peekable();
        if reports.peek().is_none() {
            return;
        }
        let parents = made_platform::process_parent_map();
        for report in reports {
            self.apply_resume(report, root, &parents);
        }
    }

    fn apply_resume(&mut self, report: ResumeReport, root: u32, parents: &HashMap<u32, u32>) {
        match report {
            ResumeReport::Set {
                pid,
                session_id,
                cwd,
            } if reaches_root(pid, root, parents) => {
                if self
                    .owned
                    .as_ref()
                    .is_some_and(|owned| owned.id != session_id)
                {
                    self.owned = None;
                    self.title_requested = false;
                }
                if let Some(cwd) = cwd {
                    if let Some(owned) = &mut self.owned {
                        owned.pid = pid;
                        owned.view.cwd = cwd;
                    } else {
                        self.title_requested = false;
                        self.owned = Some(Owned {
                            id: session_id.clone(),
                            pid,
                            view: Session {
                                cwd,
                                title: None,
                                hooks_observed: false,
                                working: false,
                            },
                        });
                    }
                }
                self.identified_session = true;
                self.displayed = Some((session_id, pid));
            }
            ResumeReport::Clear { pid }
                if self
                    .displayed
                    .as_ref()
                    .is_some_and(|(_, owner)| *owner == pid) =>
            {
                self.displayed = None;
                self.owned = None;
            }
            _ => {}
        }
    }

    fn apply(&mut self, record: Record, root: u32, parents: &HashMap<u32, u32>) {
        let Some(pid) = ownership_pid(self.direct, root, &record.pids, parents) else {
            return;
        };
        self.identified_session = true;
        // A completed turn may have assigned a title to a new chat.
        if record.state == State::Idle
            && self
                .owned
                .as_ref()
                .is_some_and(|owned| owned.id == record.session_id && owned.view.working)
        {
            self.title_requested = false;
        }
        if let Some((id, _)) = &self.displayed {
            if *id == record.session_id {
                if let Some(owned) = &mut self.owned {
                    owned.view.hooks_observed = true;
                    owned.view.working = record.state == State::Working;
                } else if record.state != State::Ended {
                    self.owned = Some(Owned {
                        id: record.session_id,
                        pid,
                        view: Session {
                            cwd: record.cwd,
                            title: None,
                            hooks_observed: true,
                            working: record.state == State::Working,
                        },
                    });
                }
            }
            return;
        }
        let same = self
            .owned
            .as_ref()
            .is_some_and(|owned| owned.id == record.session_id);
        if record.state == State::Ended {
            if same {
                self.owned = None;
            }
            return;
        }
        let title = if same {
            self.owned
                .as_mut()
                .and_then(|owned| owned.view.title.take())
        } else {
            self.title_requested = false;
            None
        };
        self.owned = Some(Owned {
            id: record.session_id,
            pid,
            view: Session {
                cwd: record.cwd,
                title,
                hooks_observed: true,
                working: record.state == State::Working,
            },
        });
    }

    fn read_spool(&mut self) -> Vec<Record> {
        let Ok(mut file) = made_platform::open_regular_file_nofollow(self.spool.path(), false)
        else {
            return Vec::new();
        };
        self.spool_retry = file.try_lock().is_err();
        if self.spool_retry {
            return Vec::new();
        }
        let Some(len) = file.metadata().ok().map(|metadata| metadata.len()) else {
            return Vec::new();
        };
        if len < self.offset {
            self.offset = 0;
        }
        if len == self.offset || file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let mut data = Vec::new();
        if (&mut file)
            .take(MAX_SPOOL + 1)
            .read_to_end(&mut data)
            .is_err()
        {
            return Vec::new();
        }
        let complete = data
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |end| end + 1);
        self.offset += complete as u64;
        if len.saturating_add(MAX_RECORD as u64) > MAX_SPOOL
            && made_platform::open_regular_file_nofollow(self.spool.path(), true)
                .and_then(|writer| writer.set_len(0))
                .is_ok()
        {
            self.offset = 0;
        }
        data[..complete]
            .split_inclusive(|byte| *byte == b'\n')
            .filter_map(parse_record)
            .collect()
    }

    fn update_title(&mut self) {
        if let Some(receiver) = &self.title_result {
            match receiver.try_recv() {
                Ok((id, title)) => {
                    if let Some(owned) = self.owned.as_mut().filter(|owned| owned.id == id) {
                        if let Some(title) = title {
                            owned.view.title = Some(title);
                        }
                    }
                    self.title_result = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.title_result = None,
                Err(mpsc::TryRecvError::Empty) => return,
            }
        }
        let (Some(program), Some(owned)) = (self.program.clone(), self.owned.as_ref()) else {
            return;
        };
        if self.title_requested {
            return;
        }
        self.title_requested = true;
        let id = owned.id.clone();
        let wake = self.wake.clone();
        let (send, receive) = mpsc::sync_channel(1);
        self.title_result = Some(receive);
        thread::spawn(move || {
            let title = lookup_title(&program, &id);
            let _ = send.send((id, title));
            if let Some(wake) = wake {
                wake();
            }
        });
    }
}

fn reaches_root(mut pid: u32, root: u32, parents: &HashMap<u32, u32>) -> bool {
    for _ in 0..=made_codex_hook::MAX_PIDS {
        let Some(parent) = parents.get(&pid) else {
            break;
        };
        if pid == root {
            return true;
        }
        pid = *parent;
    }
    false
}

fn ownership_pid(
    direct: bool,
    root: u32,
    ancestry: &[u32],
    parents: &HashMap<u32, u32>,
) -> Option<u32> {
    let root_index = ancestry.iter().position(|pid| *pid == root)?;
    let pid = if direct || root_index == 0 {
        root
    } else {
        ancestry[root_index - 1]
    };
    reaches_root(pid, root, parents).then_some(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn refreshes_disabled_marketplace_without_enabling_or_guessing() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        let source = data.join("source");
        for file in [PLUGIN_MANIFEST, HOOK_BINARY, HOOKS_FILE, MARKETPLACE_FILE] {
            let path = source.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"{}").unwrap();
        }
        let cli = data.join("fake-codex");
        let staged = data.join("codex/marketplace").join(PLUGIN_MANIFEST);
        for (release, result, expected) in [
            (
                1,
                r#"echo '{"installed":[{"pluginId":"made-codex@made-local","enabled":false}]}'"#,
                CodexSetup::Disabled,
            ),
            (2, "exit 1", CodexSetup::Unavailable),
        ] {
            let manifest =
                serde_json::json!({"name":"made-codex","version":format!("{release}.0.0")});
            fs::write(source.join(PLUGIN_MANIFEST), manifest.to_string()).unwrap();
            fs::write(
                &cli,
                format!(
                    r#"#!/bin/sh
case "$2" in
list) {result} ;;
marketplace) exit 0 ;;
add) touch "$0.added" ;;
esac
"#
                ),
            )
            .unwrap();
            fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(install(&cli, &source, data), expected);
            assert_eq!(manifest_version(&staged), Some([release, 0, 0]));
            assert!(!cli.with_extension("added").exists());
        }
    }

    #[test]
    fn a_marketplace_copy_gets_the_skills_that_its_package_has() {
        let temp = tempfile::tempdir().unwrap();
        let (source, market) = (temp.path().join("source"), temp.path().join("market"));
        let exe = std::env::consts::EXE_SUFFIX;
        let write = |file: &str| {
            let path = source.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file).unwrap();
        };
        write(&format!("{HOOK_BINARY}{exe}"));
        for file in [PLUGIN_MANIFEST, HOOKS_FILE, MARKETPLACE_FILE] {
            write(file);
        }
        // A package without a skill gets none.
        stage_marketplace(&source, &market).unwrap();
        assert!(!market.join(PLUGIN).join("skills").exists());
        let files = |skill: &str, helper: &str| {
            [
                format!("{PLUGIN}/{skill}"),
                format!("{PLUGIN}/{}", skill.replace("SKILL.md", "bin/agent")),
                format!("{PLUGIN}/{helper}{exe}"),
            ]
        };
        let browser = files(SKILL, SKILL_BINARY);
        let desktop = files(DESKTOP_SKILL, DESKTOP_SKILL_BINARY);
        let staged = |files: &[String; 3]| {
            for file in files {
                assert_eq!(&fs::read_to_string(market.join(file)).unwrap(), file);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(market.join(&files[2])).unwrap().permissions();
                assert_eq!(mode.mode() & 0o777, 0o700);
            }
        };
        // An SSH server's has only the browser's.
        browser.iter().for_each(|file| write(file));
        stage_marketplace(&source, &market).unwrap();
        staged(&browser);
        assert!(!market.join(PLUGIN).join(DESKTOP_SKILL).exists());
        desktop.iter().for_each(|file| write(file));
        stage_marketplace(&source, &market).unwrap();
        staged(&browser);
        staged(&desktop);
    }

    /// Run with `CODEX_HOME` set to an empty folder, and `MADE_TEST_PACKAGES`
    /// to the `plugins` folder that `scripts/stage-browser.sh` made.
    #[test]
    #[ignore = "needs codex, a throwaway CODEX_HOME and staged packages"]
    fn live_an_equal_version_without_the_skill_is_installed_again() {
        let home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0, "an empty folder");
        let source = PathBuf::from(std::env::var_os("MADE_TEST_PACKAGES").unwrap());
        let source = source.join("codex-made");
        let codex = detect_codex(&Environment::current()).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let bare = temp.path().join("bare");
        for file in [HOOK_BINARY, HOOKS_FILE, PLUGIN_MANIFEST, MARKETPLACE_FILE] {
            fs::create_dir_all(bare.join(file).parent().unwrap()).unwrap();
            fs::copy(source.join(file), bare.join(file)).unwrap();
        }
        let has_skill = || {
            let copies = home.join("plugins/cache/made-local/made-codex");
            let mut copies = fs::read_dir(copies).unwrap().flatten();
            copies.any(|copy| copy.path().join(SKILL).is_file())
        };
        assert_eq!(install(&codex, &bare, temp.path()), CodexSetup::Available);
        assert!(!has_skill());
        for _ in 0..2 {
            assert_eq!(install(&codex, &source, temp.path()), CodexSetup::Available);
            assert!(has_skill());
        }
    }

    #[test]
    fn reads_complete_spool_records_only_once() {
        let temp = tempfile::tempdir().unwrap();
        let mut tracker = Tracker::new(Spool::new(temp.path()).unwrap(), None);
        let record = Record {
            session_id: "test".into(),
            cwd: temp.path().to_owned(),
            state: State::Working,
            pids: vec![42],
        };
        let line = serde_json::to_string(&record).unwrap();
        fs::write(tracker.spool_path(), &line).unwrap();
        assert!(tracker.read_spool().is_empty());
        fs::write(tracker.spool_path(), format!("{line}\n")).unwrap();
        assert_eq!(tracker.read_spool(), vec![record]);
        assert!(tracker.read_spool().is_empty());
    }

    #[test]
    fn verifies_ownership_after_hook_parent_exits() {
        let parents = HashMap::from([(10, 1), (11, 10), (20, 1)]);
        assert_eq!(
            ownership_pid(false, 10, &[13, 12, 11, 10], &parents),
            Some(11)
        );
        assert_eq!(ownership_pid(false, 20, &[13, 12, 11, 10], &parents), None);
        assert_eq!(ownership_pid(true, 10, &[13, 20, 10], &parents), Some(10));
        assert_eq!(ownership_pid(false, 10, &[13, 20, 10], &parents), None);
        assert!(!reaches_root(11, 10, &HashMap::from([(10, 1)])));
    }

    #[test]
    fn displayed_session_switches_roots_without_a_hook_turn() {
        let temp = tempfile::tempdir().unwrap();
        let mut tracker = Tracker::new(Spool::new(temp.path()).unwrap(), None);
        let parents = HashMap::from([(10, 1), (11, 10), (20, 1)]);
        let first = temp.path().join("first");
        assert!(!tracker.has_identified_session());
        let second = temp.path().join("second");
        for (id, cwd) in [("first", &first), ("second", &second), ("first", &first)] {
            tracker.apply_resume(
                ResumeReport::Set {
                    pid: 11,
                    session_id: id.into(),
                    cwd: Some(cwd.clone()),
                },
                10,
                &parents,
            );
            assert_eq!(&tracker.session().unwrap().cwd, cwd);
            assert_eq!(tracker.displayed_session_id(), Some(id));
            assert!(!tracker.session().unwrap().hooks_observed);
        }
        tracker.apply_resume(ResumeReport::Clear { pid: 20 }, 10, &parents);
        assert_eq!(tracker.session().unwrap().cwd, first);
        tracker.apply_resume(ResumeReport::Clear { pid: 11 }, 10, &parents);
        assert!(tracker.session().is_none());
        assert_eq!(tracker.displayed_session_id(), None);
        assert!(tracker.has_identified_session());
    }

    #[test]
    fn lifecycle_records_apply_only_to_an_owned_session() {
        let temp = tempfile::tempdir().unwrap();
        let mut tracker = Tracker::new(Spool::new(temp.path()).unwrap(), None);
        let parents = HashMap::from([(10, 1), (11, 10), (20, 1)]);
        let line = |id: &str, state, pids| Record {
            session_id: id.into(),
            cwd: temp.path().to_path_buf(),
            state,
            pids,
        };
        tracker.apply(line("own", State::Working, vec![13, 11, 10]), 10, &parents);
        tracker.apply(line("foreign", State::Idle, vec![20]), 10, &parents);
        assert!(tracker.session().unwrap().working);
        assert!(tracker.session().unwrap().hooks_observed);
        tracker.apply(line("own", State::Ended, vec![13, 11, 10]), 10, &parents);
        assert!(tracker.session().is_none());
    }
}
