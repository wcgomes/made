//! Trial follow for a Grok Build session open in this terminal.
//!
//! `~/.grok/active_sessions.json` lists every session this TUI still has open.
//! Registering one removes its previous row and appends it, so the newest
//! `opened_at` among the rows for this terminal is the session just attached.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use made_explorer::{FsWatcher, RootGeneration};

use crate::integrations::shared::process_ancestry::{process_belongs_to, process_belongs_to_with};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenSession {
    pub pid: u32,
    pub session_id: String,
    pub cwd: String,
    pub opened_at: String,
}

/// One status line written by the grok-made hook.
pub(crate) struct HookEvent {
    pub session_id: String,
    pub cwd: String,
    pub event: String,
    pub status: String,
}

#[cfg(test)]
fn open_sessions_at(path: &Path, terminal_pid: u32) -> Vec<OpenSession> {
    open_sessions_matching(path, terminal_pid, made_platform::process_parent)
}

#[cfg(test)]
fn open_sessions_matching(
    path: &Path,
    terminal_pid: u32,
    parent_of: impl FnMut(u32) -> Option<u32>,
) -> Vec<OpenSession> {
    owned_by(
        read_open_sessions_at(path).unwrap_or_default(),
        terminal_pid,
        parent_of,
    )
}

/// The rows whose process belongs to the terminal `terminal_pid`, oldest
/// attachment first.
fn owned_by(
    rows: Vec<OpenSession>,
    terminal_pid: u32,
    mut parent_of: impl FnMut(u32) -> Option<u32>,
) -> Vec<OpenSession> {
    let mut matched: Vec<OpenSession> = rows
        .into_iter()
        .filter(|row| {
            row.pid == terminal_pid
                || process_belongs_to_with(row.pid, terminal_pid, &mut parent_of)
        })
        .filter(|row| !row.session_id.is_empty())
        .collect();
    matched.sort_by(|left, right| left.opened_at.cmp(&right.opened_at));
    matched
}

/// Whether `session_id` in the inventory belongs to this terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionOwnership {
    /// Its pid is the terminal or a descendant, including a shell-typed grok.
    Owned,
    /// The row is present under some other pid.
    Foreign,
    /// The inventory does not list the session yet.
    Unknown,
}

pub(crate) fn session_ownership(terminal_pid: u32, session_id: &str) -> SessionOwnership {
    let Some(path) = sessions_file() else {
        return SessionOwnership::Unknown;
    };
    session_ownership_at(&path, terminal_pid, session_id)
}

fn session_ownership_at(path: &Path, terminal_pid: u32, session_id: &str) -> SessionOwnership {
    let Some(rows) = read_open_sessions_at(path) else {
        return SessionOwnership::Unknown;
    };
    let Some(row) = rows.iter().find(|row| row.session_id == session_id) else {
        return SessionOwnership::Unknown;
    };
    if row.pid == terminal_pid || process_belongs_to(row.pid, terminal_pid) {
        SessionOwnership::Owned
    } else {
        SessionOwnership::Foreign
    }
}

/// Hook lines appended after `offset`. The returned offset is the new file end.
pub(crate) fn read_hook_events(offset: u64) -> (u64, Vec<HookEvent>) {
    let Some(path) = status_log() else {
        return (0, Vec::new());
    };
    read_hook_events_at(&path, offset)
}

