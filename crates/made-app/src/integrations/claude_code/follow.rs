//! Claude Code follow: hook spool, ownership, liveness, presence and titles.
//!
//! Made learns about Claude Code through two independent channels. The
//! session-only plugin's hook appends one metadata record per event to a
//! per-tab spool, and the terminal's OSC 7501 receiver reports session-level
//! status. This module reads the spool ([`SpoolReader`], [`SpoolWatcher`]),
//! owns the spool lifecycle ([`SpoolInstance`]) and joins both channels for one
//! tab ([`ClaudeTab`]).
//!
//! Records are metadata only: session id, working directory, event kind, a
//! derived status, an optional sanitized session title and the hook's process
//! ancestry. Nothing else of the hook payload ever reaches this module.
//!
//! The terminal window title is shown only through [`ClaudeTab::tooltip_title`]
//! while a protocol status is live. Otherwise it is only compared, in
//! [`ClaudeTab::apply_attached_title`], to the `name` of the background
//! sessions a `claude agents --json` snapshot lists, to select one of them; it
//! is never used as a path, a status or an identity. Claude Code state is read
//! only through that subprocess: Made itself opens nothing under `~/.claude`.

use std::collections::hash_map::RandomState;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use made_terminal::{ProtocolApp, ProtocolEvent, ProtocolState};

use super::agents::{background_for_name, cwd_for_pid, normalize_title, AgentCwd};
use crate::integrations::shared::process_ancestry::process_belongs_to_with;
use crate::integrations::SubmittedInput;
use crate::sanitize::sanitize_display;

pub use made_remote::claude::{
    parse_record, HookStatus, Record, MAX_HOPS, MAX_RECORD_BYTES, MAX_TITLE_CHARS, SPOOL_BOUND,
};

/// Interval between spool polls.
pub const SPOOL_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Title shown when no better one exists.
pub const DEFAULT_TITLE: &str = "Claude Code";

/// File name of the lock a running Made instance holds in its spool directory.
const OWNER_LOCK: &str = "owner.lock";

/// Name the lock file has until it is held.
const OWNER_LOCK_PENDING: &str = "owner.lock.pending";

/// Directory under the private per-user temp directory that holds spools.
const SPOOL_ROOT: &str = "claude";

/// The shipped plugin directory when its hook is really there.
///
/// `shipped` is the readable, separator-safe directory the platform layer
/// found. The plugin counts as present only when its `bin/made-claude-status`
/// is an executable regular file, because a plugin whose hook cannot run
/// reports nothing. This reads the filesystem: call it at launch, not per
/// frame.
pub fn ready_claude_plugin_dir(shipped: Option<&Path>) -> Option<PathBuf> {
    let dir = shipped?;
    let hook = dir.join("bin").join(format!(
        "made-claude-status{}",
        std::env::consts::EXE_SUFFIX
    ));
    made_platform::is_executable_file(&hook).then(|| dir.to_path_buf())
}

// ---- reading ---------------------------------------------------------------

/// Incremental reader of one tab's spool.
#[derive(Debug)]
pub struct SpoolReader {
    path: PathBuf,
    offset: u64,
}

impl SpoolReader {
    /// Start reading `path`. Whatever the file already holds was written
    /// before the tab started and is never applied; a file that does not exist
    /// yet is read from its start.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let offset = regular_file_len(&path).unwrap_or(0);
        Self { path, offset }
    }

    /// Apply the records appended since the last poll.
    ///
    /// Malformed, oversized and incomplete lines are skipped, and an
    /// incomplete trailing line waits for its newline. The hook drops a record
    /// that would take the spool past [`SPOOL_BOUND`], so a fully consumed
    /// spool that has less than one maximum record of room left is truncated
    /// under the advisory lock the hook also takes.
    pub fn poll(&mut self) -> Vec<Record> {
        // One handle for the whole poll: the length, the bytes and the file type
        // all come from the file that was opened without following a symlink.
        let Ok(mut file) = made_platform::open_regular_file_nofollow(&self.path, false) else {
            return Vec::new();
        };
        let Ok(len) = file.metadata().map(|meta| meta.len()) else {
            return Vec::new();
        };
        if len < self.offset {
            // Replaced or truncated by someone else: start over.
            self.offset = 0;
        }
        let mut records = Vec::new();
        if len > self.offset {
            if let Some(bytes) = self.read_from_offset(&mut file, len) {
                self.consume(&bytes, &mut records);
            }
        }
        drop(file);
        if self.offset == len && len + MAX_RECORD_BYTES as u64 > SPOOL_BOUND {
            self.truncate_consumed();
        }
        records
    }

    fn read_from_offset(&self, file: &mut File, len: u64) -> Option<Vec<u8>> {
        file.seek(SeekFrom::Start(self.offset)).ok()?;
        let mut bytes = Vec::new();
        file.take(len - self.offset).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    }

    fn consume(&mut self, bytes: &[u8], records: &mut Vec<Record>) {
        let complete = bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |index| index + 1);
        for line in bytes[..complete].split_inclusive(|byte| *byte == b'\n') {
            if let Some(record) = made_remote::claude::parse_record_line(line) {
                records.push(record);
            }
        }
        let tail = bytes.len() - complete;
        // A tail that already exceeds the record bound can never become a valid
        // record, so skip it instead of waiting on it forever.
        let skipped = if tail > MAX_RECORD_BYTES { tail } else { 0 };
        self.offset += (complete + skipped) as u64;
    }

    fn truncate_consumed(&mut self) {
        let Ok(file) = made_platform::open_regular_file_nofollow(&self.path, true) else {
            return;
        };
        // The hook holds this lock while it appends, so under it the length is
        // stable. Wait for the next poll rather than for the hook.
        if file.try_lock().is_err() {
            return;
        }
        if file.metadata().is_ok_and(|meta| meta.len() == self.offset) && file.set_len(0).is_ok() {
            self.offset = 0;
        }
    }
}

