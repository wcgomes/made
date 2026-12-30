//! Preview auto-refresh for external file changes (Phase 2, tasks 2.9-2.10).
//!
//! Watches the open file's parent directory with `notify`, debounces bursts, and
//! re-runs the [`PreviewLoader`] for the current selection. The loader
//! reclassifies text, binary, oversized, deleted, and unreadable files.
//!
//! A refresh knows whether the document it serves has unsaved edits
//! ([`DocumentState`]). For a clean document it reloads. For a dirty one it
//! never hands content back that could replace the edits: it reports whether
//! the file on disk still is what the edits are based on, differs from it, or
//! is gone ([`RefreshOutcome`]).
//!
//! Selection changes are stale-safe:
//!
//! - replacing the selection drops the old watcher and its queued events;
//! - every selection has a [`PreviewSelection`] token containing the root
//!   generation and a monotonically increasing sequence;
//! - [`PreviewRefresher::refresh`] and [`PreviewRefresher::accept`] reject a
//!   result produced for a previous selection or root.
//!
//! Watcher setup is best-effort for a missing/unreadable parent: the selection
//! still works and can be refreshed explicitly, which yields the loader's safe
//! missing/unreadable message.
//!
//! Windows watches a directory through an open handle, and lets nobody rename,
//! move or remove a folder while there is a handle below it. Whoever does that
//! to an entry first takes a [`WatchPause`] for it ([`pause_watches_under`]):
//! every preview watch in the process at or under the entry is released until
//! the pause ends, when it is put back and its file is read again.
//!
//! A directory that is not there when the pause ends, because it was renamed,
//! moved or deleted, may come back: renamed back here or in another tab, or
//! restored by another program. Its watch stays wanted. It is tried again at
//! the end of every pause, and once a second while the owner polls: each try is
//! a short-lived thread that asks whether the directory exists, and only a
//! preview whose directory a pause saw go pays it.

use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use crate::paths::{PathError, PathGuard};
use crate::preview::{Preview, PreviewLoader};
use crate::root_switch::{RootGeneration, StaleGeneration};
use crate::save::FileVersion;
use crate::wake::{Wake, WakeSlot};
use crate::watch::{normalize_event_path, raw_event_channel, start_debounce, try_send_raw_event};

/// Default debounce window for preview changes.
pub const DEFAULT_PREVIEW_DEBOUNCE: Duration = Duration::from_millis(150);

/// Token identifying one preview selection and its root generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PreviewSelection {
    generation: RootGeneration,
    sequence: u64,
}

impl PreviewSelection {
    /// Returns the root generation of the selection.
    #[must_use]
    pub const fn generation(self) -> RootGeneration {
        self.generation
    }

    /// Returns the selection sequence.
    #[must_use]
    pub const fn sequence(self) -> u64 {
        self.sequence
    }

    /// Returns `true` when `self` no longer matches `current`.
    #[must_use]
    pub const fn is_stale(self, current: Self) -> bool {
        !(self.generation.is_current(current.generation) && self.sequence == current.sequence)
    }
}

/// Whether the document being refreshed has unsaved edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentState {
    /// No unsaved edits: the file on disk may replace the document.
    Clean,
    /// Unsaved edits based on the file as `based_on` described it.
    Dirty {
        /// The version the edits started from.
        based_on: FileVersion,
    },
}

/// What a refresh found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshOutcome {
    /// A clean document: the file as it is now, which can be text or a safe
    /// state such as binary or oversized.
    Reloaded(Preview),
    /// The file is missing, unreadable or outside the root. Applies to clean
    /// and dirty documents alike; a dirty document keeps its edits.
    Unavailable(Preview),
    /// A dirty document whose file still holds what the edits are based on.
    Unchanged,
    /// A dirty document whose file changed on disk. The edits are untouched;
    /// `version` describes the file now, or is `None` when it no longer is
    /// editable text.
    DiskChanged {
        /// Version of the changed file.
        version: Option<FileVersion>,
    },
}