fn read_hook_events_at(path: &Path, offset: u64) -> (u64, Vec<HookEvent>) {
    let Ok(file) = std::fs::File::open(path) else {
        // The plugin has not created the log yet. Do not arm the history skip,
        // or the first append after Made is already ticking would be ignored.
        return (0, Vec::new());
    };
    let Ok(meta) = file.metadata() else {
        return (offset, Vec::new());
    };
    let len = meta.len();
    // `u64::MAX` means this is the first time the file has been observed, and
    // it already existed. Skip history that was on disk before Made started.
    if offset == u64::MAX || len < offset {
        return (len, Vec::new());
    }
    use std::io::{Read, Seek, SeekFrom};
    let mut file = file;
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return (offset, Vec::new());
    }
    let mut text = String::new();
    if file.read_to_string(&mut text).is_err() {
        return (offset, Vec::new());
    }
    let events = text
        .lines()
        .filter_map(|line| {
            let session_id = json_string(line, "sessionId")?;
            if session_id.is_empty() {
                return None;
            }
            Some(HookEvent {
                session_id,
                cwd: json_string(line, "cwd").unwrap_or_default(),
                event: json_string(line, "event").unwrap_or_default(),
                status: json_string(line, "status").unwrap_or_else(|| "idle".to_owned()),
            })
        })
        .collect();
    (len, events)
}

fn status_log() -> Option<PathBuf> {
    Some(super::plugin::grok_home_dir()?.join("made-grok-status.jsonl"))
}

fn read_open_sessions_at(path: &Path) -> Option<Vec<OpenSession>> {
    let text = std::fs::read_to_string(path).ok()?;
    // The companion's inventory parser defines completeness, duplicate-key
    // rejection, and string-aware object bounds identically. A repeated field
    // or a truncated row has no single interpretation, so it never moves the
    // explorer.
    Some(
        made_remote::grok::parse_inventory(&text)
            .into_iter()
            .map(|record| OpenSession {
                pid: record.pid,
                session_id: record.session_id,
                cwd: record.cwd,
                opened_at: record.opened_at,
            })
            .collect(),
    )
}

fn json_string(object: &str, key: &str) -> Option<String> {
    let rest = after_key(object, key)?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => out.push(chars.next().unwrap_or('\\')),
            _ => out.push(ch),
        }
    }
    None
}

fn after_key<'a>(object: &'a str, key: &str) -> Option<&'a str> {
    let pattern = format!("\"{key}\"");
    let start = object.find(&pattern)? + pattern.len();
    let rest = object[start..].trim_start();
    rest.strip_prefix(':')
}

fn sessions_file() -> Option<PathBuf> {
    Some(super::plugin::grok_home_dir()?.join("active_sessions.json"))
}

/// How often the watcher thread looks at Grok's files while it waits for a
/// platform watch to start: starting one takes a few hundred ms on macOS and
/// seconds on a loaded machine, and a change in that time has no event.
const ATTACH_INTERVAL: Duration = Duration::from_millis(250);

/// How long the watcher thread waits before it tries again after the platform
/// refused a watch, looking at the files every time meanwhile.
const RETRY_INTERVAL: Duration = Duration::from_secs(1);

/// How often the inventory is read again while a tab has open sessions: the
/// processes of its rows can exit without any file changing.
const INVENTORY_INTERVAL: Duration = Duration::from_secs(1);

type Signature = (Option<u64>, Option<SystemTime>);

fn signature(path: &Path) -> Signature {
    std::fs::metadata(path).map_or((None, None), |meta| {
        (Some(meta.len()), meta.modified().ok())
    })
}

/// Grok's home when it exists. Its creation is looked for once a second,
/// never by watching an ancestor: a watch of `$HOME` reports every change of
/// every file in it.
fn watch_anchor() -> Option<PathBuf> {
    super::plugin::grok_home_dir().filter(|home| home.is_dir())
}

/// A platform watch of `anchor` (not its subdirectories) that nudges `nudge`
/// after each batch of events.
fn watch_directory(anchor: &Path, nudge: &mpsc::Sender<()>) -> Option<FsWatcher> {
    let mut watcher = FsWatcher::new_detached(anchor, RootGeneration::INITIAL).ok()?;
    let nudge = nudge.clone();
    watcher.set_wake(Arc::new(move || {
        let _ = nudge.send(());
    }));
    watcher.watch_path(anchor, false).ok()?;
    Some(watcher)
}

/// A watch started on a thread of its own, or why none was.
struct Attached {
    dir: PathBuf,
    watcher: Option<FsWatcher>,
}