fn regular_file_len(path: &Path) -> Option<u64> {
    made_platform::open_regular_file_nofollow(path, false)
        .ok()?
        .metadata()
        .ok()
        .map(|meta| meta.len())
}

/// How often the watcher's thread looks for an exited session process.
const LIVENESS_INTERVAL: Duration = Duration::from_secs(1);

/// How often the watcher's thread reads the spool while no Claude Code
/// session is live in the tab: nothing is expected, so it looks no faster
/// than the idle bound of RE-08.
const QUIET_INTERVAL: Duration = Duration::from_secs(1);

/// How long after the user submits input in a tab that has no session yet the
/// spool is still read at the fast interval: the input may have started one.
const EXPECTING: Duration = Duration::from_secs(10);

/// What the UI hands the watcher's thread to check, and what it hands back.
#[derive(Debug, Default)]
struct Liveness {
    /// The processes the tab's sessions are anchored on.
    anchors: Mutex<Vec<u32>>,
    /// A rejected directory waits for a retry on the next check.
    retry: AtomicBool,
    /// The thread found something for the UI's check to act on.
    due: AtomicBool,
    /// No Claude Code is live in the tab, as the UI last reported.
    quiet: AtomicBool,
    /// Until when input the user submitted may have started a session.
    expecting: Mutex<Option<Instant>>,
}

impl Liveness {
    /// How long the thread parks between two reads of the spool.
    fn interval(&self, fast: Duration) -> Duration {
        let expecting = self
            .expecting
            .lock()
            .ok()
            .and_then(|until| *until)
            .is_some_and(|until| Instant::now() < until);
        if self.quiet.load(Ordering::Acquire) && !expecting {
            fast.max(QUIET_INTERVAL)
        } else {
            fast
        }
    }

    /// Whether the UI's check has work: a process exited, or a retry waits.
    fn needs_check(&self) -> bool {
        if self.retry.load(Ordering::Acquire) {
            return true;
        }
        let anchors = self.anchors.lock().map(|a| a.clone()).unwrap_or_default();
        if anchors.is_empty() {
            return false;
        }
        let parents = made_platform::process_parent_map();
        anchors.iter().any(|pid| !parents.contains_key(pid))
    }
}

/// A [`SpoolReader`] polled on its own thread.
///
/// The thread wakes every interval, reads new records and queues them; the UI
/// thread only drains the queue. While no Claude Code session is live in the
/// tab (see [`Self::watch`]) the interval is at least a second. The same thread watches the processes the
/// tab's sessions are anchored on. It wakes the window only when it has
/// records, a process exited, or a rejected directory waits for its retry.
/// Dropping the watcher stops the thread.
#[derive(Debug)]
pub struct SpoolWatcher {
    receiver: Receiver<Vec<Record>>,
    stop: Arc<AtomicBool>,
    liveness: Arc<Liveness>,
    thread: Thread,
    handle: Option<JoinHandle<()>>,
}

impl SpoolWatcher {
    /// Start polling `path` every `interval`, calling `wake` when there is
    /// something for the UI. Records already in the file are not applied.
    pub fn spawn(
        path: impl Into<PathBuf>,
        interval: Duration,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let mut reader = SpoolReader::new(path);
        let (sender, receiver) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let liveness = Arc::new(Liveness::default());
        let worker_liveness = Arc::clone(&liveness);
        let handle = thread::Builder::new()
            .name("made-claude-spool".to_owned())
            .spawn(move || {
                let mut next_check = Instant::now() + LIVENESS_INTERVAL;
                while !worker_stop.load(Ordering::Acquire) {
                    let records = reader.poll();
                    if !records.is_empty() {
                        if sender.send(records).is_err() {
                            break;
                        }
                        wake();
                    }
                    if Instant::now() >= next_check {
                        next_check = Instant::now() + LIVENESS_INTERVAL;
                        if worker_liveness.needs_check() {
                            worker_liveness.due.store(true, Ordering::Release);
                            wake();
                        }
                    }
                    thread::park_timeout(worker_liveness.interval(interval));
                }
            })
            .ok();
        let thread = handle
            .as_ref()
            .map_or_else(thread::current, |handle| handle.thread().clone());
        Self {
            receiver,
            stop,
            liveness,
            thread,
            handle,
        }
    }

    /// Take every record read since the last call.
    pub fn drain(&self) -> Vec<Record> {
        let mut records = Vec::new();
        while let Ok(batch) = self.receiver.try_recv() {
            records.extend(batch);
        }
        records
    }

    /// Tell the thread what to watch: the session anchors, whether a
    /// rejected directory waits for a retry, and whether Claude Code is live
    /// in the tab, which is what makes it read the spool at the fast interval.
    pub fn watch(&self, anchors: Vec<u32>, retry: bool, live: bool) {
        if let Ok(mut slot) = self.liveness.anchors.lock() {
            *slot = anchors;
        }
        self.liveness.retry.store(retry, Ordering::Release);
        if self.liveness.quiet.swap(!live, Ordering::AcqRel) && live {
            self.thread.unpark();
        }
    }