impl PreviewLoader {
    /// Reads `path` for a document in `state` at `generation`.
    ///
    /// A result for an older root generation is rejected before any
    /// filesystem access.
    pub fn refresh_document(
        &self,
        path: impl AsRef<Path>,
        generation: RootGeneration,
        state: &DocumentState,
    ) -> Result<RefreshOutcome, StaleGeneration> {
        let preview = self.load_for(path, generation)?;
        if matches!(
            preview,
            Preview::Missing { .. } | Preview::Unreadable { .. } | Preview::Forbidden { .. }
        ) {
            return Ok(RefreshOutcome::Unavailable(preview));
        }
        Ok(match state {
            DocumentState::Clean => RefreshOutcome::Reloaded(preview),
            DocumentState::Dirty { based_on } => match preview.version() {
                Some(version) if version.same_content(based_on) => RefreshOutcome::Unchanged,
                version => RefreshOutcome::DiskChanged {
                    version: version.cloned(),
                },
            },
        })
    }
}

/// Best-effort external-change notification for the active preview selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewRefreshEvent {
    /// Canonical path at selection time.
    pub path: PathBuf,
    /// Root generation at selection time.
    pub generation: RootGeneration,
    /// Selection token at selection time.
    pub selection: PreviewSelection,
}

impl PreviewRefreshEvent {
    /// Returns `true` when this event still belongs to `selection` and its root
    /// generation.
    #[must_use]
    pub fn is_current(&self, selection: PreviewSelection) -> bool {
        self.generation.is_current(selection.generation) && self.selection == selection
    }
}

/// Preview selection/refresh failure.
#[derive(Debug)]
pub enum PreviewError {
    /// The path guard rejected the selected path.
    Path(PathError),
    /// The selection or root changed before a refresh result was applied.
    StaleSelection {
        /// Selection that is current now, if any.
        current: Option<PreviewSelection>,
        /// Selection carried by the rejected result.
        attempted: PreviewSelection,
    },
    /// A preview read carried an older root generation.
    StaleGeneration(StaleGeneration),
    /// A root switch reused or moved back a generation.
    NonMonotonicGeneration {
        /// Current generation.
        current: RootGeneration,
        /// Requested generation.
        requested: RootGeneration,
    },
}

impl fmt::Display for PreviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Path(error) => write!(f, "{error}"),
            Self::StaleSelection { current, attempted } => match current {
                Some(current) => write!(
                    f,
                    "stale preview selection {} (current sequence is {})",
                    attempted.sequence, current.sequence
                ),
                None => write!(
                    f,
                    "stale preview selection {} (no selection is current)",
                    attempted.sequence
                ),
            },
            Self::StaleGeneration(error) => write!(f, "{error}"),
            Self::NonMonotonicGeneration { current, requested } => write!(
                f,
                "root generation {requested} is not newer than current generation {current}"
            ),
        }
    }
}

impl Error for PreviewError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Path(error) => Some(error),
            Self::StaleGeneration(error) => Some(error),
            Self::StaleSelection { .. } | Self::NonMonotonicGeneration { .. } => None,
        }
    }
}

impl From<PathError> for PreviewError {
    fn from(error: PathError) -> Self {
        Self::Path(error)
    }
}

/// Whether an event can change previewable file content. Access-time and
/// metadata-only notifications (notably macOS FSEvents INODE_META_MOD) must
/// not make reading the preview feed its own refresh.
///
/// This intentionally drops permission and attribute changes (chmod, chown,
/// xattr, touch): they can affect whether a file is readable, but never its
/// bytes, so a preview re-read is not required. The tradeoff is that a preview
/// whose file becomes unreadable keeps its current contents until the next
/// content event or explicit refresh.
fn is_content_event(kind: &notify::EventKind) -> bool {
    !matches!(
        kind,
        notify::EventKind::Access(_)
            | notify::EventKind::Modify(notify::event::ModifyKind::Metadata(_))
    )
}

/// Internal debounced signal; the current selection supplies the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RefreshSignal;

struct ActiveSelection {
    selection: PreviewSelection,
    path: PathBuf,
}

/// How long a pause waits for the platform to let go of all it releases.
const RELEASE_LIMIT: Duration = Duration::from_secs(1);

