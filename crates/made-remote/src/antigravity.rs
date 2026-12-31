//! Bounded companion-side Antigravity (`agy`) detection, automatic
//! idempotent plugin install, and metadata-only event-log tracking (SSH-14).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use made_explorer::Wake;
use made_platform::Environment;
use serde::Deserialize;

use crate::grok::{self, has_browser_skill, InstallOutcome, InstallReport};
use crate::kept::Standing;
use crate::protocol::{
    AntigravityActivity, AntigravitySessionInfo, AntigravitySessionSnapshot, Operation, RemotePath,
};

/// The 4 staged `plugins/antigravity-made` artifacts in the 18-artifact set.
pub const ANTIGRAVITY_ARTIFACTS: &[&str] = &[
    "plugins/antigravity-made/plugin.json",
    "plugins/antigravity-made/README.md",
    "plugins/antigravity-made/hooks.json",
    "plugins/antigravity-made/bin/made-antigravity-status",
];

const PLUGIN_NAME: &str = "antigravity-made";
const MAX_LINE_BYTES: usize = 4 * 1024;
const MAX_READ_BYTES: u64 = 256 * 1024;
const MANIFEST_MAX_BYTES: u64 = 64 * 1024;
const ANCESTRY_MAX_HOPS: usize = 32;
const POLL_INTERVAL: Duration = Duration::from_millis(50);
pub const INSTALL_BUDGET: Duration = Duration::from_secs(120);

/// Single resolver for remote `agy`: sanitized `PATH` lookup first, then
/// `$HOME/.local/bin/agy` (non-interactive SSH omits user rc files).
pub fn detect_antigravity(environment: &Environment) -> Option<PathBuf> {
    if let Some(found) = grok::detect_on_path(environment, "agy") {
        return Some(found);
    }
    let home = environment.get("HOME")?;
    let home = Path::new(&home);
    if !home.is_absolute() {
        return None;
    }
    made_platform::find_executable_on_path(
        std::ffi::OsStr::new("agy"),
        home.join(".local/bin").as_os_str(),
    )
}

/// Inputs for `--install-antigravity-plugin`.
pub struct InstallInputs {
    pub agy: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub staged: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub budget: Duration,
}

fn installed_plugin_dir(home: &Path) -> PathBuf {
    let mut path = home.to_path_buf();
    path.push(".gemini");
    path.push("config");
    path.push("plugins");
    path.push(PLUGIN_NAME);
    path
}

fn manifest_version(path: &Path) -> Option<Vec<u64>> {
    let mut file = File::open(path).ok()?;
    let mut raw = String::new();
    file.by_ref()
        .take(MANIFEST_MAX_BYTES)
        .read_to_string(&mut raw)
        .ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&raw).ok()?;
    if parsed.get("name")?.as_str()? != PLUGIN_NAME {
        return None;
    }
    let core = parsed.get("version")?.as_str()?.split(['-', '+']).next()?;
    if core.is_empty() {
        return None;
    }
    core.split('.')
        .map(|part| part.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()
}