    /// Read at the fast interval for a while: the user submitted input in a
    /// tab with no session, and it may have started one.
    pub fn expect_session(&self) {
        if let Ok(mut until) = self.liveness.expecting.lock() {
            *until = Some(Instant::now() + EXPECTING);
        }
        self.thread.unpark();
    }

    /// Whether the thread asked for a check since the last call.
    pub fn take_check_due(&self) -> bool {
        self.liveness.due.swap(false, Ordering::AcqRel)
    }
}

impl Drop for SpoolWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            self.thread.unpark();
            let _ = handle.join();
        }
    }
}

// ---- spool lifecycle ---------------------------------------------------------

/// This Made instance's spool directory,
/// `<private temp>/claude/<owner-pid>-<instance-id>/`.
///
/// The directory names its owner, and the instance holds an advisory lock on
/// `owner.lock` inside it for as long as it runs. A later start removes
/// another instance's directory only when that lock is free, so a concurrently
/// running instance is never touched and a reused pid cannot keep a dead
/// instance's spools alive.
#[derive(Debug)]
pub struct SpoolInstance {
    root: PathBuf,
    dir: PathBuf,
    _owner: File,
}

impl SpoolInstance {
    /// Create this process's instance directory under `temp_dir`.
    pub fn create(temp_dir: &Path) -> io::Result<Self> {
        Self::create_for(temp_dir, std::process::id(), &random_instance_id())
    }

    /// Create the instance directory for an explicit owner pid and id.
    pub fn create_for(temp_dir: &Path, owner_pid: u32, instance_id: &str) -> io::Result<Self> {
        let root = temp_dir.join(SPOOL_ROOT);
        ensure_private_directory(&root)?;
        let id: String = instance_id
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        if id.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "instance id has no usable characters",
            ));
        }
        let dir = root.join(format!("{owner_pid}-{id}"));
        create_private_directory(&dir)?;
        // The lock is taken before the file has its final name, so a concurrent
        // start never sees an `owner.lock` that nobody holds yet. The lock
        // belongs to the open file and survives the rename.
        let pending = dir.join(OWNER_LOCK_PENDING);
        let owner = create_private_file(&pending)?;
        owner.lock()?;
        fs::rename(&pending, dir.join(OWNER_LOCK))?;
        Ok(Self {
            root,
            dir,
            _owner: owner,
        })
    }

    /// This instance's directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Create the empty, private spool for `tab_id` and return its absolute
    /// path. It fails rather than reuse an existing path.
    pub fn create_spool(&self, tab_id: &str) -> io::Result<PathBuf> {
        let path = self.spool_path(tab_id);
        create_private_file(&path)?;
        Ok(path)
    }

    /// Delete `tab_id`'s spool. A missing spool is not an error.
    pub fn remove_spool(&self, tab_id: &str) {
        let _ = fs::remove_file(self.spool_path(tab_id));
    }

    fn spool_path(&self, tab_id: &str) -> PathBuf {
        let name: String = tab_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.dir.join(format!("{name}.jsonl"))
    }

    /// Remove the spool directories of Made instances that are no longer
    /// running and return how many were removed.
    ///
    /// Their records are never read. Entries that are not instance
    /// directories, this instance's own directory and the directory of any
    /// instance that still holds its lock are left alone.
    pub fn remove_stale(&self) -> usize {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return 0;
        };
        let mut removed = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if path == self.dir {
                continue;
            }
            let Some(owner_pid) = entry
                .file_name()
                .to_str()
                .and_then(parse_instance_directory_name)
            else {
                continue;
            };
            let is_directory = fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir());
            if is_directory && owner_is_gone(&path, owner_pid) && fs::remove_dir_all(&path).is_ok()
            {
                removed += 1;
            }
        }
        removed
    }
}

/// `<pid>-<id>` to the pid, or `None` for any other name.
fn parse_instance_directory_name(name: &str) -> Option<u32> {
    let (pid, id) = name.split_once('-')?;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    pid.parse().ok()
}

/// Whether the instance that owns `dir` has exited.
fn owner_is_gone(dir: &Path, owner_pid: u32) -> bool {
    match File::open(dir.join(OWNER_LOCK)) {
        // The lock is free only when its holder is gone. It is released again
        // when `lock` is dropped, before the directory is removed.
        Ok(lock) => lock.try_lock().is_ok(),
        // An instance that has not yet created its lock is still starting if its
        // pid is alive.
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            made_platform::process_parent(owner_pid).is_none()
        }
        Err(_) => false,
    }
}

fn random_instance_id() -> String {
    format!("{:016x}", RandomState::new().build_hasher().finish())
}

/// Whether the host has no owner-only directory primitives in `made-platform`
/// and relies on the per-user temp location instead (Windows).
fn relies_on_per_user_temp() -> bool {
    made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows
}

fn platform_error(error: made_platform::PlatformError) -> io::Error {
    io::Error::other(error.to_string())
}

/// Create the directory if needed and require it to be private to the user.
fn ensure_private_directory(path: &Path) -> io::Result<()> {
    if relies_on_per_user_temp() {
        match fs::create_dir(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        return if fs::symlink_metadata(path)?.is_dir() {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "spool directory is not a directory",
            ))
        };
    }
    made_platform::ensure_private_directory(path).map_err(platform_error)
}

/// Create a new private directory; an existing path is an error.
fn create_private_directory(path: &Path) -> io::Result<()> {
    if relies_on_per_user_temp() {
        return fs::create_dir(path);
    }
    made_platform::create_private_directory_new(path).map_err(platform_error)
}

/// Create a new private file that never follows a symlink; an existing path is
/// an error.
fn create_private_file(path: &Path) -> io::Result<File> {
    if relies_on_per_user_temp() {
        return OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path);
    }
    made_platform::create_private_file_new(path, false).map_err(platform_error)
}