/// How often a lost directory is looked for.
const LOST_RETRY: Duration = Duration::from_secs(1);

/// The running watch of one directory for one file.
struct DirectoryWatch {
    events: Receiver<Vec<RefreshSignal>>,
    _watcher: RecommendedWatcher,
    thread: JoinHandle<()>,
}

impl DirectoryWatch {
    /// Watches the directory of `target`, if it can be watched. The debounce
    /// thread calls `wake` after each batch it queues.
    fn start_with(target: &Path, debounce: Duration, wake: WakeSlot) -> Option<Self> {
        let parent = target.parent().filter(|parent| parent.is_dir())?;
        let (raw_tx, raw_rx, raw_overflow) = raw_event_channel();
        let callback_overflow = Arc::clone(&raw_overflow);
        let mut watcher = notify::recommended_watcher(move |result| {
            try_send_raw_event(&raw_tx, &callback_overflow, result);
        })
        .ok()?;
        watcher.watch(parent, RecursiveMode::NonRecursive).ok()?;

        let target = target.to_path_buf();
        let watched_parent = parent.to_path_buf();
        let (events, thread) = start_debounce(
            raw_rx,
            raw_overflow,
            debounce,
            move |event| {
                if !is_content_event(&event.kind) {
                    // Reading the preview must not feed its own watcher.
                    return Vec::new();
                }
                let relevant = event
                    .paths
                    .iter()
                    .filter_map(|event_path| normalize_event_path(event_path, &watched_parent))
                    .any(|event_path| event_path == target || event_path == watched_parent);
                if relevant {
                    vec![RefreshSignal]
                } else {
                    Vec::new()
                }
            },
            |_| {},
            || RefreshSignal,
            wake,
        );
        Some(Self {
            events,
            _watcher: watcher,
            thread,
        })
    }

    /// Stops watching. The returned thread ends when the platform holds the
    /// directory no more: on Windows the watcher's own thread closes the handle
    /// after the watcher is dropped, and then lets go of the raw event channel,
    /// which ends the debounce thread.
    fn stop(self) -> JoinHandle<()> {
        self.thread
    }
}

/// The watch of one [`PreviewRefresher`], reachable from the registry so that a
/// pause can release it.
struct WatchSlot {
    target: Option<PathBuf>,
    watch: Option<DirectoryWatch>,
    debounce: Duration,
    /// A pause took the watch, or kept it from starting, and it is not back.
    away: bool,
    /// When to look again for the directory that was missing as its pause
    /// ended. It is reported as changed then, and once more when it is back.
    lost: Option<Instant>,
    /// A thread is looking for it.
    looking: bool,
    /// The watch came back: what happened meanwhile was not seen.
    reread: bool,
    wake: WakeSlot,
    released: usize,
    restored: usize,
}

impl WatchSlot {
    fn directory(&self) -> Option<&Path> {
        self.target.as_deref()?.parent()
    }

    fn send_away(&mut self) {
        if !self.away {
            self.away = true;
            self.released += 1;
        }
    }

    /// Takes what a finished try to watch the target came to.
    fn arrive(&mut self, watch: Option<DirectoryWatch>) {
        if self.away {
            if watch.is_some() {
                self.away = false;
                self.lost = None;
                self.restored += 1;
                self.reread = true;
            } else {
                self.reread |= self.lost.is_none();
                self.lost = Some(Instant::now() + LOST_RETRY);
            }
        }
        self.watch = watch;
    }

    /// Whether it is time to look for a lost directory.
    fn is_due(&self) -> bool {
        !self.looking && self.lost.is_some_and(|next| Instant::now() >= next)
    }
}

/// Every preview watch in the process, and the entries they must stay out of.
struct WatchRegistry {
    slots: Vec<Weak<Mutex<WatchSlot>>>,
    paused: Vec<(u64, PathBuf)>,
    next_pause: u64,
}

impl WatchRegistry {
    /// Whether a pause covers `directory`.
    fn covers(&self, directory: &Path) -> bool {
        self.paused
            .iter()
            .any(|(_, entry)| directory.starts_with(entry))
    }