/// What the watcher thread publishes for one tab.
#[derive(Default)]
struct Published {
    /// The tab's open sessions as of the last read.
    open: Vec<OpenSession>,
    /// A result the tab has not taken yet.
    fresh: bool,
    /// The terminal the result is for, and when it was read.
    computed: Option<(u32, Instant)>,
}

/// One tab's subscription to the app-wide watcher.
struct Subscriber {
    /// The tab's terminal process; 0 while it has none.
    terminal: AtomicU32,
    /// Grok's TUI runs in the tab, so its home is about to appear if it is
    /// not there yet.
    expecting: AtomicBool,
    published: Mutex<Published>,
    wake: Box<dyn Fn() + Send + Sync>,
}

/// The app-wide watcher: one thread, one platform watch and one read of the
/// inventory for every tab, however many there are.
struct Hub {
    subscribers: Vec<Weak<Subscriber>>,
    nudge: mpsc::Sender<()>,
}

/// The running watcher; `None` while no tab subscribes. The thread ends and
/// clears it when the last subscriber is gone.
static HUB: Mutex<Option<Hub>> = Mutex::new(None);

fn hub() -> std::sync::MutexGuard<'static, Option<Hub>> {
    HUB.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A tab's view of Grok's files. The shared watcher thread reads the
/// inventory and checks which rows belong to the tab's terminal, off the UI
/// thread: after a change of Grok's files, and about once a second while the
/// tab has open sessions. It wakes the window when the tab's rows change, and
/// when the hook log grows. Dropping the handle unsubscribes.
pub(crate) struct GrokFiles {
    subscriber: Arc<Subscriber>,
    nudge: mpsc::Sender<()>,
}

impl GrokFiles {
    /// Subscribe; `wake` runs after each change the tab should look at.
    pub(crate) fn subscribe(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let subscriber = Arc::new(Subscriber {
            terminal: AtomicU32::new(0),
            expecting: AtomicBool::new(false),
            published: Mutex::new(Published::default()),
            wake: Box::new(wake),
        });
        let mut slot = hub();
        let nudge = match slot.as_ref() {
            Some(running) => running.nudge.clone(),
            None => {
                let (nudge, nudges) = mpsc::channel::<()>();
                let worker_nudge = nudge.clone();
                let started = thread::Builder::new()
                    .name("made-grok-files".to_owned())
                    .spawn(move || run_watcher(&nudges, &worker_nudge));
                if started.is_ok() {
                    *slot = Some(Hub {
                        subscribers: Vec::new(),
                        nudge: nudge.clone(),
                    });
                }
                nudge
            }
        };
        if let Some(running) = slot.as_mut() {
            running.subscribers.push(Arc::downgrade(&subscriber));
        }
        drop(slot);
        let _ = nudge.send(());
        Self { subscriber, nudge }
    }

    /// Tell the watcher which process is the tab's terminal.
    pub(crate) fn set_terminal(&self, pid: Option<u32>) {
        let pid = pid.unwrap_or(0);
        if self.subscriber.terminal.swap(pid, Ordering::AcqRel) != pid {
            let _ = self.nudge.send(());
        }
    }

    /// Tell the watcher whether Grok runs in the tab: while it does and Grok's
    /// home does not exist yet, the home is looked for four times a second
    /// instead of once.
    pub(crate) fn set_running(&self, running: bool) {
        if self.subscriber.expecting.swap(running, Ordering::AcqRel) != running {
            let _ = self.nudge.send(());
        }
    }

    /// The tab's open sessions when they changed since the last call.
    pub(crate) fn take_open(&self) -> Option<Vec<OpenSession>> {
        let mut published = self
            .subscriber
            .published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut published.fresh).then(|| published.open.clone())
    }
}

impl Drop for GrokFiles {
    fn drop(&mut self) {
        let _ = self.nudge.send(());
    }
}