static INSTANCES: Mutex<Vec<(PathBuf, Arc<SpoolInstance>)>> = Mutex::new(Vec::new());

/// This process's [`SpoolInstance`] under `temp_dir`, created on first use.
///
/// The first call under a `temp_dir` also removes the spools of instances that
/// are gone.
pub fn shared_instance(temp_dir: &Path) -> io::Result<Arc<SpoolInstance>> {
    let mut instances = INSTANCES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, instance)) = instances
        .iter()
        .find(|(dir, instance)| dir == temp_dir && instance.dir().is_dir())
    {
        return Ok(Arc::clone(instance));
    }
    let instance = Arc::new(SpoolInstance::create(temp_dir)?);
    instance.remove_stale();
    instances.retain(|(dir, _)| dir != temp_dir);
    instances.push((temp_dir.to_path_buf(), Arc::clone(&instance)));
    Ok(instance)
}

/// One tab's spool: the file, its poller, and deletion when the tab closes.
#[derive(Debug)]
pub struct TabSpool {
    instance: Arc<SpoolInstance>,
    tab_id: String,
    path: PathBuf,
    watcher: SpoolWatcher,
}

impl TabSpool {
    /// Create `tab_id`'s spool in `instance` and start polling it.
    pub fn open(
        instance: Arc<SpoolInstance>,
        tab_id: &str,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let path = instance.create_spool(tab_id)?;
        let watcher = SpoolWatcher::spawn(path.clone(), SPOOL_POLL_INTERVAL, wake);
        Ok(Self {
            instance,
            tab_id: tab_id.to_owned(),
            path,
            watcher,
        })
    }

    /// Absolute path handed to the tab's processes as `MADE_CLAUDE_SPOOL`.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Records read since the last call.
    pub fn drain(&self) -> Vec<Record> {
        self.watcher.drain()
    }

    /// See [`SpoolWatcher::watch`].
    pub fn watch(&self, anchors: Vec<u32>, retry: bool, live: bool) {
        self.watcher.watch(anchors, retry, live);
    }

    /// See [`SpoolWatcher::expect_session`].
    pub fn expect_session(&self) {
        self.watcher.expect_session();
    }

    /// See [`SpoolWatcher::take_check_due`].
    pub fn take_check_due(&self) -> bool {
        self.watcher.take_check_due()
    }
}

impl Drop for TabSpool {
    fn drop(&mut self) {
        self.instance.remove_spool(&self.tab_id);
    }
}

// ---- ownership ---------------------------------------------------------------

/// The liveness anchor of a record's Claude Code process, when this tab owns
/// it.
///
/// `chain` is the hook's ancestry, nearest first. The anchor is the nearest
/// pid in it that is still alive when the record is read and that is the
/// tab's terminal process `root` or descends from it within [`MAX_HOPS`] live
/// parent hops. The hook's own shell is transient and has exited by then, so
/// the anchor is the process that ran the hook: Claude Code itself, whether it
/// sits under nested shells, replaced the shell with `exec`, or is a
/// `claude -p` run by another Claude Code.
///
/// The nearest live pid decides. A live process that does not descend from
/// `root` (another tab, or one reparented away such as under a tmux server)
/// rejects the record rather than letting it fall through to the root. A live
/// `root` is the anchor only when it is the terminal child of a directly
/// launched tab, or when it is at most one hop (the hook shell) from the hook:
/// a shell whose Claude Code has already exited is not Claude Code.
pub fn resolve_anchor(
    root: u32,
    direct: bool,
    chain: &[u32],
    mut parent_of: impl FnMut(u32) -> Option<u32>,
) -> Option<u32> {
    let chain = &chain[..chain.len().min(MAX_HOPS)];
    for (position, pid) in chain.iter().copied().enumerate() {
        if parent_of(pid).is_none() {
            continue;
        }
        if pid == root {
            return (direct || position <= 1).then_some(pid);
        }
        return process_belongs_to_with(pid, root, &mut parent_of).then_some(pid);
    }
    None
}

// ---- per-tab state ------------------------------------------------------------

/// A dot status: the same three states as OpenCode and Grok session dots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeActivity {
    Idle,
    Busy,
    Attention,
}

impl From<HookStatus> for ClaudeActivity {
    fn from(status: HookStatus) -> Self {
        match status {
            HookStatus::Working => Self::Busy,
            HookStatus::Attention | HookStatus::Error => Self::Attention,
            HookStatus::Idle | HookStatus::Ended => Self::Idle,
        }
    }
}

impl From<ProtocolState> for ClaudeActivity {
    fn from(state: ProtocolState) -> Self {
        match state {
            ProtocolState::Working => Self::Busy,
            ProtocolState::Blocked | ProtocolState::Error => Self::Attention,
            // A finished turn shows idle.
            ProtocolState::Idle | ProtocolState::Done => Self::Idle,
        }
    }
}

#[derive(Debug, Clone)]
struct Session {
    anchor: u32,
    /// The hook's ancestry as of this session's latest record, nearest first.
    chain: Vec<u32>,
    id: String,
    cwd: String,
    /// When a hook record last changed `cwd`. An agents snapshot applies only
    /// when its run started after this.
    hook_moved_at: Option<Instant>,
    hook: ClaudeActivity,
    title: String,
    /// Orders sessions by their latest start, prompt or directory change.
    recency: u64,
    /// A remote session the server found running under another owned
    /// session. Local sessions derive this from `chain` instead.
    nested: bool,
}