    fn live(&self) -> Vec<Arc<Mutex<WatchSlot>>> {
        self.slots.iter().filter_map(Weak::upgrade).collect()
    }
}

/// Locked before any slot, never after one.
static WATCHES: Mutex<WatchRegistry> = Mutex::new(WatchRegistry {
    slots: Vec::new(),
    paused: Vec::new(),
    next_pause: 0,
});

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Watches the directory of the slot's target, unless a pause covers it.
fn attach(slot: &Arc<Mutex<WatchSlot>>) {
    let wake = lock(slot).wake.clone();
    let started = wake.clone();
    attach_with(slot, move |target, debounce| {
        DirectoryWatch::start_with(target, debounce, started)
    });
    // A watch that came back reports its file as changed on the next poll.
    if lock(slot).reread {
        wake.call();
    }
}

/// [`attach`] with what starts a watch. It is started outside the locks, since
/// that can take a while, and what happened meanwhile decides whether it stays.
fn attach_with(
    slot: &Arc<Mutex<WatchSlot>>,
    start: impl FnOnce(&Path, Duration) -> Option<DirectoryWatch>,
) {
    let (target, debounce) = {
        let registry = lock(&WATCHES);
        let mut state = lock(slot);
        let Some(target) = state.target.clone() else {
            return;
        };
        if state.directory().is_some_and(|dir| registry.covers(dir)) {
            state.send_away();
            return;
        }
        (target, state.debounce)
    };
    let watch = start(&target, debounce);
    let registry = lock(&WATCHES);
    let mut state = lock(slot);
    if state.watch.is_some() || state.target.as_ref() != Some(&target) {
        // Another call was faster; what it did stands.
    } else if state.directory().is_some_and(|dir| registry.covers(dir)) {
        state.send_away();
    } else {
        state.arrive(watch);
    }
}

/// While it lives, no preview of this process watches a directory at or under
/// one entry. When it ends, the released watches are put back and their files
/// are reported as changed once, so that they are read again. One whose
/// directory is not there is put back when it is.
#[must_use = "the watches come back when the pause is dropped"]
#[derive(Debug)]
pub struct WatchPause {
    id: u64,
}

/// Releases every preview watch at or under `entry` and returns once the
/// platform holds nothing there. Waits for a moment: not for a UI thread.
pub fn pause_watches_under(entry: &Path) -> WatchPause {
    // Watched directories are canonical; the entry itself may be a link.
    let entry = match (entry.parent(), entry.file_name()) {
        (Some(parent), Some(name)) => parent
            .canonicalize()
            .map_or_else(|_| entry.to_path_buf(), |parent| parent.join(name)),
        _ => entry.to_path_buf(),
    };
    let mut released = Vec::new();
    let id = {
        let mut registry = lock(&WATCHES);
        let id = registry.next_pause;
        registry.next_pause += 1;
        for slot in registry.live() {
            let mut state = lock(&slot);
            if state
                .directory()
                .is_some_and(|directory| directory.starts_with(&entry))
            {
                if let Some(watch) = state.watch.take() {
                    state.send_away();
                    released.push(watch);
                }
            }
        }
        registry.paused.push((id, entry));
        id
    };
    // All are stopped before any is waited for.
    let stopped: Vec<JoinHandle<()>> = released.into_iter().map(DirectoryWatch::stop).collect();
    wait_for_all(&stopped, RELEASE_LIMIT);
    WatchPause { id }
}

/// Waits until every thread ended, `limit` in all at most.
fn wait_for_all(threads: &[JoinHandle<()>], limit: Duration) {
    let deadline = Instant::now() + limit;
    while threads.iter().any(|thread| !thread.is_finished()) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
}

impl Drop for WatchPause {
    fn drop(&mut self) {
        let slots = {
            let mut registry = lock(&WATCHES);
            registry.paused.retain(|(id, _)| *id != self.id);
            registry.live()
        };
        for slot in slots {
            let away = lock(&slot).away;
            if away {
                attach(&slot);
            }
        }
    }
}