fn cmp_dotted(left: &[u64], right: &[u64]) -> Ordering {
    let len = left.len().max(right.len());
    for idx in 0..len {
        let a = left.get(idx).copied().unwrap_or(0);
        let b = right.get(idx).copied().unwrap_or(0);
        match a.cmp(&b) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    Ordering::Equal
}

fn failed(reason: &'static str) -> InstallReport {
    InstallReport {
        outcome: InstallOutcome::Failed,
        reason: Some(reason),
        new_sessions_only: true,
    }
}

/// Idempotent automatic installer invoked by `--install-antigravity-plugin`.
pub fn install_antigravity_plugin(inputs: InstallInputs) -> InstallReport {
    let Some(agy) = inputs.agy else {
        return failed("install-failed");
    };
    let Some(home) = inputs.home else {
        return failed("install-failed");
    };
    let Some(staged) = inputs.staged else {
        return failed("install-failed");
    };
    let Some(shipped_version) = manifest_version(&staged.join("plugin.json")) else {
        return failed("install-failed");
    };
    let Some(data_dir) = inputs.data_dir else {
        return failed("install-failed");
    };
    let start = Instant::now();
    let lock_dir = data_dir.join("remote/antigravity");
    if fs::create_dir_all(&lock_dir).is_err() {
        return failed("install-failed");
    }
    let lock_path = lock_dir.join("install.lock");
    let Ok(lock_file) = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
    else {
        return failed("install-failed");
    };
    loop {
        match lock_file.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < inputs.budget => {
                thread::sleep(POLL_INTERVAL);
            }
            Err(_) => return failed("lock-timeout"),
        }
    }
    let copy = installed_plugin_dir(&home);
    if let Some(installed) = manifest_version(&copy.join("plugin.json")) {
        // An equal copy without the browser skill of the shipped one is older.
        let current = match cmp_dotted(&installed, &shipped_version) {
            Ordering::Less => false,
            Ordering::Equal => !has_browser_skill(&staged) || has_browser_skill(&copy),
            Ordering::Greater => true,
        };
        if current {
            return InstallReport {
                outcome: InstallOutcome::Skipped,
                reason: None,
                new_sessions_only: true,
            };
        }
    }
    let Ok(canonical) = fs::canonicalize(&staged) else {
        return failed("install-failed");
    };
    let Ok(mut child) = Command::new(&agy)
        .args(["plugin", "install"])
        .arg(&canonical)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return failed("install-failed");
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                return InstallReport {
                    outcome: InstallOutcome::Installed,
                    reason: None,
                    new_sessions_only: true,
                };
            }
            Ok(Some(_)) => return failed("install-failed"),
            Ok(None) if start.elapsed() < inputs.budget => thread::sleep(POLL_INTERVAL),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return failed("timeout");
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct HookRecord {
    conversation_id: String,
    #[serde(default)]
    root_conversation_id: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    pids: Vec<u32>,
}

struct TrackedSession {
    conversation_id: String,
    pid: u32,
    cwd: Option<RemotePath>,
    activity: AntigravityActivity,
    recency: u64,
    nested: bool,
}

/// Server-side reader over `<data_dir>/antigravity/status.jsonl` scoped to
/// one supervised tab's root pid.
pub struct AntigravityTracker {
    root_pid: u32,
    log_path: Option<PathBuf>,
    hooks_available: bool,
    offset: u64,
    inode: Option<u64>,
    initialized: bool,
    partial: Vec<u8>,
    sessions: HashMap<String, TrackedSession>,
    revision: u64,
    seq: u64,
    dirty: bool,
    last_liveness: Instant,
    wake: Option<Wake>,
}

impl AntigravityTracker {
    pub fn new(root_pid: u32, log_path: Option<PathBuf>, hooks_available: bool) -> Self {
        Self {
            root_pid,
            log_path,
            hooks_available,
            offset: 0,
            inode: None,
            initialized: false,
            partial: Vec::new(),
            sessions: HashMap::new(),
            revision: 1,
            seq: 0,
            dirty: false,
            last_liveness: Instant::now(),
            wake: None,
        }
    }

    pub fn set_wake(&mut self, wake: Wake) {
        self.wake = Some(wake);
    }

    /// Another program runs in the terminal, or none. Sessions of the old one
    /// are not the new one's.
    pub fn rebind(&mut self, root_pid: Option<u32>) {
        self.root_pid = root_pid.unwrap_or(0);
        if !self.sessions.is_empty() {
            self.sessions.clear();
            self.bump();
        }
    }

    pub fn reset_attachment(&mut self) {
        self.dirty = false;
    }

    pub fn state(&self) -> Operation {
        Operation::AntigravitySnapshot {
            snapshot: self.snapshot(),
        }
    }

    pub fn snapshot(&self) -> AntigravitySessionSnapshot {
        let mut sessions: Vec<AntigravitySessionInfo> = self
            .sessions
            .values()
            .map(|s| AntigravitySessionInfo {
                session_id: s.conversation_id.clone(),
                pid: s.pid,
                cwd: s.cwd.clone(),
                activity: s.activity,
                recency: s.recency,
                nested: s.nested,
            })
            .collect();
        sessions.sort_by_key(|s| s.recency);
        AntigravitySessionSnapshot {
            revision: self.revision.max(1),
            hooks_available: self.hooks_available,
            sessions,
        }
    }