/// Claude Code state for one local tab.
#[derive(Debug, Clone)]
pub struct ClaudeTab {
    root: u32,
    direct: bool,
    child_running: bool,
    sessions: Vec<Session>,
    next_recency: u64,
    protocol: Option<ClaudeActivity>,
    status_seen: bool,
    /// Ids of sessions that ended, newest last. Records still in flight after
    /// a session's end are ignored.
    closed: Vec<String>,
    /// The background session the window title names while it is attached from
    /// the agent view. Untrusted and unvalidated.
    attached: Option<AgentCwd>,
    /// The session the user last started or prompted.
    shown: Option<String>,
    submitted: SubmittedInput,
    /// The window title last seen, normalized by [`normalize_title`].
    /// Untrusted display text, never logged.
    window_title: String,
    /// The directory the latest counted agents listing gave for each owned
    /// Claude Code pid, and this tab's own trigger that a listing already
    /// answered for it. Untrusted and unvalidated.
    listed: Vec<(u32, String, Option<u64>)>,
    /// The burst of this tab's latest own trigger.
    own_trigger: Option<u64>,
}

impl ClaudeTab {
    /// State for a tab whose terminal process is `root`. `direct` is true for a
    /// tab launched from the Claude Code row, whose terminal child is claude.
    pub fn new(root: u32, direct: bool) -> Self {
        Self {
            root,
            direct,
            child_running: false,
            sessions: Vec::new(),
            next_recency: 0,
            protocol: None,
            status_seen: false,
            closed: Vec::new(),
            attached: None,
            shown: None,
            submitted: SubmittedInput::default(),
            window_title: String::new(),
            listed: Vec::new(),
            own_trigger: None,
        }
    }

    /// Record that this tab triggered agents burst `burst`.
    pub(crate) fn note_trigger(&mut self, burst: u64) {
        self.own_trigger = Some(burst);
    }

    /// Follow a relaunched terminal process. Sessions of the old process are
    /// dropped by the next liveness check.
    pub fn set_root(&mut self, root: u32) {
        self.root = root;
    }

    /// Whether the terminal process is known. Until it is, no record can be
    /// attributed to this tab.
    pub fn root_known(&self) -> bool {
        self.root != 0
    }

    /// Apply hook records. A record is ignored unless this tab owns the Claude
    /// Code process that ran its hook; see [`resolve_anchor`].
    pub fn ingest(&mut self, records: Vec<Record>, mut parent_of: impl FnMut(u32) -> Option<u32>) {
        if !self.root_known() {
            return;
        }
        for record in records {
            let ended = record.status == Some(HookStatus::Ended);
            if record.event == "SessionStart" {
                // A resumed session reuses its id.
                self.closed.retain(|id| *id != record.session_id);
            } else if !ended && self.closed.contains(&record.session_id) {
                continue;
            }
            let Some(anchor) = resolve_anchor(self.root, self.direct, &record.pids, &mut parent_of)
            else {
                continue;
            };
            // A shell tab's root is the shell. A record that resolves to it
            // came from a Claude Code that has already exited, so it may only
            // update a session that exists, never start one.
            if !self.direct
                && anchor == self.root
                && !self
                    .sessions
                    .iter()
                    .any(|s| s.anchor == anchor && s.id == record.session_id)
            {
                continue;
            }
            if ended {
                self.close(&record.session_id);
            }
            self.reanchor(anchor, &record.session_id, &mut parent_of);
            self.apply(anchor, record);
        }
    }

    fn close(&mut self, session_id: &str) {
        const MAX_CLOSED: usize = 64;
        if self.closed.iter().any(|id| id == session_id) {
            return;
        }
        if self.closed.len() >= MAX_CLOSED {
            self.closed.remove(0);
        }
        self.closed.push(session_id.to_owned());
    }

    /// A record read while its transient hook shell was still running anchors
    /// on that shell. The session's next record resolves to the real process:
    /// move the session there instead of starting a second one.
    fn reanchor(
        &mut self,
        anchor: u32,
        session_id: &str,
        parent_of: &mut impl FnMut(u32) -> Option<u32>,
    ) {
        if self.sessions.iter().any(|s| s.anchor == anchor) {
            return;
        }
        if let Some(session) = self
            .sessions
            .iter_mut()
            .find(|s| s.id == session_id && parent_of(s.anchor).is_none())
        {
            session.anchor = anchor;
        }
    }

    fn apply(&mut self, anchor: u32, record: Record) {
        let existing = self.sessions.iter().position(|s| s.anchor == anchor);
        if record.status == Some(HookStatus::Ended) {
            // A late end for a session that was already replaced must not end
            // the current one.
            if let Some(index) =
                existing.filter(|index| self.sessions[*index].id == record.session_id)
            {
                self.sessions.remove(index);
            }
            return;
        }
        let index = match existing {
            Some(index) if self.sessions[index].id == record.session_id => index,
            replaced => {
                // One current session per process: a new id replaces the old.
                if let Some(index) = replaced {
                    self.sessions.remove(index);
                }
                self.sessions.push(Session {
                    anchor,
                    chain: Vec::new(),
                    id: record.session_id.clone(),
                    cwd: String::new(),
                    hook_moved_at: None,
                    hook: ClaudeActivity::Idle,
                    title: String::new(),
                    recency: 0,
                    nested: false,
                });
                self.touch_new();
                self.sessions.len() - 1
            }
        };
        let moved = !record.cwd.is_empty() && self.sessions[index].cwd != record.cwd;
        let active = matches!(
            record.event.as_str(),
            "SessionStart" | "UserPromptSubmit" | "CwdChanged"
        );
        let session = &mut self.sessions[index];
        session.chain.clone_from(&record.pids);
        if moved {
            session.cwd = record.cwd;
            session.hook_moved_at = Some(Instant::now());
        }
        if let Some(status) = record.status {
            session.hook = status.into();
        }
        if !record.title.is_empty() {
            session.title = record.title;
        }
        if moved || active {
            self.touch(index);
        }
        // One that runs under another session counts only when it answers what
        // the user typed: a nested `claude -p` never does, and a spare session
        // of the daemon does once the conversation goes on there.
        let shows = match record.event.as_str() {
            "SessionStart" => !self.is_nested(&self.sessions[index]),
            "UserPromptSubmit" => self.submitted.take() || !self.is_nested(&self.sessions[index]),
            _ => false,
        };
        if shows {
            self.shown = Some(self.sessions[index].id.clone());
        }
    }