/// The directories at or under `path` that previews of this process watch now.
#[must_use]
pub fn watched_directories_under(path: &Path) -> Vec<PathBuf> {
    lock(&WATCHES)
        .live()
        .iter()
        .filter_map(|slot| {
            let state = lock(slot);
            state.watch.as_ref()?;
            let directory = state.directory()?;
            directory.starts_with(path).then(|| directory.to_path_buf())
        })
        .collect()
}

/// Owns the open preview selection and its debounced file watcher.
///
/// The refresher can be moved to the app thread; `select`, `poll_event`, and
/// `refresh` must be called from that owning thread. `PreviewLoader` clones can
/// be sent to a worker and the result applied with [`PreviewRefresher::accept`].
pub struct PreviewRefresher {
    guard: PathGuard,
    loader: PreviewLoader,
    generation: RootGeneration,
    selection: Option<ActiveSelection>,
    next_sequence: u64,
    debounce: Duration,
    slot: Arc<Mutex<WatchSlot>>,
}

impl PreviewRefresher {
    /// Creates a refresher for `root` with the default debounce window.
    pub fn new(root: impl AsRef<Path>, generation: RootGeneration) -> Result<Self, PathError> {
        Self::with_debounce(root, generation, DEFAULT_PREVIEW_DEBOUNCE)
    }

    /// Creates a refresher with an explicit debounce window.
    pub fn with_debounce(
        root: impl AsRef<Path>,
        generation: RootGeneration,
        debounce: Duration,
    ) -> Result<Self, PathError> {
        let guard = PathGuard::new(root)?;
        Ok(Self::from_guard(guard, generation, debounce))
    }

    /// Creates a refresher from an existing guard.
    #[must_use]
    pub fn from_guard(guard: PathGuard, generation: RootGeneration, debounce: Duration) -> Self {
        let loader = PreviewLoader::from_guard(guard.clone(), generation);
        let slot = Arc::new(Mutex::new(WatchSlot {
            target: None,
            watch: None,
            debounce,
            away: false,
            lost: None,
            looking: false,
            reread: false,
            wake: WakeSlot::default(),
            released: 0,
            restored: 0,
        }));
        let mut registry = lock(&WATCHES);
        registry.slots.retain(|slot| slot.strong_count() > 0);
        registry.slots.push(Arc::downgrade(&slot));
        drop(registry);
        Self {
            guard,
            loader,
            generation,
            selection: None,
            next_sequence: 0,
            debounce,
            slot,
        }
    }

    /// Returns the canonical root.
    #[must_use]
    pub fn root(&self) -> &Path {
        self.guard.root()
    }

    /// Returns the active root generation.
    #[must_use]
    pub const fn generation(&self) -> RootGeneration {
        self.generation
    }

    /// Returns the loader used for refresh reads.
    #[must_use]
    pub fn loader(&self) -> &PreviewLoader {
        &self.loader
    }

    /// Returns the configured debounce window.
    #[must_use]
    pub const fn debounce(&self) -> Duration {
        self.debounce
    }

    /// Returns the current selection token.
    #[must_use]
    pub const fn current_selection(&self) -> Option<PreviewSelection> {
        match &self.selection {
            Some(selection) => Some(selection.selection),
            None => None,
        }
    }

    /// Returns the current selected path.
    #[must_use]
    pub fn current_path(&self) -> Option<&Path> {
        self.selection
            .as_ref()
            .map(|selection| selection.path.as_path())
    }

    /// Returns the directory watched for the current selection now.
    #[must_use]
    pub fn watched_directory(&self) -> Option<PathBuf> {
        let state = lock(&self.slot);
        state.watch.as_ref()?;
        state.directory().map(Path::to_path_buf)
    }

    /// Returns how often a [`WatchPause`] took the watch away, and how often it
    /// was put back, at the same path or at the one selected since.
    #[must_use]
    pub fn watch_pauses(&self) -> (usize, usize) {
        let state = lock(&self.slot);
        (state.released, state.restored)
    }