/// The watcher thread's loop; `nudge` is a sender of `nudges` that platform
/// watches use to rouse it.
fn run_watcher(nudges: &mpsc::Receiver<()>, nudge: &mpsc::Sender<()>) {
    let look = || {
        (
            sessions_file().map(|path| signature(&path)),
            status_log().map(|path| signature(&path)),
        )
    };
    let mut seen = look();
    let (attach_tx, attach_rx) = mpsc::channel::<Attached>();
    let mut attached: Option<(PathBuf, FsWatcher)> = None;
    // The directory a watch is being started for.
    let mut attaching: Option<PathBuf> = None;
    let mut retry_at: Option<Instant> = None;
    loop {
        let subscribers: Vec<Arc<Subscriber>> = {
            let mut slot = hub();
            let Some(running) = slot.as_mut() else {
                return;
            };
            running.subscribers.retain(|weak| weak.strong_count() > 0);
            let live: Vec<_> = running
                .subscribers
                .iter()
                .filter_map(Weak::upgrade)
                .collect();
            if live.is_empty() {
                *slot = None;
                return;
            }
            live
        };
        let now = look();
        let sessions_changed = now.0 != seen.0;
        let log_changed = now.1 != seen.1;
        seen = now;
        publish_inventory(&subscribers, sessions_changed, log_changed);
        while let Ok(done) = attach_rx.try_recv() {
            attaching = None;
            match done.watcher {
                Some(watcher) => {
                    retry_at = None;
                    let previous = attached.replace((done.dir, watcher));
                    // What changed before the watch was up has no event.
                    let now = look();
                    let (sessions_changed, log_changed) = (now.0 != seen.0, now.1 != seen.1);
                    seen = now;
                    publish_inventory(&subscribers, sessions_changed, log_changed);
                    // Stopping a watch is slow on some platforms.
                    if let Some(previous) = previous {
                        crate::offload::discard(previous);
                    }
                }
                None => retry_at = Some(Instant::now() + RETRY_INTERVAL),
            }
        }
        if let Some((_, watcher)) = attached.as_mut() {
            watcher.poll_all();
        }
        // Grok's directory can appear (or be replaced) after the watch
        // started: start a watch of it, keeping the old one until then.
        let anchor = watch_anchor();
        if anchor.is_none() {
            if let Some(gone) = attached.take() {
                crate::offload::discard(gone);
            }
        }
        let wanted = anchor
            .as_ref()
            .filter(|dir| attached.as_ref().map(|(held, _)| held) != Some(dir));
        if let Some(dir) = wanted {
            let due = retry_at.is_none_or(|at| Instant::now() >= at);
            if due && attaching.as_ref() != Some(dir) {
                attaching = Some(dir.clone());
                let (dir, nudge, done) = (dir.clone(), nudge.clone(), attach_tx.clone());
                let started = thread::Builder::new()
                    .name("made-grok-attach".to_owned())
                    .spawn(move || {
                        let watcher = watch_directory(&dir, &nudge);
                        let _ = done.send(Attached { dir, watcher });
                        let _ = nudge.send(());
                    });
                if started.is_err() {
                    attaching = None;
                    retry_at = Some(Instant::now() + RETRY_INTERVAL);
                }
            }
        }
        // Block until something happens, unless a deadline is due: a watch
        // being started, one to retry, Grok's directory to appear, or the
        // processes of open sessions to check.
        let next_read = subscribers
            .iter()
            .filter_map(|subscriber| {
                let published = subscriber
                    .published
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let (_, at) = published.computed?;
                (!published.open.is_empty()).then_some(at + INVENTORY_INTERVAL)
            })
            .min();
        let expecting = subscribers
            .iter()
            .any(|subscriber| subscriber.expecting.load(Ordering::Acquire));
        let timeout = if attaching.is_some() || (anchor.is_none() && expecting) {
            Some(ATTACH_INTERVAL)
        } else if wanted.is_some() || anchor.is_none() {
            Some(RETRY_INTERVAL)
        } else {
            next_read.map(|at| at.saturating_duration_since(Instant::now()))
        };
        match timeout {
            Some(timeout) => {
                let _ = nudges.recv_timeout(timeout);
            }
            None => {
                if nudges.recv().is_err() {
                    return;
                }
            }
        }
        while nudges.try_recv().is_ok() {}
    }
}