    /// Record when the user last submitted input in the terminal.
    pub(crate) fn note_submitted(&mut self, at: Option<Instant>) {
        self.submitted.note(at);
    }

    /// The conversation on screen: the background session attached from the
    /// agent view, else the live session the user last started or prompted,
    /// else the current one.
    pub(crate) fn displayed_session_id(&self) -> Option<&str> {
        if !self.sessions.is_empty() && self.protocol.is_some() {
            if let Some(attached) = &self.attached {
                if !attached.session_id.is_empty() {
                    return Some(&attached.session_id);
                }
            }
        }
        self.shown
            .as_deref()
            .filter(|shown| self.sessions.iter().any(|session| session.id == *shown))
            .or_else(|| self.session_id())
    }

    fn touch_new(&mut self) {
        let last = self.sessions.len() - 1;
        self.touch(last);
    }

    fn touch(&mut self, index: usize) {
        self.next_recency += 1;
        self.sessions[index].recency = self.next_recency;
    }

    /// Apply the working directories a `claude agents --json` run that started
    /// at `observed_at`, serving trigger burst `burst`, reported. A listing
    /// counts only when the run started after the last hook record that
    /// changed the session's directory; an earlier run is ignored and not
    /// remembered. Of the listings that count, the first for a process from a
    /// burst no older than this tab's latest own trigger ([`Self::note_trigger`])
    /// is compared with the session's current directory; any other applies
    /// only when it differs from the directory the previous counted listing
    /// gave for that process (on the first sighting, from the session's current
    /// directory). An applied listing counts as a move. A listing that keeps
    /// disagreeing with the hook so applies at most once per trigger of this
    /// tab, never per hook record nor for another tab's trigger.
    pub(crate) fn apply_agent_cwds(
        &mut self,
        entries: &[AgentCwd],
        observed_at: Instant,
        burst: u64,
    ) {
        let sessions = &self.sessions;
        self.listed
            .retain(|(pid, _, _)| sessions.iter().any(|session| session.anchor == *pid));
        for index in 0..self.sessions.len() {
            let anchor = self.sessions[index].anchor;
            let Some(cwd) = cwd_for_pid(entries, anchor) else {
                continue;
            };
            let session = &self.sessions[index];
            if session.hook_moved_at.is_some_and(|at| observed_at <= at) {
                continue;
            }
            // The first counted listing answering this tab's own trigger.
            let answers = self.own_trigger.filter(|own| burst >= *own);
            let changed = match self.listed.iter_mut().find(|(pid, _, _)| *pid == anchor) {
                Some((_, seen, answered))
                    if seen == cwd && (answers.is_none() || *answered == answers) =>
                {
                    false
                }
                Some((_, seen, answered)) => {
                    cwd.clone_into(seen);
                    if answers.is_some() {
                        *answered = answers;
                    }
                    true
                }
                None => {
                    self.listed.push((anchor, cwd.to_owned(), answers));
                    true
                }
            };
            let session = &mut self.sessions[index];
            if !changed || session.cwd == cwd {
                continue;
            }
            session.cwd = cwd.to_owned();
            self.touch(index);
        }
    }

    /// Follow a background session opened from the agent view. A fresh agents
    /// listing (`entries`) attaches the directory of the one background entry
    /// the `window_title` names, or detaches when it names none. Without a
    /// listing the selection stays while the normalized title stays the same;
    /// a title change detaches it. The title is compared and kept only while a
    /// live owned session hosts it and a protocol status is live (when the
    /// window title is trusted for the tooltip); otherwise nothing is attached
    /// and the kept title is forgotten, so the title counts as changed once it
    /// is trusted again. Returns whether the normalized title changed.
    pub fn apply_attached_title(
        &mut self,
        entries: Option<&[AgentCwd]>,
        window_title: Option<&str>,
    ) -> bool {
        if self.protocol.is_none() || self.sessions.is_empty() {
            self.attached = None;
            self.window_title.clear();
            return false;
        }
        let title = window_title.map(normalize_title).unwrap_or_default();
        let changed = title != self.window_title;
        if changed {
            self.window_title = title;
            self.attached = None;
        }
        if let Some(entries) = entries {
            self.attached = background_for_name(entries, &self.window_title).cloned();
        }
        changed
    }