    /// Returns `true` when `selection` is still current.
    #[must_use]
    pub fn is_current(&self, selection: PreviewSelection) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|active| active.selection == selection)
    }

    /// Selects a path and starts watching its parent directory.
    ///
    /// Missing files are selectable (the loader reports `Missing`), and a
    /// missing/unreadable parent only disables automatic refresh. A path outside
    /// the root is rejected by the guard.
    pub fn select(&mut self, path: impl AsRef<Path>) -> Result<PreviewSelection, PreviewError> {
        self.select_as(path.as_ref(), false)
    }

    fn select_as(
        &mut self,
        path: &Path,
        same_file: bool,
    ) -> Result<PreviewSelection, PreviewError> {
        let path = self.guard.resolve_read_for_create(path)?.path;
        let sequence = self.next_sequence;
        self.next_sequence = self
            .next_sequence
            .checked_add(1)
            .expect("preview selection counter exhausted");
        let selection = PreviewSelection {
            generation: self.generation,
            sequence,
        };
        self.watch(Some(path.clone()), same_file);
        self.selection = Some(ActiveSelection { selection, path });
        Ok(selection)
    }

    /// Selects the new path of the selected file after it was renamed or moved:
    /// what happened to the file while its watch was away is still reported.
    pub fn follow(&mut self, path: impl AsRef<Path>) -> Result<PreviewSelection, PreviewError> {
        self.select_as(path.as_ref(), true)
    }

    /// Clears the selection and stops watching the old path.
    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.watch(None, false);
    }

    /// Watches the directory of `target` in place of the one watched so far.
    /// The same file at another path comes back from a pause; another file has
    /// nothing to come back from.
    fn watch(&self, target: Option<PathBuf>, same_file: bool) {
        let old = {
            let mut state = lock(&self.slot);
            state.away &= same_file;
            state.lost = None;
            state.target = target;
            state.reread = false;
            state.watch.take()
        };
        drop(old);
        attach(&self.slot);
    }

    /// Switches to a new root and generation, invalidating the old selection.
    ///
    /// The generation must be strictly greater than the current one. A stale
    /// load from the old selection is rejected even if the sequence counter
    /// later reaches the same value.
    pub fn switch_root(
        &mut self,
        root: impl AsRef<Path>,
        generation: RootGeneration,
    ) -> Result<(), PreviewError> {
        if !self.generation.is_stale(generation) {
            return Err(PreviewError::NonMonotonicGeneration {
                current: self.generation,
                requested: generation,
            });
        }
        let guard = PathGuard::new(root)?;
        self.loader = PreviewLoader::from_guard(guard.clone(), generation);
        self.guard = guard;
        self.generation = generation;
        self.clear_selection();
        Ok(())
    }

    /// Calls `wake` after the watch queues a change for [`Self::poll_event`]
    /// and after a watch that was lost or paused came back. Replaces any
    /// earlier callback.
    pub fn set_wake(&mut self, wake: Wake) {
        lock(&self.slot).wake.set(wake);
    }

    /// Returns the next debounced change for the current selection.
    ///
    /// Events for an old selection never reach this method because replacing
    /// the selection drops the old receiver; a defensive generation/token check
    /// also discards stale queued events.
    pub fn poll_event(&mut self) -> Option<PreviewRefreshEvent> {
        let active = self.selection.as_ref()?;
        let mut state = lock(&self.slot);
        if state.is_due() {
            state.lost = Some(Instant::now() + LOST_RETRY);
            let slot = Arc::clone(&self.slot);
            state.looking = thread::Builder::new()
                .name("made-preview-watch".to_owned())
                .spawn(move || {
                    attach(&slot);
                    lock(&slot).looking = false;
                })
                .is_ok();
        }
        let mut changed = std::mem::take(&mut state.reread);
        if let Some(watch) = &state.watch {
            while let Ok(batch) = watch.events.try_recv() {
                if !batch.is_empty() {
                    changed = true;
                }
            }
        }
        drop(state);
        if !changed {
            return None;
        }

        let event = PreviewRefreshEvent {
            path: active.path.clone(),
            generation: active.selection.generation,
            selection: active.selection,
        };
        if self.is_current(event.selection) {
            Some(event)
        } else {
            None
        }
    }

    /// Waits for a refresh event, intended for tests and background consumers.
    pub fn wait_for_event(&mut self, timeout: Duration) -> Option<PreviewRefreshEvent> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(event) = self.poll_event() {
                return Some(event);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Reloads the current selection and returns the new safe preview.
    ///
    /// Returns [`PreviewError::StaleSelection`] if the selection changed since
    /// the token was issued, including after the read completes.
    pub fn refresh(&self, selection: PreviewSelection) -> Result<Preview, PreviewError> {
        if !self.is_current(selection) {
            return Err(PreviewError::StaleSelection {
                current: self.current_selection(),
                attempted: selection,
            });
        }
        let Some(active) = self.selection.as_ref() else {
            return Err(PreviewError::StaleSelection {
                current: None,
                attempted: selection,
            });
        };
        let path = active.path.clone();

        let preview = self
            .loader
            .load_for(&path, selection.generation)
            .map_err(PreviewError::StaleGeneration)?;

        if !self.is_current(selection) {
            return Err(PreviewError::StaleSelection {
                current: self.current_selection(),
                attempted: selection,
            });
        }
        Ok(preview)
    }

    /// Refreshes the current selection for a document in `state`.
    ///
    /// Returns [`PreviewError::StaleSelection`] if the selection changed since
    /// the token was issued, including after the read completes.
    pub fn refresh_document(
        &self,
        selection: PreviewSelection,
        state: &DocumentState,
    ) -> Result<RefreshOutcome, PreviewError> {
        if !self.is_current(selection) {
            return Err(PreviewError::StaleSelection {
                current: self.current_selection(),
                attempted: selection,
            });
        }
        let Some(active) = self.selection.as_ref() else {
            return Err(PreviewError::StaleSelection {
                current: None,
                attempted: selection,
            });
        };
        let outcome = self
            .loader
            .refresh_document(&active.path, selection.generation, state)
            .map_err(PreviewError::StaleGeneration)?;
        if !self.is_current(selection) {
            return Err(PreviewError::StaleSelection {
                current: self.current_selection(),
                attempted: selection,
            });
        }
        Ok(outcome)
    }

    /// Validates an off-thread refresh result before it is displayed.
    pub fn accept(
        &self,
        selection: PreviewSelection,
        preview: Preview,
    ) -> Result<Preview, PreviewError> {
        if self.is_current(selection) {
            Ok(preview)
        } else {
            Err(PreviewError::StaleSelection {
                current: self.current_selection(),
                attempted: selection,
            })
        }
    }

    /// Polls for one change and reloads the current preview.
    ///
    /// Returns `Ok(None)` when nothing changed. UI code can instead poll the
    /// event and perform the read on a worker.
    pub fn poll_refresh(&mut self) -> Result<Option<Preview>, PreviewError> {
        let Some(event) = self.poll_event() else {
            return Ok(None);
        };
        self.refresh(event.selection).map(Some)
    }
}