    /// The session that was heard last in this tab, and what any does.
    pub fn standing(&self) -> Option<(Standing, String)> {
        let stands = |activity| self.sessions.values().any(|it| it.activity == activity);
        let sessions = self.sessions.values().filter(|session| !session.nested);
        let shown = sessions.max_by_key(|session| session.recency)?;
        let standing = if stands(AntigravityActivity::Attention) {
            Standing::Waits
        } else if stands(AntigravityActivity::Busy) {
            Standing::Works
        } else {
            Standing::Rests
        };
        Some((standing, shown.conversation_id.clone()))
    }

    pub fn tick(&mut self, now: Instant, deliver: bool) -> Vec<Operation> {
        if let Some(path) = self.log_path.clone() {
            let records = self.read_new(&path);
            if !records.is_empty() {
                self.ingest(records);
            }
        }
        if now.saturating_duration_since(self.last_liveness) >= Duration::from_secs(1) {
            self.last_liveness = now;
            let before = self.sessions.len();
            let parents = made_platform::process_parent_map();
            self.sessions
                .retain(|_, s| s.pid == 0 || parents.contains_key(&s.pid));
            if self.sessions.len() != before {
                self.bump();
            }
        }
        if deliver && self.dirty {
            self.dirty = false;
            vec![Operation::AntigravityEvent {
                snapshot: self.snapshot(),
            }]
        } else {
            Vec::new()
        }
    }

    fn bump(&mut self) {
        self.revision = self.revision.saturating_add(1);
        self.dirty = true;
        if let Some(wake) = &self.wake {
            wake();
        }
    }

    fn read_new(&mut self, path: &Path) -> Vec<HookRecord> {
        if !self.initialized {
            self.initialized = true;
            if let Ok(meta) = fs::symlink_metadata(path) {
                if meta.is_file() {
                    self.offset = meta.len();
                    self.inode = made_platform::file_inode(&meta);
                }
            }
            return Vec::new();
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            return Vec::new();
        };
        if !meta.is_file() {
            return Vec::new();
        }
        let ino = made_platform::file_inode(&meta);
        let rotated = match (self.inode, ino) {
            (Some(prev), Some(curr)) => prev != curr || meta.len() < self.offset,
            _ => meta.len() < self.offset,
        };
        self.inode = ino;
        if rotated {
            self.offset = 0;
            self.partial.clear();
        }
        if meta.len() == self.offset {
            return Vec::new();
        }
        let Ok(mut file) = File::open(path) else {
            return Vec::new();
        };
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let to_read = (meta.len() - self.offset).min(MAX_READ_BYTES);
        let mut buf = Vec::with_capacity(to_read as usize);
        if file.take(to_read).read_to_end(&mut buf).is_err() {
            return Vec::new();
        }
        self.offset += buf.len() as u64;
        self.partial.extend_from_slice(&buf);
        let mut out = Vec::new();
        while let Some(pos) = self.partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=pos).collect();
            if line.len() > MAX_LINE_BYTES {
                continue;
            }
            if let Ok(record) = serde_json::from_slice::<HookRecord>(&line) {
                if !record.conversation_id.is_empty() && record.conversation_id.len() <= 128 {
                    out.push(record);
                }
            }
        }
        if self.partial.len() > MAX_LINE_BYTES {
            self.partial.clear();
        }
        out
    }

    fn ingest(&mut self, records: Vec<HookRecord>) {
        if self.root_pid == 0 {
            return;
        }
        let parents = made_platform::process_parent_map();
        let mut changed = false;
        for record in records {
            let Some(anchor) = owned_anchor(&record.pids, self.root_pid, &parents) else {
                continue;
            };
            self.seq = self.seq.saturating_add(1);
            let nested = !record.root_conversation_id.is_empty()
                && record.root_conversation_id != record.conversation_id;
            let cwd = RemotePath::new(record.cwd.as_str()).ok();
            let activity = match record.status.as_str() {
                "working" => AntigravityActivity::Busy,
                "attention" | "blocked" | "error" => AntigravityActivity::Attention,
                _ => AntigravityActivity::Idle,
            };
            if let Some(existing) = self.sessions.get_mut(&record.conversation_id) {
                existing.pid = anchor;
                if cwd.is_some() {
                    existing.cwd = cwd;
                }
                existing.activity = activity;
                existing.recency = self.seq;
                existing.nested = nested;
            } else {
                if self.sessions.len() >= made_bridge::state::MAX_SESSIONS {
                    continue;
                }
                self.sessions.insert(
                    record.conversation_id.clone(),
                    TrackedSession {
                        conversation_id: record.conversation_id,
                        pid: anchor,
                        cwd,
                        activity,
                        recency: self.seq,
                        nested,
                    },
                );
            }
            changed = true;
        }
        if changed {
            self.bump();
        }
    }
}