    /// Replace the owned sessions with the server's snapshot for a remote tab.
    /// Ingestion, ownership and liveness ran on the server; only metadata
    /// arrives. A directory that is not UTF-8 is kept empty, so it never
    /// moves the explorer.
    pub fn apply_remote_sessions(&mut self, sessions: &[made_remote::protocol::ClaudeSessionInfo]) {
        use made_remote::protocol::ClaudeActivity as Remote;
        self.sessions = sessions
            .iter()
            .map(|session| Session {
                anchor: session.pid,
                chain: Vec::new(),
                id: session.session_id.clone(),
                cwd: session
                    .cwd
                    .as_ref()
                    .and_then(|cwd| cwd.to_utf8().ok())
                    .unwrap_or_default()
                    .to_owned(),
                hook_moved_at: None,
                hook: match session.activity {
                    Remote::Idle => ClaudeActivity::Idle,
                    Remote::Busy => ClaudeActivity::Busy,
                    Remote::Attention => ClaudeActivity::Attention,
                },
                title: sanitize_display(&session.title, MAX_TITLE_CHARS),
                recency: session.recency,
                nested: session.nested,
            })
            .collect();
    }

    /// Drop sessions whose Claude Code process has exited. Returns whether any
    /// session was dropped.
    ///
    /// A session anchored on a pid that has gone (the transient hook shell
    /// caught by an early record) is first re-resolved from its stored hook
    /// ancestry (when the dead pid was the hook's direct parent), so only a
    /// session with no live process left is dropped.
    pub fn check_liveness(&mut self, mut parent_of: impl FnMut(u32) -> Option<u32>) -> bool {
        let before = self.sessions.len();
        for index in 0..self.sessions.len() {
            if parent_of(self.sessions[index].anchor).is_some() {
                continue;
            }
            let chain = self.sessions[index].chain.clone();
            // Only the hook's direct parent can be the transient hook shell. A
            // session anchored deeper in the chain lost its real process.
            if chain.first() != Some(&self.sessions[index].anchor) {
                continue;
            }
            let Some(anchor) = resolve_anchor(self.root, self.direct, &chain, &mut parent_of)
            else {
                continue;
            };
            let free = !self.sessions.iter().any(|s| s.anchor == anchor);
            if free && (self.direct || anchor != self.root) {
                self.sessions[index].anchor = anchor;
            }
        }
        self.sessions
            .retain(|session| parent_of(session.anchor).is_some());
        self.sessions.len() != before
    }

    /// The processes this tab's sessions are anchored on.
    pub fn anchors(&self) -> Vec<u32> {
        self.sessions.iter().map(|session| session.anchor).collect()
    }

    /// Whether the tab's directly launched Claude Code child is running. A
    /// child that exited also ends protocol-only presence.
    pub fn set_child_running(&mut self, running: bool) {
        self.child_running = running;
        if !running {
            self.protocol = None;
        }
    }

    /// Apply a Program Status Protocol event from this tab's terminal.
    pub fn note_protocol(&mut self, event: ProtocolEvent) {
        match event {
            // The capability probe is not presence and is not tracked.
            ProtocolEvent::Probe => {}
            ProtocolEvent::Status {
                app: ProtocolApp::ClaudeCode,
                state,
                ..
            } => {
                self.status_seen = true;
                self.protocol = Some(state.into());
            }
            ProtocolEvent::Status { .. } => {}
            // A bare clear is only meaningful while a status is live, and ends
            // it exactly as a clear carrying the app does.
            ProtocolEvent::Clear {
                app: None | Some(ProtocolApp::ClaudeCode),
            } => self.protocol = None,
            ProtocolEvent::Clear { .. } => {}
        }
    }

    /// The tab's launch-local shell integration reported the shell prompt:
    /// Claude Code is no longer running through the status protocol alone.
    pub fn note_shell_prompt(&mut self) {
        self.protocol = None;
    }

    /// Apply one frame's terminal reports: the protocol events first, then the
    /// shell-prompt report. The prompt is drawn after Claude Code exits, so
    /// when both arrive in one frame it is the later fact; applying it first
    /// would let a status emitted before the exit outlive it.
    pub fn apply_terminal_reports(
        &mut self,
        events: impl IntoIterator<Item = ProtocolEvent>,
        prompt_reported: bool,
    ) {
        for event in events {
            self.note_protocol(event);
        }
        if prompt_reported {
            self.note_shell_prompt();
        }
    }

    /// Whether Claude Code is present in this tab.
    pub fn present(&self) -> bool {
        (self.direct && self.child_running) || !self.sessions.is_empty() || self.protocol.is_some()
    }

    /// Forget which channels were observed. Called when Claude Code is no
    /// longer present, so the next Claude Code in this tab starts clean.
    pub fn reset_observations(&mut self) {
        self.status_seen = false;
    }

    /// Whether a session-level protocol status is live.
    pub fn protocol_live(&self) -> bool {
        self.protocol.is_some()
    }

    /// Whether at least one session-level status emission arrived.
    pub fn protocol_status_seen(&self) -> bool {
        self.status_seen
    }

    /// Number of live owned sessions.
    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    /// Whether `session` runs under another live session of this tab, as a
    /// `claude -p` started by Claude Code does.
    fn is_nested(&self, session: &Session) -> bool {
        if session.nested {
            return true;
        }
        let Some(position) = session.chain.iter().position(|pid| *pid == session.anchor) else {
            return false;
        };
        session.chain[position + 1..].iter().any(|pid| {
            self.sessions
                .iter()
                .any(|other| other.anchor == *pid && other.anchor != session.anchor)
        })
    }

    /// The tab's current session: the most recent one that does not run under
    /// another session, so a nested `claude -p` never takes the tab over.
    fn latest(&self) -> Option<usize> {
        let pick = |nested: bool| {
            self.sessions
                .iter()
                .enumerate()
                .filter(|(_, session)| self.is_nested(session) == nested)
                .max_by_key(|(_, session)| session.recency)
                .map(|(index, _)| index)
        };
        pick(false).or_else(|| pick(true))
    }