/// Convenience alias matching the module name.
pub type PreviewRefresh = PreviewRefresher;

#[cfg(test)]
mod tests {
    use super::{
        attach, attach_with, is_content_event, lock, pause_watches_under, wait_for_all,
        DirectoryWatch, PreviewRefresher,
    };
    use crate::root_switch::RootGeneration;
    use notify::event::{AccessKind, AccessMode, MetadataKind, ModifyKind};
    use notify::EventKind;
    use std::fs;

    /// A refresher whose watch of `a/f.txt` is about to start, and its root.
    fn unwatched(temp: &tempfile::TempDir) -> (PreviewRefresher, std::path::PathBuf) {
        let root = temp.path().canonicalize().unwrap();
        for folder in ["a", "b"] {
            fs::create_dir(root.join(folder)).unwrap();
            fs::write(root.join(folder).join("f.txt"), "x").unwrap();
        }
        let mut refresher = PreviewRefresher::new(&root, RootGeneration::INITIAL).unwrap();
        refresher.select(root.join("a/f.txt")).unwrap();
        drop(lock(&refresher.slot).watch.take());
        (refresher, root)
    }

    #[test]
    fn a_pause_that_begins_while_a_watch_starts_keeps_it_away_until_it_ends() {
        let temp = tempfile::tempdir().unwrap();
        let (refresher, root) = unwatched(&temp);
        let mut pause = None;
        attach_with(&refresher.slot, |target, debounce| {
            let watch =
                DirectoryWatch::start_with(target, debounce, crate::wake::WakeSlot::default());
            pause = Some(pause_watches_under(&root.join("a")));
            watch
        });
        assert_eq!(refresher.watched_directory(), None);
        drop(pause);
        assert_eq!(refresher.watched_directory(), Some(root.join("a")));
        assert_eq!(refresher.watch_pauses(), (1, 1));
    }