fn owned_anchor(pids: &[u32], root_pid: u32, parents: &HashMap<u32, u32>) -> Option<u32> {
    let mut seen = HashSet::new();
    for &pid in pids.iter().take(ANCESTRY_MAX_HOPS) {
        if pid == 0 || !seen.insert(pid) {
            continue;
        }
        if pid == root_pid || descends_from(pid, root_pid, parents) {
            return Some(pid);
        }
    }
    None
}

fn descends_from(mut pid: u32, root_pid: u32, parents: &HashMap<u32, u32>) -> bool {
    for _ in 0..ANCESTRY_MAX_HOPS {
        let Some(&parent) = parents.get(&pid) else {
            return false;
        };
        if parent == root_pid {
            return true;
        }
        if parent <= 1 || parent == pid {
            return false;
        }
        pid = parent;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn detect_antigravity_checks_path_then_local_bin() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let bin = home.join(".local").join("bin");
        fs::create_dir_all(&bin).unwrap();
        let agy = bin.join("agy");
        fs::write(&agy, "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&agy, fs::Permissions::from_mode(0o755)).unwrap();
        let env =
            Environment::from_pairs([("HOME", home.to_str().unwrap()), ("PATH", "/nonexistent")]);
        assert_eq!(detect_antigravity(&env), Some(agy));
    }

    #[test]
    fn manifest_version_and_dotted_compare_work() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugin.json");
        fs::write(
            &path,
            r#"{"name":"antigravity-made","version":"0.4.10-dev"}"#,
        )
        .unwrap();
        assert_eq!(manifest_version(&path), Some(vec![0, 4, 10]));
        assert_eq!(cmp_dotted(&[0, 4, 10], &[0, 5, 0]), Ordering::Less);
        assert_eq!(cmp_dotted(&[0, 5, 0], &[0, 5, 0]), Ordering::Equal);
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_of_the_same_version_without_the_browser_skill_is_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (home, staged) = (dir.path().join("home"), dir.path().join("staged"));
        let installed = installed_plugin_dir(&home);
        let skill = "skills/made-browser";
        for package in [&staged, &installed] {
            fs::create_dir_all(package).unwrap();
            fs::write(
                package.join("plugin.json"),
                r#"{"name":"antigravity-made","version":"1.0.0"}"#,
            )
            .unwrap();
        }
        fs::create_dir_all(staged.join(skill)).unwrap();
        fs::write(staged.join(skill).join("SKILL.md"), "skill").unwrap();
        let agy = dir.path().join("agy");
        fs::write(
            &agy,
            format!("#!/bin/sh\ncp -R \"$3/.\" '{}/'\n", installed.display()),
        )
        .unwrap();
        fs::set_permissions(&agy, fs::Permissions::from_mode(0o755)).unwrap();
        let install = || {
            install_antigravity_plugin(InstallInputs {
                agy: Some(agy.clone()),
                home: Some(home.clone()),
                staged: Some(staged.clone()),
                data_dir: Some(dir.path().join("data")),
                budget: INSTALL_BUDGET,
            })
        };
        // The script just written can be held by a child of another test.
        let mut report = install();
        for _ in 0..50 {
            if report.outcome != InstallOutcome::Failed {
                break;
            }
            thread::sleep(Duration::from_millis(20));
            report = install();
        }
        assert_eq!(report.outcome, InstallOutcome::Installed);
        assert!(has_browser_skill(&installed));
        assert_eq!(install().outcome, InstallOutcome::Skipped);
    }

    #[test]
    fn ancestry_matches_direct_and_descendant_pids() {
        let mut parents = HashMap::new();
        parents.insert(200, 100);
        parents.insert(201, 200);
        parents.insert(999, 1);
        assert_eq!(owned_anchor(&[201, 200, 100], 100, &parents), Some(201));
        assert_eq!(owned_anchor(&[999], 100, &parents), None);
    }
}