    /// The working directory of the background session attached from the agent
    /// view while one is and a protocol status is live, otherwise of the most
    /// recent live owned session, exactly as reported. Callers validate it
    /// before use.
    pub fn directory(&self) -> Option<String> {
        if !self.sessions.is_empty() && self.protocol.is_some() {
            if let Some(attached) = &self.attached {
                return Some(attached.cwd.clone());
            }
        }
        let session = &self.sessions[self.latest()?];
        (!session.cwd.is_empty()).then(|| session.cwd.clone())
    }

    /// The identifier of the tab's current session.
    pub(crate) fn session_id(&self) -> Option<&str> {
        self.latest().map(|index| self.sessions[index].id.as_str())
    }

    /// The outermost live session that `index` runs under, or `index` itself.
    /// A remote session the server marks nested carries no ancestry here: it
    /// goes with the tab's current session.
    fn lineage_root(&self, index: usize) -> usize {
        let session = &self.sessions[index];
        if let Some(position) = session.chain.iter().position(|pid| *pid == session.anchor) {
            // The chain runs nearest first, so the last match is the outermost.
            if let Some(outer) = session.chain[position + 1..]
                .iter()
                .rev()
                .find_map(|pid| self.sessions.iter().position(|other| other.anchor == *pid))
            {
                return outer;
            }
        }
        if session.nested {
            if let Some(latest) = self
                .latest()
                .filter(|latest| !self.sessions[*latest].nested)
            {
                return latest;
            }
        }
        index
    }

    /// Whether session `inner` runs under session `outer`: `outer`'s process
    /// is an ancestor of `inner`'s, or for a remote session the server marks
    /// nested, `outer` is the lineage it was given.
    fn runs_under(&self, inner: usize, outer: usize, roots: &[usize]) -> bool {
        let session = &self.sessions[inner];
        let anchor = self.sessions[outer].anchor;
        if let Some(position) = session.chain.iter().position(|pid| *pid == session.anchor) {
            if session.chain[position + 1..].contains(&anchor) {
                return true;
            }
        }
        session.nested && !self.sessions[outer].nested && roots[inner] == outer
    }

    /// One status per lineage of live owned sessions, in attachment order of
    /// its outermost session, or exactly one when Claude Code is present only
    /// through a protocol status. Sessions running under another one, such as
    /// a `claude -p` Claude Code starts or the forked session Claude Code's
    /// daemon continues a conversation in, are the same conversation and share
    /// its dot. The protocol status applies to the lineage of the most recent
    /// session; another lineage shows the most urgent hook-derived status
    /// (attention, then busy, then idle) of its sessions, leaving out a session
    /// that a session running under it was active after: the conversation has
    /// moved on, as from the client Claude Code leaves behind when its daemon
    /// takes the conversation over, which never reports again.
    pub fn dots(&self) -> Vec<ClaudeActivity> {
        let Some(latest) = self.latest() else {
            return self.protocol.into_iter().collect();
        };
        let count = self.sessions.len();
        let roots: Vec<usize> = (0..count).map(|index| self.lineage_root(index)).collect();
        let latest_root = roots[latest];
        let superseded = |index: usize| {
            (0..count).any(|other| {
                other != index
                    && roots[other] == roots[index]
                    && self.sessions[other].recency > self.sessions[index].recency
                    && self.runs_under(other, index, &roots)
            })
        };
        let urgency = |activity: ClaudeActivity| match activity {
            ClaudeActivity::Idle => 0,
            ClaudeActivity::Busy => 1,
            ClaudeActivity::Attention => 2,
        };
        (0..count)
            .filter(|index| roots[*index] == *index)
            .map(|root| {
                let hook = (0..count)
                    .filter(|index| roots[*index] == root && !superseded(*index))
                    .map(|index| self.sessions[index].hook)
                    .max_by_key(|activity| urgency(*activity))
                    .unwrap_or(ClaudeActivity::Idle);
                if root == latest_root {
                    self.protocol.unwrap_or(hook)
                } else {
                    hook
                }
            })
            .collect()
    }

    /// Which of [`Self::dots`] is the lineage of the most recent session.
    pub(crate) fn latest_dot(&self) -> Option<usize> {
        let Some(latest) = self.latest() else {
            return self.protocol.map(|_| 0);
        };
        let latest = self.lineage_root(latest);
        Some(
            (0..latest)
                .filter(|index| self.lineage_root(*index) == *index)
                .count(),
        )
    }

    /// The tooltip title: the terminal's window title, read only while a
    /// protocol status is live, then the most recent session's hook title,
    /// then `Claude Code`. Titles are untrusted: sanitized and capped.
    pub fn tooltip_title(&self, window_title: Option<&str>) -> String {
        if self.protocol.is_some() {
            if let Some(title) = window_title {
                let title = sanitize_display(title, MAX_TITLE_CHARS);
                let title = title.trim();
                if !title.is_empty() {
                    return title.to_owned();
                }
            }
        }
        self.latest()
            .map(|index| self.sessions[index].title.as_str())
            .filter(|title| !title.is_empty())
            .map_or_else(|| DEFAULT_TITLE.to_owned(), str::to_owned)
    }
}

impl From<ClaudeActivity> for crate::session_map::SessionActivity {
    fn from(activity: ClaudeActivity) -> Self {
        match activity {
            ClaudeActivity::Idle => Self::Idle,
            ClaudeActivity::Busy => Self::Busy,
            ClaudeActivity::Attention => Self::Attention,
        }
    }
}