    #[test]
    fn a_selection_that_changes_while_a_watch_starts_is_not_watched_at_the_old_place() {
        let temp = tempfile::tempdir().unwrap();
        let (mut refresher, root) = unwatched(&temp);
        let slot = std::sync::Arc::clone(&refresher.slot);
        attach_with(&slot, |target, debounce| {
            let watch =
                DirectoryWatch::start_with(target, debounce, crate::wake::WakeSlot::default());
            refresher.select(root.join("b/f.txt")).unwrap();
            // As when the platform has no watch for the new place.
            drop(lock(&slot).watch.take());
            watch
        });
        assert!(lock(&slot).watch.is_none(), "a watch of `a` for `b/f.txt`");
        // A cleared selection neither.
        attach_with(&slot, |target, debounce| {
            let watch =
                DirectoryWatch::start_with(target, debounce, crate::wake::WakeSlot::default());
            refresher.clear_selection();
            watch
        });
        assert!(lock(&slot).watch.is_none());
    }

    #[test]
    fn several_watches_are_waited_for_together() {
        use std::time::{Duration, Instant};

        let (hold, held) = std::sync::mpsc::channel::<()>();
        let held = std::sync::Arc::new(std::sync::Mutex::new(held));
        let mut threads: Vec<_> = (0..20)
            .map(|_| {
                let held = std::sync::Arc::clone(&held);
                std::thread::spawn(move || {
                    let _ = lock(&held).recv();
                })
            })
            .collect();
        // Some end, in whatever order; the others are not waited for twice.
        threads.push(std::thread::spawn(|| {}));
        let started = Instant::now();
        wait_for_all(&threads, Duration::from_millis(250));
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(250), "{waited:?}");
        assert!(waited < Duration::from_millis(2500), "{waited:?}");
        drop(hold);
        wait_for_all(&threads, Duration::from_secs(60));
        assert!(threads.iter().all(std::thread::JoinHandle::is_finished));
    }

    #[test]
    fn the_first_of_two_watches_that_start_at_once_stays() {
        let temp = tempfile::tempdir().unwrap();
        let (refresher, root) = unwatched(&temp);
        drop(pause_watches_under(&root.join("b")));
        lock(&refresher.slot).send_away();
        attach_with(&refresher.slot, |_, _| {
            attach(&refresher.slot);
            None
        });
        assert_eq!(refresher.watched_directory(), Some(root.join("a")));
        assert_eq!(refresher.watch_pauses(), (1, 1));
    }

    #[test]
    fn access_and_metadata_events_are_not_content_changes() {
        assert!(!is_content_event(&EventKind::Access(AccessKind::Close(
            AccessMode::Read
        ))));
        assert!(!is_content_event(&EventKind::Modify(ModifyKind::Metadata(
            MetadataKind::Any
        ))));
        assert!(!is_content_event(&EventKind::Modify(ModifyKind::Metadata(
            MetadataKind::AccessTime
        ))));
    }

    #[test]
    fn create_remove_and_data_changes_are_content_changes() {
        assert!(is_content_event(&EventKind::Create(
            notify::event::CreateKind::File
        )));
        assert!(is_content_event(&EventKind::Remove(
            notify::event::RemoveKind::File
        )));
        assert!(is_content_event(&EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Content
        ))));
    }
}