/// Read the inventory once if any subscriber needs it, publish each
/// subscriber's rows when they changed, and wake the subscribers that have
/// something new: their rows, or (`log_changed`) the hook log. No lock is
/// held while a wake runs.
fn publish_inventory(subscribers: &[Arc<Subscriber>], sessions_changed: bool, log_changed: bool) {
    let mut rows: Option<Vec<OpenSession>> = None;
    let mut parents = made_platform::process_parent;
    let mut to_wake: Vec<&Arc<Subscriber>> = Vec::new();
    for subscriber in subscribers {
        let terminal = subscriber.terminal.load(Ordering::Acquire);
        let mut published = subscriber
            .published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let due = match published.computed {
            Some((pid, at)) => {
                pid != terminal
                    || sessions_changed
                    || (!published.open.is_empty() && at.elapsed() >= INVENTORY_INTERVAL)
            }
            None => true,
        };
        let mut changed = false;
        if due {
            let open = if terminal == 0 {
                Vec::new()
            } else {
                let rows = rows.get_or_insert_with(|| {
                    sessions_file()
                        .and_then(|path| read_open_sessions_at(&path))
                        .unwrap_or_default()
                });
                owned_by(rows.clone(), terminal, &mut parents)
            };
            published.computed = Some((terminal, Instant::now()));
            if open != published.open {
                published.open = open;
                published.fresh = true;
                changed = true;
            }
        }
        drop(published);
        if changed || log_changed {
            to_wake.push(subscriber);
        }
    }
    for subscriber in &to_wake {
        (subscriber.wake)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, body).unwrap();
    }

    #[test]
    fn inventory_keeps_this_terminal_and_orders_newest_attachment_last() {
        let root = tempfile::tempdir().unwrap();
        let sessions = root.path().join("active_sessions.json");
        let terminal_pid = std::process::id();
        let older = root.path().join("older");
        let newest = root.path().join("newest");
        std::fs::create_dir_all(&older).unwrap();
        std::fs::create_dir_all(&newest).unwrap();
        let older = older.canonicalize().unwrap();
        let newest = newest.canonicalize().unwrap();

        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep child");
        let child_pid = child.id();
        let outside = made_platform::process_parent(terminal_pid).unwrap_or(1);
        // `json_string` honors JSON escapes. A raw Windows `display()` path
        // (`\\?\C:\...`) would be decoded as `\?C:...` and fail the real-cwd
        // comparison. Encode the fixture the same way a writer would.
        let older_cwd = serde_json::to_string(&older.display().to_string())
            .expect("older cwd encodes as a JSON string");
        let newest_cwd = serde_json::to_string(&newest.display().to_string())
            .expect("newest cwd encodes as a JSON string");
        let body = format!(
            r#"[
            {{"pid":{outside},"session_id":"outside","cwd":{older_cwd},"opened_at":"2024-01-01T00:00:03Z"}},
            {{"pid":{terminal_pid},"session_id":"","cwd":{older_cwd},"opened_at":"2024-01-01T00:00:04Z"}},
            {{"pid":{terminal_pid},"pid":{outside},"session_id":"ambiguous","cwd":{older_cwd},"cwd":{newest_cwd},"opened_at":"2024-01-01T00:00:05Z"}},
            {{"pid":{terminal_pid},"session_id":"self","cwd":{older_cwd},"opened_at":"2024-01-01T00:00:01Z"}},
            {{"pid":{child_pid},"session_id":"child","cwd":{newest_cwd},"opened_at":"2024-01-01T00:00:02Z"}}
            ]"#
        );
        write(&sessions, &body);

        let open = open_sessions_at(&sessions, terminal_pid);
        let _ = child.kill();
        let _ = child.wait();

        assert_eq!(
            open.len(),
            2,
            "only the terminal and its descendant count, not an outside pid, an empty session, or an ambiguous row: {open:?}"
        );
        assert_eq!(open[0].session_id, "self");
        assert_eq!(open[0].cwd, older.display().to_string());
        assert_eq!(open[1].session_id, "child");
        assert_eq!(
            open[1].cwd,
            newest.display().to_string(),
            "the newest opened_at is the newly attached directory"
        );

        let missing = root.path().join("missing.json");
        assert!(
            open_sessions_at(&missing, terminal_pid).is_empty(),
            "an unreadable inventory must not invent a session"
        );
        let unreadable = root.path();
        assert!(
            open_sessions_at(unreadable, terminal_pid).is_empty(),
            "a malformed inventory path must not invent a session"
        );
    }

    #[test]
    fn truncated_malformed_and_pretty_printed_inventory_never_moves_or_invents() {
        let root = tempfile::tempdir().unwrap();
        let sessions = root.path().join("active_sessions.json");
        let pretty_cwd = serde_json::to_string("/pretty").unwrap();
        let escaped_cwd = serde_json::to_string(r#"/weird,{}[]\"quoted"#).unwrap();
        let body = format!(
            r#"[
  {{
    "pid": 1,
    "session_id": "pretty",
    "cwd": {pretty_cwd},
    "opened_at": "t2"
  }},
  {{"pid":1,"session_id":"broken" "cwd":"/broken","opened_at":"t3"}},
  {{"pid":1,"session_id":"dup","session_id":"dup2","cwd":"/dup","opened_at":"t4"}},
  {{"pid":1,"session_id":"escaped","cwd":{escaped_cwd},"opened_at":"t5"}},
  {{"pid":1,"session_id":"after","cwd":"/after","opened_at":"t6"}},
  {{"pid":1,"session_id":"truncated","cwd":"/truncated","opened_at":"t9""#
        );
        write(&sessions, &body);

        let open = open_sessions_matching(&sessions, 1, |_| None);
        let ids: Vec<&str> = open.iter().map(|row| row.session_id.as_str()).collect();
        assert_eq!(
            ids,
            ["pretty", "escaped", "after"],
            "only complete, well-formed, unambiguous rows may move the explorer"
        );
        assert_eq!(open[1].cwd, r#"/weird,{}[]\"quoted"#);
        for absent in ["broken", "dup", "dup2", "truncated"] {
            assert_eq!(
                session_ownership_at(&sessions, 1, absent),
                SessionOwnership::Unknown,
                "{absent} must not be invented from an incomplete or malformed row"
            );
        }
    }

    #[test]
    fn windows_fixture_cwd_keeps_real_backslashes() {
        let root = tempfile::tempdir().unwrap();
        let sessions = root.path().join("active_sessions.json");
        let cwd = r"\\?\C:\Users\runneradmin\AppData\Local\Temp\.tmpzeFZ5P\older";
        let encoded = serde_json::to_string(cwd).expect("windows cwd encodes");
        let body = format!(
            r#"[{{"pid":1,"session_id":"self","cwd":{encoded},"opened_at":"2024-01-01T00:00:01Z"}}]"#
        );
        write(&sessions, &body);
        let open = open_sessions_matching(&sessions, 1, |_| None);
        assert_eq!(
            open.len(),
            1,
            "the encoded fixture must stay one row: {body}"
        );
        assert_eq!(open[0].cwd, cwd);
    }

    #[test]
    fn a_descendant_pid_counts_with_an_injected_parent_chain() {
        // Windows has no proc_pidinfo. Membership still has to follow a parent
        // chain: terminal 10, its shell child 20, and grok 30 typed in that shell.
        let root = tempfile::tempdir().unwrap();
        let sessions = root.path().join("active_sessions.json");
        let body = r#"[
            {"pid":30,"session_id":"grok","cwd":"/grok","opened_at":"2024-01-01T00:00:02Z"},
            {"pid":10,"session_id":"self","cwd":"/self","opened_at":"2024-01-01T00:00:01Z"},
            {"pid":40,"session_id":"other","cwd":"/other","opened_at":"2024-01-01T00:00:03Z"}
        ]"#;
        write(&sessions, body);
        fn parent(pid: u32) -> Option<u32> {
            match pid {
                30 => Some(20),
                20 => Some(10),
                40 => Some(7),
                _ => None,
            }
        }
        let open = open_sessions_matching(&sessions, 10, parent);
        let ids: Vec<&str> = open.iter().map(|row| row.session_id.as_str()).collect();
        assert_eq!(ids, ["self", "grok"]);
        assert!(process_belongs_to_with(30, 10, parent));
        assert!(!process_belongs_to_with(40, 10, parent));
    }

    #[test]
    fn hook_lines_written_after_startup_apply_when_the_log_was_absent() {
        let root = tempfile::tempdir().unwrap();
        let log = root.path().join("made-grok-status.jsonl");
        let (offset, skipped) = read_hook_events_at(&log, u64::MAX);
        assert!(skipped.is_empty(), "a missing log has nothing to apply yet");
        assert_ne!(
            offset,
            u64::MAX,
            "absence must not arm the history skip; the next append has to be read"
        );

        write(
            &log,
            "{\"sessionId\":\"live\",\"cwd\":\"/live\",\"event\":\"SessionStart\",\"status\":\"idle\"}\n",
        );
        let (_next, events) = read_hook_events_at(&log, offset);
        assert_eq!(
            events.len(),
            1,
            "lines written after Made is ticking must apply"
        );
        assert_eq!(events[0].session_id, "live");
        assert_eq!(events[0].status, "idle");
    }

    #[test]
    fn hook_history_present_at_start_is_ignored_and_later_lines_apply() {
        let root = tempfile::tempdir().unwrap();
        let log = root.path().join("made-grok-status.jsonl");
        write(
            &log,
            "{\"sessionId\":\"old\",\"cwd\":\"/history\",\"event\":\"UserPromptSubmit\",\"status\":\"working\"}\n",
        );
        let (offset, skipped) = read_hook_events_at(&log, u64::MAX);
        assert!(
            skipped.is_empty(),
            "lines already on disk when Made starts must be ignored"
        );
        assert_eq!(offset, std::fs::metadata(&log).unwrap().len());

        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        writeln!(
            file,
            "{{\"sessionId\":\"new\",\"cwd\":\"/live\",\"event\":\"SessionStart\",\"status\":\"idle\"}}"
        )
        .unwrap();
        drop(file);

        let (next, events) = read_hook_events_at(&log, offset);
        assert!(next > offset);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].session_id, "new");
        assert_eq!(events[0].cwd, "/live");
        assert_eq!(events[0].event, "SessionStart");
        assert_eq!(events[0].status, "idle");
    }

    #[test]
    fn grok_files_without_home_live_in_the_platform_grok_home() {
        use crate::isolated_home::bounded_child::BoundedOutput as _;

        const CHILD: &str = "MADE_TEST_GROK_FOLLOW_HOME_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert!(std::env::var_os("HOME").is_none());
            let home = std::env::home_dir().map(|home| home.join(".grok"));
            assert!(home.is_some());
            assert_eq!(
                status_log(),
                home.as_ref()
                    .map(|home| home.join("made-grok-status.jsonl"))
            );
            assert_eq!(
                sessions_file(),
                home.as_ref().map(|home| home.join("active_sessions.json"))
            );
            return;
        }
        // The child keeps this process's environment unmutated.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "integrations::grok::follow::tests::grok_files_without_home_live_in_the_platform_grok_home",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove("HOME")
            .env_remove("GROK_HOME")
            .bounded_output(None);
        assert!(
            output.status.success(),
            "child failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }
}
