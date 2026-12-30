//! Server-side filesystem authority. All content reads reuse the local guards.
use crate::{
    git::{refs_directory, resolve_git_dirs, GitDirs, GitRunner},
    git_diff::{DiffRequest, DiffText},
    protocol::*,
    supervisor::{Bell, RingOnDrop},
};
use made_explorer::{
    file_ops::{FileOpDone, FileOpError, FileOps, NameRules},
    media::{MediaLoad, MediaLoader},
    paths::{PathError, PathGuard},
    permanent_delete::{PermanentDelete, PermanentDeleteError},
    preview::{Preview, PreviewLoader},
    root_switch::RootGeneration,
    save::{DiskState, SaveError},
    tree::{DirListing, EntryKind as TreeKind},
    watch::{FsWatcher, WatchEvent, WatchEventKind},
    Wake,
};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// These lossless native conversions are platform capabilities, not display conversions.
pub fn native(path: &RemotePath) -> Result<PathBuf, ErrorCode> {
    made_platform::remote_path_from_bytes(path.as_bytes()).map_err(|_| ErrorCode::Unsupported)
}
pub fn remote(path: &Path) -> Result<RemotePath, ErrorCode> {
    RemotePath::new(made_platform::remote_path_bytes(path).map_err(|_| ErrorCode::Unsupported)?)
        .map_err(|_| ErrorCode::InvalidRequest)
}

/// The supported-TUI root folders on this server user's home, canonical and
/// bounded for `Capabilities.tui_roots`. A TUI names its files under the home
/// as spelled, so with a home reached through a symlink each folder in it is
/// told in that spelling too.
pub fn tui_read_roots(home: &Path, environment: &made_platform::Environment) -> Vec<RemotePath> {
    let mut roots = made_platform::tui_data_roots(home, environment);
    if let Some(canonical) = std::fs::canonicalize(home)
        .ok()
        .filter(|canonical| canonical != home)
    {
        let spelled: Vec<_> = roots
            .iter()
            .filter_map(|root| Some(home.join(root.strip_prefix(&canonical).ok()?)))
            .collect();
        roots.extend(spelled);
    }
    roots
        .into_iter()
        .filter_map(|path| remote(&path).ok())
        .take(16)
        .collect()
}

/// One directory subscription made with `WatchDir`.
struct DirWatch {
    /// Identifies this subscription across a release and re-request of the
    /// same path, so a late registration result never lands on a newer entry.
    serial: u64,
    /// The spelling the client asked for, which events are reported under.
    requested: RemotePath,
    canonical: PathBuf,
    /// The request a pending registration is answered under, then the id
    /// pushes ride.
    request: u64,
    /// When the directory had last changed as it was asked for.
    modified: Option<std::time::SystemTime>,
    /// The platform watch is established. Until then the subscription only
    /// holds its place in the table.
    live: bool,
    /// The watched directory itself was removed or renamed away (replaced by
    /// `rm -rf` and `mkdir`, a checkout, `cargo clean`): the platform dropped
    /// the watch with the inode, and it is armed again once a directory is
    /// back at the path.
    dead: bool,
    /// A re-arm registration is in flight.
    rearming: bool,
    /// A failed re-arm is not tried again before this.
    retry_at: Option<Instant>,
}

/// The repository metadata watched on behalf of the root's subscription.
struct GitWatch {
    request: u64,
    dirs: GitDirs,
    /// Every path registered for it, released together.
    paths: Vec<PathBuf>,
    /// The registration completed.
    ready: bool,
}

/// What a platform registration was for, to apply its outcome.
enum Ticket {
    Dir(u64),
    Rearm(u64),
    Git,
    Unwatch,
}

enum Command {
    /// Subscribe to all of `paths` in one platform operation.
    Watch {
        ticket: u64,
        paths: Vec<(PathBuf, bool)>,
    },
    Unwatch {
        ticket: u64,
        path: PathBuf,
    },
}

/// Every `WatchDir` subscription of the tab. One platform watcher (one
/// `inotify` instance) serves all of them, and it lives on its own thread:
/// establishing or releasing a platform watch can take seconds (macOS
/// FSEvents restarts its stream for each one), and the supervisor loop that
/// relays the terminal must never wait for that. Registrations complete
/// asynchronously (`Filesystem::poll_watch_results`).
struct DirWatches {
    commands: mpsc::Sender<Command>,
    /// Rung after each command, and when `commands` closes (declared after
    /// it, so the thread finds the channel closed).
    queued: RingOnDrop,
    events: mpsc::Receiver<Vec<WatchEvent>>,
    done: mpsc::Receiver<(u64, Result<(), ErrorCode>)>,
    tickets: Vec<(u64, Ticket)>,
    next_ticket: u64,
    next_serial: u64,
    dirs: Vec<DirWatch>,
    git: Option<GitWatch>,
    /// How many subscriptions (directories, Git metadata) hold each platform
    /// watch: the platform watch is released with its last holder, so
    /// unwatching an expanded `.git` cannot end the Git watch.
    holders: HashMap<PathBuf, usize>,
    /// Events inside a platform stream restart may have been lost: report
    /// every live directory (and Git) once.
    rescan: bool,
    rearm_checked: Instant,
}

/// How a `WatchDir` request stands when `watch_dir` returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchOutcome {
    /// Already subscribed; the acknowledgement can be sent now.
    Live,
    /// Being established; `poll_watch_results` reports it.
    Pending,
}

/// Entries of the Git directories that change what status reports.
const GIT_STATE_FILES: [&str; 7] = [
    "HEAD",
    "index",
    "packed-refs",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "REBASE_HEAD",
];
/// Backends that restart their platform stream for every watch they add or
/// drop (macOS FSEvents) lose events in the gap; the server reports every live
/// directory again after each such operation.
const RESTARTS_STREAM: bool = made_platform::WATCH_BACKEND_RESTARTS_STREAM;
/// How often directories that were replaced are looked for again.
const REARM_INTERVAL: Duration = Duration::from_millis(500);
/// A re-arm that failed waits this long before it is tried again.
const REARM_RETRY: Duration = Duration::from_secs(3);
/// Most distinct paths one directory reports per poll; a burst past it is
/// reported as the directory itself. With `MAX_DIR_WATCHES` directories one
/// poll stays far below the client's queued-reply bound.
const MAX_PUSHED_PATHS: usize = 4;

pub struct Filesystem {
    guard: PathGuard,
    generation: u64,
    watcher: Option<(RemotePath, FsWatcher)>,
    /// The root this tab just left, held only until the client says whether a
    /// document stays open under it (see `retain_root`); it takes no save.
    leaving: Option<(u64, PathGuard)>,
    /// The one root a document kept open across a root change belongs to: held
    /// until the client releases it or the tab ends, however often the root
    /// changes meanwhile. It and the current root are the only roots a save
    /// may name.
    pinned: Option<(u64, PathGuard)>,
    watches: Option<DirWatches>,
    dir_watch_limit: usize,
    /// Called after a watcher queues something for `poll_change`,
    /// `poll_watch_results` or `poll_changes`.
    wake: Option<Wake>,
}
impl Filesystem {
    pub fn new(root: &RemotePath, generation: u64) -> Result<Self, ErrorCode> {
        if generation == 0 {
            return Err(ErrorCode::InvalidRequest);
        }
        Ok(Self {
            guard: PathGuard::new(native(root)?).map_err(|_| ErrorCode::Unavailable)?,
            generation,
            watcher: None,
            leaving: None,
            pinned: None,
            watches: None,
            dir_watch_limit: MAX_DIR_WATCHES,
            wake: None,
        })
    }
    /// Call `wake` after any watcher of this filesystem queues an event or a
    /// registration outcome.
    pub fn with_wake(mut self, wake: Wake) -> Self {
        self.wake = Some(wake);
        self
    }
    /// Lower the number of `WatchDir` subscriptions held (never above
    /// `MAX_DIR_WATCHES`).
    pub fn with_dir_watch_limit(mut self, limit: usize) -> Self {
        self.dir_watch_limit = limit.min(MAX_DIR_WATCHES);
        self
    }
    pub fn root(&self) -> &Path {
        self.guard.root()
    }
    /// What a worker thread needs to answer one request under the current
    /// root: the guard and generation, with no watcher and no kept roots.
    pub fn worker_view(&self) -> Self {
        Self {
            guard: self.guard.clone(),
            generation: self.generation,
            watcher: None,
            leaving: None,
            pinned: None,
            watches: None,
            dir_watch_limit: self.dir_watch_limit,
            wake: None,
        }
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn check(&self, generation: u64) -> Result<(), ErrorCode> {
        if generation == self.generation {
            Ok(())
        } else {
            Err(ErrorCode::Stale)
        }
    }
    /// Root transitions require an authenticated owning-tab selection/report.
    /// No file read API grants a root implicitly.
    pub fn select(&mut self, path: &RemotePath) -> Result<Operation, ErrorCode> {
        let guard = PathGuard::new(native(path)?).map_err(|_| ErrorCode::Unavailable)?;
        let next = self.generation.checked_add(1).ok_or(ErrorCode::Limit)?;
        let canonical = remote(guard.root())?;
        let previous = std::mem::replace(&mut self.guard, guard);
        self.leaving = Some((self.generation, previous));
        self.generation = next;
        self.watcher = None;
        self.watches = None;
        Ok(Operation::RootResult {
            requested: path.clone(),
            path: canonical,
            generation: next,
        })
    }
    pub fn validate_root(&self, path: &RemotePath) -> Result<Operation, ErrorCode> {
        let guard = PathGuard::new(native(path)?).map_err(|_| ErrorCode::Unavailable)?;
        Ok(Operation::RootResult {
            requested: path.clone(),
            path: remote(guard.root())?,
            generation: self.generation,
        })
    }
    pub fn list(&self, path: &RemotePath) -> Result<Vec<Operation>, ErrorCode> {
        let listing = DirListing::load(
            &self.guard,
            native(path)?,
            RootGeneration::new(self.generation),
        )
        .map_err(|_| ErrorCode::Unauthorized)?;
        if listing.error.is_some() {
            return Err(ErrorCode::Unavailable);
        }
        let mut entries = Vec::with_capacity(listing.entries.len().min(MAX_DIRECTORY_ENTRIES));
        for entry in listing.entries {
            // Synthetic truncation/error rows do not have a usable wire path.
            if entry.kind == TreeKind::Error {
                continue;
            }
            let name = entry.path.file_name().ok_or(ErrorCode::InvalidRequest)?;
            // Preserve the requested spelling (a guarded in-root symlink parent
            // may canonicalize differently), never reconstruct from display name.
            let exact = native(path)?.join(name);
            entries.push(DirectoryEntry {
                path: remote(&exact)?,
                kind: match entry.kind {
                    TreeKind::Directory => EntryKind::Directory,
                    TreeKind::File => EntryKind::File,
                    TreeKind::Symlink => EntryKind::Symlink,
                    TreeKind::Other | TreeKind::Error => EntryKind::Other,
                },
            });
        }
        // Worst-case byte paths expand to JSON arrays; 128 entries alone is not
        // a safe frame bound. Eight max-sized paths fit the 256 KiB frame cap.
        let batches: Vec<_> = entries.chunks(8).collect();
        if batches.is_empty() {
            return Ok(vec![Operation::Listed {
                path: path.clone(),
                entries: vec![],
                truncated: listing.truncated,
                done: true,
            }]);
        }
        Ok(batches
            .iter()
            .enumerate()
            .map(|(i, batch)| {
                let done = i + 1 == batches.len();
                // The client rejects `truncated` on a non-final frame.
                Operation::Listed {
                    path: path.clone(),
                    entries: batch.to_vec(),
                    truncated: listing.truncated && done,
                    done,
                }
            })
            .collect())
    }
    pub fn preview(&self, path: &RemotePath) -> Result<Vec<Operation>, ErrorCode> {
        self.preview_with_grant(path, None)
    }

    pub fn preview_with_grant(
        &self,
        path: &RemotePath,
        grant: Option<&RemotePath>,
    ) -> Result<Vec<Operation>, ErrorCode> {
        let loaded = self.load_text(path, grant)?;
        let text = loaded.text.as_str();
        let mut result = Vec::new();
        for (start, end) in text_chunks(text) {
            result.push(preview_result(
                path,
                loaded.kind,
                start as u64,
                &text.as_bytes()[start..end],
                end == text.len(),
            )?);
        }
        if result.is_empty() {
            result.push(preview_result(path, loaded.kind, 0, &[], true)?);
        }
        Ok(result)
    }
    /// Read a document for editing: the preview's text plus the version the
    /// server stamped on the bytes it read and whether the file is writable.
    pub fn document(&self, path: &RemotePath) -> Result<Vec<Operation>, ErrorCode> {
        self.document_with_grant(path, None)
    }

    pub fn document_with_grant(
        &self,
        path: &RemotePath,
        grant: Option<&RemotePath>,
    ) -> Result<Vec<Operation>, ErrorCode> {
        let loaded = self.load_text(path, grant)?;
        let text = loaded.text.as_str();
        let frame = |offset: usize, end: usize, done: bool| -> Result<Operation, ErrorCode> {
            Ok(Operation::DocumentResult {
                path: path.clone(),
                kind: loaded.kind,
                version: loaded.version,
                writable: loaded.writable,
                offset: offset as u64,
                data: Chunk::new(text.as_bytes()[offset..end].to_vec())
                    .map_err(|_| ErrorCode::Limit)?,
                done,
            })
        };
        let mut result = Vec::new();
        for (start, end) in text_chunks(text) {
            result.push(frame(start, end, end == text.len())?);
        }
        if result.is_empty() {
            result.push(frame(0, 0, true)?);
        }
        Ok(result)
    }
    fn read_guard(&self, grant: Option<&RemotePath>) -> Result<PathGuard, ErrorCode> {
        let guard = self.guard.detached();
        if let Some(folder) = grant {
            guard
                .add_read_root(native(folder)?)
                .map_err(|_| ErrorCode::Unauthorized)?;
        }
        Ok(guard)
    }

    fn load_text(
        &self,
        path: &RemotePath,
        grant: Option<&RemotePath>,
    ) -> Result<LoadedText, ErrorCode> {
        let native = native(path)?;
        let guard = self.read_guard(grant)?;
        let plain = |kind| LoadedText {
            kind,
            text: String::new(),
            version: None,
            writable: false,
        };
        // Keep missing classification in PreviewLoader, but never open a special entry.
        if let Ok(target) = guard.resolve_read_existing(&native) {
            if std::fs::metadata(target.path).is_ok_and(|m| !m.is_file()) {
                return Ok(plain(PreviewKind::NotRegular));
            }
        }
        let preview =
            PreviewLoader::from_guard(guard, RootGeneration::new(self.generation)).load(native);
        let kind = match &preview {
            Preview::Text { .. } => PreviewKind::Text,
            Preview::Binary { .. } => PreviewKind::Binary,
            Preview::TooLarge { .. } => PreviewKind::TooLarge,
            Preview::InvalidUtf8 { .. } => PreviewKind::InvalidUtf8,
            Preview::Missing { .. } => PreviewKind::Missing,
            Preview::Unreadable { .. } => PreviewKind::Unreadable,
            Preview::Forbidden { .. } => return Err(ErrorCode::Unauthorized),
        };
        Ok(LoadedText {
            kind,
            text: preview.text().unwrap_or("").to_owned(),
            version: preview.version().map(FileVersionWire::from_version),
            writable: preview.is_writable(),
        })
    }
    /// Read image, SVG or font bytes under the media cap. Only the extension
    /// classification and the size cap run here: decoding stays on the client.
    pub fn media(&self, path: &RemotePath) -> Result<Vec<Operation>, ErrorCode> {
        self.media_with_grant(path, None)
    }

    pub fn media_with_grant(
        &self,
        path: &RemotePath,
        grant: Option<&RemotePath>,
    ) -> Result<Vec<Operation>, ErrorCode> {
        let native = native(path)?;
        let guard = self.read_guard(grant)?;
        let (state, size, bytes) = if guard
            .resolve_read_existing(&native)
            .is_ok_and(|target| std::fs::metadata(target.path).is_ok_and(|m| !m.is_file()))
        {
            (MediaState::NotRegular, 0, Vec::new())
        } else {
            match MediaLoader::from_guard(guard, RootGeneration::new(self.generation)).load(native)
            {
                MediaLoad::Loaded(file) => (MediaState::Loaded, file.size, file.bytes),
                MediaLoad::NotMedia { .. } => (MediaState::NotMedia, 0, Vec::new()),
                MediaLoad::TooLarge { size, .. } => (MediaState::TooLarge, size, Vec::new()),
                MediaLoad::Missing { .. } => (MediaState::Missing, 0, Vec::new()),
                MediaLoad::Unreadable { .. } => (MediaState::Unreadable, 0, Vec::new()),
                MediaLoad::Forbidden { .. } => return Err(ErrorCode::Unauthorized),
            }
        };
        chunked(&bytes, |offset, data, done| Operation::MediaResult {
            path: path.clone(),
            state,
            size,
            offset,
            data,
            done,
        })
    }

    /// Read the local image `target` of a rendered `document` under the media
    /// cap, inside the current root or the pinned owning root. Its name decides
    /// nothing: the client recognizes it by its content.
    pub fn document_image(
        &self,
        document: &RemotePath,
        target: &LinkBytes,
        owner: Option<&OwningRoot>,
    ) -> Result<Vec<Operation>, ErrorCode> {
        self.document_image_with_grant(document, target, owner, None)
    }

    pub fn document_image_with_grant(
        &self,
        document: &RemotePath,
        target: &LinkBytes,
        owner: Option<&OwningRoot>,
        grant: Option<&RemotePath>,
    ) -> Result<Vec<Operation>, ErrorCode> {
        let (guard, root) = self.document_root(document, owner, grant)?;
        let (state, size, bytes) = match target_of(&guard, &root, grant, document, target) {
            Ok((_, canonical)) => read_image(&canonical),
            Err(LinkAnswer::OutsideRoot) => return Err(ErrorCode::Unauthorized),
            Err(LinkAnswer::Missing) => (MediaState::Missing, 0, Vec::new()),
            Err(_) => (MediaState::Unreadable, 0, Vec::new()),
        };
        chunked(&bytes, |offset, data, done| {
            Operation::DocumentImageResult {
                document: document.clone(),
                target: target.clone(),
                state,
                size,
                offset,
                data,
                done,
            }
        })
    }

    /// What the relative link `target` of `document` leads to, inside the
    /// current root or the pinned owning root. Nothing is opened or listed.
    pub fn resolve_link(
        &self,
        document: &RemotePath,
        target: &LinkBytes,
        owner: Option<&OwningRoot>,
    ) -> Result<Operation, ErrorCode> {
        self.resolve_link_with_grant(document, target, owner, None)
    }

    pub fn resolve_link_with_grant(
        &self,
        document: &RemotePath,
        target: &LinkBytes,
        owner: Option<&OwningRoot>,
        grant: Option<&RemotePath>,
    ) -> Result<Operation, ErrorCode> {
        let (guard, root) = self.document_root(document, owner, grant)?;
        let answer = match target_of(&guard, &root, grant, document, target) {
            Ok((path, canonical)) => match std::fs::metadata(canonical) {
                Ok(metadata) if metadata.is_dir() => LinkAnswer::Folder { path },
                Ok(metadata) if metadata.is_file() => LinkAnswer::File { path },
                _ => LinkAnswer::Unsupported,
            },
            Err(refused) => refused,
        };
        Ok(Operation::LinkResolved {
            document: document.clone(),
            target: target.clone(),
            answer,
        })
    }

    /// The root a rendered document is confined to, which it is inside of.
    /// With an explicit outside grant the document may be inside that folder
    /// as well, read-only.
    fn document_root(
        &self,
        document: &RemotePath,
        owner: Option<&OwningRoot>,
        grant: Option<&RemotePath>,
    ) -> Result<(PathGuard, RemotePath), ErrorCode> {
        let guard = self.guard_for(owner)?.detached();
        let root = remote(guard.root())?;
        if let Some(folder) = grant {
            guard
                .add_read_root(native(folder)?)
                .map_err(|_| ErrorCode::Unauthorized)?;
        }
        let inside = document != &root
            && (document.is_within(&root)
                || grant.is_some_and(|folder| document.is_within(folder)));
        if !inside {
            return Err(ErrorCode::Unauthorized);
        }
        Ok((guard, root))
    }

    /// The guard of the root a save, or what a rendered document reads, is
    /// confined to: the current root, or the one pinned for a document kept
    /// open. Any other root is refused.
    fn guard_for(&self, owner: Option<&OwningRoot>) -> Result<&PathGuard, ErrorCode> {
        let Some(owner) = owner else {
            return Ok(&self.guard);
        };
        let names = |generation: u64, guard: &PathGuard| {
            generation == owner.generation
                && remote(guard.root()).is_ok_and(|root| root == owner.path)
        };
        if names(self.generation, &self.guard) {
            return Ok(&self.guard);
        }
        self.pinned
            .as_ref()
            .filter(|(generation, guard)| names(*generation, guard))
            .map(|(_, guard)| guard)
            .ok_or(ErrorCode::Unauthorized)
    }

    /// Keep the root `owner` names, which the tab is leaving or has just left,
    /// for the document that stays open under it. At most one root is kept: a
    /// new pin replaces the old one. Only the root just left or the current
    /// root can be pinned.
    pub fn retain_root(&mut self, owner: &OwningRoot) -> Result<(), ErrorCode> {
        let names = |generation: u64, guard: &PathGuard| {
            generation == owner.generation
                && remote(guard.root()).is_ok_and(|root| root == owner.path)
        };
        // Already held: declaring a root again changes nothing.
        if self
            .pinned
            .as_ref()
            .is_some_and(|(generation, guard)| names(*generation, guard))
        {
            return Ok(());
        }
        let found = if names(self.generation, &self.guard) {
            Some((self.generation, self.guard.clone()))
        } else {
            self.leaving
                .as_ref()
                .filter(|(generation, guard)| names(*generation, guard))
                .cloned()
        };
        self.pinned = Some(found.ok_or(ErrorCode::Unauthorized)?);
        Ok(())
    }

    /// Drop the pinned root.
    pub fn release_root(&mut self) {
        self.pinned = None;
    }

    /// Save a completed upload: the server compares the file with the version
    /// the document was based on and writes in one step, so the check and the
    /// write are not split by a round trip. Never replayed: a save that did
    /// not complete is dropped with its connection.
    pub fn save(&self, save: &PendingSave) -> SaveWire {
        let Ok(guard) = self.guard_for(save.owner.as_ref()) else {
            return SaveWire::Failed {
                reason: SaveFailure::Unauthorized,
            };
        };
        let Ok(path) = native(&save.path) else {
            return SaveWire::Failed {
                reason: SaveFailure::OutsideRoot,
            };
        };
        match made_explorer::save::save_file(
            guard,
            &path,
            &save.bytes,
            &save.expected.to_version(),
            save.overwrite,
        ) {
            Ok(saved) => SaveWire::Saved {
                version: FileVersionWire::from_version(&saved.version),
                recreated: saved.recreated,
            },
            Err(SaveError::Conflict(disk)) => SaveWire::Conflict {
                disk: match disk {
                    DiskState::Missing => DiskWire::Missing,
                    DiskState::Unreadable(_) => DiskWire::Unreadable,
                    DiskState::Changed | DiskState::Unchanged => DiskWire::Changed,
                },
            },
            Err(error) => SaveWire::Failed {
                reason: match error {
                    SaveError::TooLarge { .. } => SaveFailure::TooLarge,
                    SaveError::Path(PathError::OutsideRoot { .. }) => SaveFailure::OutsideRoot,
                    SaveError::Path(PathError::NotFound { .. }) | SaveError::FolderMissing(_) => {
                        SaveFailure::FolderMissing
                    }
                    SaveError::NotRegularFile(_) => SaveFailure::NotRegular,
                    SaveError::ReadOnly(_) => SaveFailure::ReadOnly,
                    SaveError::Path(_) | SaveError::Io { .. } | SaveError::Stale(_) => {
                        SaveFailure::Io
                    }
                    SaveError::Conflict(_) => SaveFailure::Io,
                },
            },
        }
    }

    fn file_ops(&self) -> FileOps {
        // A POSIX server: only the separator and NUL are special.
        FileOps::new(
            self.guard.clone(),
            RootGeneration::new(self.generation),
            NameRules::Posix,
        )
    }

    /// A reply names the paths the client asked about, not the canonical ones
    /// the guarded operation resolved to: under an in-root symlinked folder the
    /// two differ, and the client holds the row by the path it asked with. The
    /// guard has already confined the operation to the root.
    pub fn create(&self, folder_wire: &RemotePath, name: &str, directory: bool) -> FileOpReply {
        let Ok(folder) = native(folder_wire) else {
            return file_failed(FileFailure::OutsideRoot);
        };
        let ops = self.file_ops();
        let outcome = if directory {
            ops.create_folder(&folder, name)
        } else {
            ops.create_file(&folder, name)
        };
        let mut reply = file_reply(outcome.result);
        if let FileOpReply::Done {
            done: FileOpWire::Created { path, .. },
        } = &mut reply
        {
            if let Some(asked) = child_of(folder_wire, name.as_bytes()) {
                *path = asked;
            }
        }
        reply
    }

    pub fn rename(&self, path: &RemotePath, name: &str) -> FileOpReply {
        let Ok(entry) = native(path) else {
            return file_failed(FileFailure::OutsideRoot);
        };
        let mut reply = file_reply(self.file_ops().rename(&entry, name).result);
        if let FileOpReply::Done {
            done: FileOpWire::Moved { from, to, .. },
        } = &mut reply
        {
            if let Some(asked) =
                parent_of(path).and_then(|parent| child_of(&parent, name.as_bytes()))
            {
                *from = path.clone();
                *to = asked;
            }
        }
        reply
    }

    pub fn move_entry(&self, path: &RemotePath, destination: &RemotePath) -> FileOpReply {
        let (Ok(entry), Ok(folder)) = (native(path), native(destination)) else {
            return file_failed(FileFailure::OutsideRoot);
        };
        let mut reply = file_reply(self.file_ops().move_entry(&entry, &folder).result);
        if let FileOpReply::Done {
            done: FileOpWire::Moved { from, to, .. },
        } = &mut reply
        {
            let name = path
                .as_bytes()
                .rsplit(|byte| *byte == b'/')
                .next()
                .unwrap_or_default();
            if let Some(asked) = child_of(destination, name) {
                *from = path.clone();
                *to = asked;
            }
        }
        reply
    }

    /// The entry a delete acts on: its own path under its resolved parent, so a
    /// symlink is the link and never its target, and never the root.
    fn entry_path(&self, path: &RemotePath) -> Option<PathBuf> {
        let native = native(path).ok()?;
        let parent = self.guard.resolve_existing(native.parent()?).ok()?;
        let entry = parent.join(native.file_name()?);
        if entry == self.guard.root() || std::fs::symlink_metadata(&entry).is_err() {
            return None;
        }
        Some(entry)
    }

    /// Whether git can restore everything deleting `path` would remove, by the
    /// hardened read-only reads of `runner`. Every undetermined case is not
    /// recoverable.
    pub fn recoverable(&self, runner: &GitRunner, path: &RemotePath) -> bool {
        self.entry_path(path)
            .is_some_and(|entry| runner.recoverability(&entry).is_recoverable())
    }

    pub fn delete_permanent(
        &self,
        runner: &GitRunner,
        path: &RemotePath,
        recheck: bool,
    ) -> DeleteWire {
        if recheck && !self.recoverable(runner, path) {
            return DeleteWire::NoLongerRecoverable;
        }
        let Ok(entry) = native(path) else {
            return DeleteWire::Refused {
                reason: FileFailure::OutsideRoot,
            };
        };
        let outcome =
            PermanentDelete::new(self.guard.clone(), RootGeneration::new(self.generation))
                .delete(&entry);
        match outcome.result {
            Ok(removed) => DeleteWire::Removed {
                path: path.clone(),
                removed: removed.removed as u64,
            },
            Err(PermanentDeleteError::Refused(error)) => DeleteWire::Refused {
                reason: file_failure(&error),
            },
            Err(PermanentDeleteError::Partial(partial)) => DeleteWire::Partial {
                removed: partial.removed as u64,
                failures: (partial.failures.len() + partial.more_failures) as u64,
            },
        }
    }

    /// Delete one untracked file or link for good, right after its check
    /// allowed it. One step that descends into nothing: whatever took the
    /// file's place since is at most one file or link of the same folder, never
    /// a folder. Its folder must be a real folder of the root, reached through
    /// no link.
    pub fn delete_untracked(&self, path: &Path) -> Result<(), FileFailure> {
        let parent = path.parent().ok_or(FileFailure::OutsideRoot)?;
        match self.guard.resolve_existing(parent) {
            Ok(canonical) if canonical == parent => {}
            Err(PathError::NotFound { .. }) => return Err(FileFailure::SourceMissing),
            _ => return Err(FileFailure::OutsideRoot),
        }
        std::fs::remove_file(path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => FileFailure::SourceMissing,
            std::io::ErrorKind::PermissionDenied => FileFailure::PermissionDenied,
            std::io::ErrorKind::ReadOnlyFilesystem => FileFailure::ReadOnlyFilesystem,
            _ => FileFailure::Io,
        })
    }

    /// One file's change diff as git printed it, read with the hardened
    /// runner. The client parses the text, so the diff means the same on both
    /// sides. Paths must lie in the root and reach the file through no
    /// symlinked folder.
    pub fn diff(
        &self,
        runner: &GitRunner,
        side: crate::git_diff::DiffSide,
        path: &RemotePath,
        original: Option<&RemotePath>,
    ) -> Result<Vec<Operation>, ErrorCode> {
        let relative = |path: &RemotePath| -> Result<PathBuf, ErrorCode> {
            let native = native(path)?;
            let relative = native
                .strip_prefix(self.guard.root())
                .map_err(|_| ErrorCode::Unauthorized)?
                .to_path_buf();
            if relative.as_os_str().is_empty() {
                return Err(ErrorCode::InvalidRequest);
            }
            Ok(relative)
        };
        let request = DiffRequest {
            side,
            path: relative(path)?,
            original: original.map(relative).transpose()?,
        };
        // An untracked diff reads the file itself: its folders must be real
        // folders of the root, not links that lead elsewhere.
        // A diff between commits opens no file.
        if let Some(parent) = request.path.parent().filter(|_| !side.is_fixed()) {
            let lexical = self.guard.root().join(parent);
            match self.guard.resolve_existing(&lexical) {
                Ok(canonical) if canonical == lexical => {}
                Ok(_) | Err(PathError::OutsideRoot { .. }) => return Err(ErrorCode::Unauthorized),
                Err(_) => {}
            }
        }
        let (state, bytes) = match runner.read_diff_text(self.guard.root(), &request) {
            DiffText::Text(text) if text.len() as u64 <= MAX_DIFF_WIRE_BYTES => {
                (DiffState::Text, text.into_bytes())
            }
            DiffText::Text(_) | DiffText::TooLarge => (DiffState::TooLarge, Vec::new()),
            DiffText::Unavailable { reason } => (DiffState::Unavailable, reason.into_bytes()),
        };
        stream_frames(&bytes, |offset, data, done| Operation::DiffResult {
            state,
            offset,
            data,
            done,
        })
    }

    /// The commit list or one commit's files, serialized and chunked.
    pub fn history(
        &self,
        runner: &GitRunner,
        query: &crate::git_history::HistoryQuery,
    ) -> Result<Vec<Operation>, ErrorCode> {
        let bytes = encode_structured(
            &runner.read_history(self.guard.root(), query),
            MAX_HISTORY_WIRE_BYTES,
        )
        .map_err(|_| ErrorCode::Limit)?;
        stream_frames(&bytes, |offset, data, done| Operation::HistoryResult {
            offset,
            data,
            done,
        })
    }

    /// The branch list, serialized and chunked.
    pub fn branches(&self, runner: &GitRunner) -> Result<Vec<Operation>, ErrorCode> {
        let bytes = encode_structured(
            &runner.read_branches(self.guard.root()),
            MAX_BRANCH_WIRE_BYTES,
        )
        .map_err(|_| ErrorCode::Limit)?;
        stream_frames(&bytes, |offset, data, done| Operation::BranchListResult {
            offset,
            data,
            done,
        })
    }

    pub fn watch(&mut self, path: &RemotePath) -> Result<(), ErrorCode> {
        let canonical = self
            .guard
            .resolve_existing(native(path)?)
            .map_err(|_| ErrorCode::Unauthorized)?;
        let mut watcher =
            FsWatcher::new_non_recursive(canonical, RootGeneration::new(self.generation))
                .map_err(|_| ErrorCode::Unavailable)?;
        if let Some(wake) = &self.wake {
            watcher.set_wake(Arc::clone(wake));
        }
        self.watcher = Some((path.clone(), watcher));
        Ok(())
    }
    pub fn cancel_watch(&mut self) {
        self.watcher = None;
        self.watches = None;
    }
    /// Subscribe to one directory (`WatchDir`), additive and non-recursive.
    /// The request is validated now (inside the root, a directory, room in the
    /// table) and the platform watch is established on the watcher thread:
    /// `Pending` is answered through `poll_watch_results`. Resubscribing to a
    /// directory only re-binds its request id. At most `MAX_DIR_WATCHES`
    /// directories are held; the platform refusing another watch (inotify
    /// exhausted) is the same `Limit` and leaves every earlier subscription
    /// working. Once the root's watch is live, the Git metadata of the
    /// repository the root is in is watched too, best effort.
    pub fn watch_dir(
        &mut self,
        path: &RemotePath,
        request: u64,
    ) -> Result<WatchOutcome, ErrorCode> {
        let canonical = self
            .guard
            .resolve_existing(native(path)?)
            .map_err(|_| ErrorCode::Unauthorized)?;
        let metadata = std::fs::metadata(&canonical).map_err(|_| ErrorCode::Unavailable)?;
        if !metadata.is_dir() {
            return Err(ErrorCode::Unavailable);
        }
        let root = RootGeneration::new(self.generation);
        let guard_root = self.guard.root().to_path_buf();
        let limit = self.dir_watch_limit;
        let wake = self.wake.clone();
        let watches = self
            .watches
            .get_or_insert_with(|| DirWatches::start(guard_root, root, wake));
        if let Some(existing) = watches.dirs.iter_mut().find(|d| &d.requested == path) {
            existing.request = request;
            return Ok(if existing.live {
                WatchOutcome::Live
            } else {
                WatchOutcome::Pending
            });
        }
        if watches.dirs.len() >= limit {
            return Err(ErrorCode::Limit);
        }
        let serial = watches.next_serial;
        watches.next_serial += 1;
        watches.register(Ticket::Dir(serial), vec![(canonical.clone(), false)])?;
        watches.dirs.push(DirWatch {
            serial,
            requested: path.clone(),
            canonical,
            request,
            modified: metadata.modified().ok(),
            live: false,
            dead: false,
            rearming: false,
            retry_at: None,
        });
        Ok(WatchOutcome::Pending)
    }
    /// Outcomes of the registrations `watch_dir` left pending, as
    /// `(request id, Changed acknowledgement | error)`. A subscription that was
    /// released meanwhile reports nothing.
    pub fn poll_watch_results(&mut self) -> Vec<(u64, Operation)> {
        let Some(watches) = self.watches.as_mut() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        // A registration that really changed the platform watches.
        let mut changed_watches = false;
        while let Ok((ticket, outcome)) = watches.done.try_recv() {
            let Some(index) = watches.tickets.iter().position(|(id, _)| *id == ticket) else {
                continue;
            };
            changed_watches |= outcome.is_ok();
            match watches.tickets.swap_remove(index).1 {
                Ticket::Dir(serial) => {
                    let Some(at) = watches.dirs.iter().position(|d| d.serial == serial) else {
                        continue;
                    };
                    match outcome {
                        Ok(()) => {
                            let dir = &mut watches.dirs[at];
                            dir.live = true;
                            let request = dir.request;
                            out.push((
                                request,
                                Operation::Changed {
                                    path: dir.requested.clone(),
                                },
                            ));
                            // The client may have read it since the request:
                            // what changed before the watch began is told too.
                            let modified = std::fs::metadata(&dir.canonical)
                                .and_then(|metadata| metadata.modified());
                            if modified.ok() != dir.modified {
                                out.push((
                                    request,
                                    Operation::Changed {
                                        path: dir.requested.clone(),
                                    },
                                ));
                            }
                            if dir.canonical == self.guard.root() {
                                watches.watch_git(self.guard.root(), request);
                            }
                        }
                        Err(code) => {
                            let dir = watches.dirs.remove(at);
                            watches.release_path(&dir.canonical);
                            out.push((dir.request, Operation::Error { code }));
                        }
                    }
                }
                Ticket::Rearm(serial) => {
                    if let Some(dir) = watches.dirs.iter_mut().find(|d| d.serial == serial) {
                        dir.rearming = false;
                        if outcome.is_err() {
                            dir.retry_at = Some(Instant::now() + REARM_RETRY);
                        } else {
                            dir.dead = false;
                            dir.retry_at = None;
                            // Whatever happened while it was unwatched.
                            out.push((
                                dir.request,
                                Operation::Changed {
                                    path: dir.requested.clone(),
                                },
                            ));
                        }
                    }
                }
                Ticket::Git => {
                    if let Some(git) = &mut watches.git {
                        if outcome.is_ok() {
                            git.ready = true;
                        } else if let Some(git) = watches.git.take() {
                            for path in &git.paths {
                                watches.release_path(path);
                            }
                        }
                    }
                }
                Ticket::Unwatch => {}
            }
        }
        // One rescan for a burst of registrations, once the last one is done
        // (each of them restarts the stream on the backends that lose events).
        if RESTARTS_STREAM && changed_watches && watches.tickets.is_empty() {
            watches.rescan = true;
        }
        out
    }
    /// Release the `WatchDir` subscription of `path`; unknown paths are fine.
    pub fn unwatch_dir(&mut self, path: &RemotePath) {
        if let Some(watches) = &mut self.watches {
            watches.release(|dir| &dir.requested == path);
        }
    }
    /// A `Cancel` of a subscription's request id releases it too.
    pub fn cancel_watch_request(&mut self, request: u64) {
        if let Some(watches) = &mut self.watches {
            watches.release(|dir| dir.request == request);
        }
    }
    /// Directories currently subscribed with `WatchDir` (pending included).
    pub fn watched_dirs(&self) -> usize {
        self.watches
            .as_ref()
            .map_or(0, |watches| watches.dirs.len())
    }
    /// Whether the root's Git metadata is being watched: found, and every
    /// registration it needed has completed (`poll_watch_results` drives it).
    pub fn watching_git(&self) -> bool {
        self.watches
            .as_ref()
            .is_some_and(|watches| watches.git.as_ref().is_some_and(|git| git.ready))
    }
    /// Coalesced notifications for the `WatchDir` subscriptions, as
    /// `(request id, Changed | GitChanged)`: one `Changed` per distinct changed
    /// entry inside a watched directory (the directory itself when a burst
    /// exceeds a bound), so a client reloads only what changed. The paths
    /// carry the spelling the subscription was requested with. A watched
    /// directory that was replaced is watched again here.
    pub fn poll_changes(&mut self) -> Vec<(u64, Operation)> {
        self.rearm_replaced_directories();
        let Some(watches) = self.watches.as_mut() else {
            return Vec::new();
        };
        let mut events = Vec::new();
        while let Ok(batch) = watches.events.try_recv() {
            events.extend(batch);
            if events.len() >= 4096 {
                break;
            }
        }
        let rescan = std::mem::take(&mut watches.rescan);
        if events.is_empty() && !rescan {
            return Vec::new();
        }
        let mut per_dir: Vec<Vec<RemotePath>> = vec![Vec::new(); watches.dirs.len()];
        // A rescan reports every live directory as itself.
        let mut overflow = vec![rescan; watches.dirs.len()];
        let mut git = rescan;
        let mut repository_appeared = false;
        let root = self.guard.root().to_path_buf();
        for event in events {
            if event.is_rescan() {
                // Events may have been lost: everything watched may be stale.
                git = true;
                overflow.iter_mut().for_each(|flag| *flag = true);
                continue;
            }
            let gone = matches!(
                event.kind,
                WatchEventKind::Deleted | WatchEventKind::Renamed
            );
            let paths = std::iter::once(&event.path).chain(event.old_path.as_ref());
            for path in paths {
                git |= watches.is_git_change(path);
                if path.file_name().is_some_and(|name| name == ".git")
                    && path.parent() == Some(root.as_path())
                {
                    repository_appeared = true;
                }
                for (index, dir) in watches.dirs.iter_mut().enumerate() {
                    let reported = if *path == dir.canonical {
                        // The watched directory itself went away: the
                        // platform dropped the watch with its inode.
                        dir.dead |= gone && !dir.rearming;
                        Some(dir.requested.clone())
                    } else if path.parent() == Some(dir.canonical.as_path()) {
                        path.file_name()
                            .and_then(|name| native(&dir.requested).ok().map(|d| d.join(name)))
                            .and_then(|joined| remote(&joined).ok())
                    } else {
                        None
                    };
                    let Some(reported) = reported else { continue };
                    if per_dir[index].len() >= MAX_PUSHED_PATHS {
                        overflow[index] = true;
                    } else if !per_dir[index].contains(&reported) {
                        per_dir[index].push(reported);
                    }
                }
            }
        }
        let mut out = Vec::new();
        let mut root_request = None;
        for (index, dir) in watches.dirs.iter().enumerate() {
            if dir.canonical == root {
                root_request = Some(dir.request);
            }
            if !dir.live {
                continue;
            }
            if overflow[index] {
                out.push((
                    dir.request,
                    Operation::Changed {
                        path: dir.requested.clone(),
                    },
                ));
            } else {
                out.extend(
                    per_dir[index]
                        .drain(..)
                        .map(|path| (dir.request, Operation::Changed { path })),
                );
            }
        }
        // A repository created under a root that had none: watch it now.
        if repository_appeared && watches.git.is_none() {
            if let Some(request) = root_request {
                watches.watch_git(&root, request);
            }
        }
        if git {
            if let Some(request) = watches.git.as_ref().map(|git| git.request) {
                out.push((request, Operation::GitChanged));
            }
        }
        out
    }
    /// When replaced directories are next looked for again, while any is.
    pub fn next_rearm(&self) -> Option<Instant> {
        let watches = self.watches.as_ref()?;
        watches
            .dirs
            .iter()
            .any(|dir| dir.dead && !dir.rearming)
            .then(|| watches.rearm_checked + REARM_INTERVAL)
    }
    /// Watch again the directories that were replaced: once a directory is
    /// back at the path (through the guard, so a replacement that leaves the
    /// root is refused) it is registered again and reported once.
    fn rearm_replaced_directories(&mut self) {
        let Some(watches) = self.watches.as_mut() else {
            return;
        };
        if !watches.dirs.iter().any(|dir| dir.dead && !dir.rearming)
            || watches.rearm_checked.elapsed() < REARM_INTERVAL
        {
            return;
        }
        watches.rearm_checked = Instant::now();
        for index in 0..watches.dirs.len() {
            let (serial, requested) = {
                let dir = &watches.dirs[index];
                if !dir.dead || dir.rearming || dir.retry_at.is_some_and(|at| Instant::now() < at) {
                    continue;
                }
                (dir.serial, dir.requested.clone())
            };
            let Some(canonical) = native(&requested)
                .ok()
                .and_then(|native| self.guard.resolve_existing(native).ok())
                .filter(|canonical| std::fs::metadata(canonical).is_ok_and(|m| m.is_dir()))
            else {
                continue;
            };
            let old = watches.dirs[index].canonical.clone();
            let armed = if old == canonical {
                // The same path, a different directory behind it (replaced,
                // or moved away and recreated): drop the platform watch of
                // the old inode explicitly before watching again, or it
                // lingers and reports the moved directory under this name.
                watches.reset_path(Ticket::Rearm(serial), &canonical)
            } else {
                let armed =
                    watches.register(Ticket::Rearm(serial), vec![(canonical.clone(), false)]);
                if armed.is_ok() {
                    watches.release_path(&old);
                }
                armed
            };
            if armed.is_err() {
                continue;
            }
            watches.dirs[index].canonical = canonical;
            watches.dirs[index].rearming = true;
        }
    }
    /// Coalesce all changes to the subscription path: clients resnapshot visible
    /// listings/preview/Git instead of trusting deleted or renamed paths as grants.
    pub fn poll_change(&mut self) -> Option<Operation> {
        let (path, watcher) = self.watcher.as_mut()?;
        let mut changed = false;
        for _ in 0..4096 {
            if watcher.poll().is_some() {
                changed = true;
            } else {
                break;
            }
        }
        changed.then(|| Operation::Changed { path: path.clone() })
    }
}
impl DirWatches {
    /// Start the watcher thread. It owns the platform watcher, runs the
    /// registrations it is sent in order, and forwards the debounced events,
    /// calling `wake` after each. It sleeps until a command or an event comes.
    fn start(root: PathBuf, generation: RootGeneration, wake: Option<Wake>) -> Self {
        let (commands, command_rx) = mpsc::channel::<Command>();
        let (event_tx, events) = mpsc::channel();
        let (done_tx, done) = mpsc::channel();
        let queued = Arc::new(Bell::default());
        let bell = Arc::clone(&queued);
        let wake = move || {
            if let Some(wake) = &wake {
                wake();
            }
        };
        std::thread::spawn(move || {
            let mut watcher = FsWatcher::new_detached(&root, generation).ok();
            if let Some(watcher) = watcher.as_mut() {
                watcher.set_wake(bell.waker());
            }
            loop {
                let command = match command_rx.try_recv() {
                    Ok(command) => Some(command),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                };
                let more = command.is_some();
                if let Some(command) = command {
                    let done = match command {
                        Command::Watch { ticket, paths } => {
                            let outcome = match watcher.as_mut() {
                                Some(watcher) => watcher.watch_paths(&paths).map_err(|error| {
                                    if error.is_resource_limit() {
                                        ErrorCode::Limit
                                    } else {
                                        ErrorCode::Unavailable
                                    }
                                }),
                                None => Err(ErrorCode::Unavailable),
                            };
                            (ticket, outcome)
                        }
                        Command::Unwatch { ticket, path } => {
                            if let Some(watcher) = watcher.as_mut() {
                                watcher.unwatch_path(&path);
                            }
                            (ticket, Ok(()))
                        }
                    };
                    if done_tx.send(done).is_err() {
                        return;
                    }
                    wake();
                }
                if let Some(watcher) = watcher.as_mut() {
                    let batch = watcher.poll_all();
                    if !batch.is_empty() {
                        if event_tx.send(batch).is_err() {
                            return;
                        }
                        wake();
                    }
                }
                if !more {
                    bell.wait(None);
                }
            }
        });
        Self {
            commands,
            queued: RingOnDrop(queued),
            events,
            done,
            tickets: Vec::new(),
            next_ticket: 1,
            next_serial: 1,
            dirs: Vec::new(),
            git: None,
            holders: HashMap::new(),
            rescan: false,
            rearm_checked: Instant::now(),
        }
    }

    /// Send `command` to the watcher thread.
    fn send(&self, command: Command) -> Result<(), ErrorCode> {
        self.commands
            .send(command)
            .map_err(|_| ErrorCode::Unavailable)?;
        self.queued.0.ring();
        Ok(())
    }

    /// Send a registration for `paths` and remember what it was for. Every
    /// path gains a holder; the platform watch ends with its last.
    fn register(&mut self, kind: Ticket, paths: Vec<(PathBuf, bool)>) -> Result<(), ErrorCode> {
        let ticket = self.next_ticket;
        self.next_ticket += 1;
        self.send(Command::Watch {
            ticket,
            paths: paths.clone(),
        })?;
        for (path, _) in paths {
            *self.holders.entry(path).or_insert(0) += 1;
        }
        self.tickets.push((ticket, kind));
        Ok(())
    }

    /// Drop the platform watch of `path` and watch it again, for the holders
    /// it already has (a new directory now sits at the path).
    fn reset_path(&mut self, kind: Ticket, path: &Path) -> Result<(), ErrorCode> {
        let unwatch = self.next_ticket;
        let watch = unwatch + 1;
        self.next_ticket += 2;
        self.send(Command::Unwatch {
            ticket: unwatch,
            path: path.to_path_buf(),
        })?;
        self.tickets.push((unwatch, Ticket::Unwatch));
        self.send(Command::Watch {
            ticket: watch,
            paths: vec![(path.to_path_buf(), false)],
        })?;
        self.tickets.push((watch, kind));
        Ok(())
    }

    /// One holder of `path` is gone; the platform watch goes with the last.
    fn release_path(&mut self, path: &Path) {
        let Some(count) = self.holders.get_mut(path) else {
            return;
        };
        *count -= 1;
        if *count > 0 {
            return;
        }
        self.holders.remove(path);
        let ticket = self.next_ticket;
        self.next_ticket += 1;
        if self
            .send(Command::Unwatch {
                ticket,
                path: path.to_path_buf(),
            })
            .is_ok()
        {
            self.tickets.push((ticket, Ticket::Unwatch));
        }
    }

    /// Arm the repository metadata of the repository `root` is in. Failures
    /// leave Git unwatched; the client's periodic refresh covers it.
    fn watch_git(&mut self, root: &Path, request: u64) {
        if let Some(git) = &mut self.git {
            git.request = request;
            return;
        }
        let Some(dirs) = resolve_git_dirs(root) else {
            return;
        };
        let mut targets = vec![(dirs.git_dir.clone(), false)];
        if dirs.common_dir != dirs.git_dir {
            targets.push((dirs.common_dir.clone(), false));
        }
        if let Some(refs) = refs_directory(&dirs.common_dir) {
            targets.push((refs, true));
        }
        // One registration for the whole set.
        let paths: Vec<PathBuf> = targets.iter().map(|(path, _)| path.clone()).collect();
        if self.register(Ticket::Git, targets).is_err() {
            return;
        }
        self.git = Some(GitWatch {
            request,
            dirs,
            paths,
            ready: false,
        });
    }

    /// Whether `path` is a change to the Git state: `HEAD`, the index, merge
    /// markers or `packed-refs` directly in a Git directory, or any ref.
    fn is_git_change(&self, path: &Path) -> bool {
        let Some(git) = &self.git else {
            return false;
        };
        let name = path.file_name().and_then(|name| name.to_str());
        if path.parent() == Some(git.dirs.git_dir.as_path())
            || path.parent() == Some(git.dirs.common_dir.as_path())
        {
            return name.is_some_and(|name| GIT_STATE_FILES.contains(&name));
        }
        path.starts_with(git.dirs.common_dir.join("refs"))
            && !name.is_some_and(|name| name.ends_with(".lock"))
    }

    /// Drop the subscriptions `select` matches. Removing the root drops the
    /// Git metadata with it.
    fn release(&mut self, select: impl Fn(&DirWatch) -> bool) {
        let mut released = Vec::new();
        self.dirs.retain(|dir| {
            let drop = select(dir);
            if drop {
                released.push(dir.canonical.clone());
            }
            !drop
        });
        for canonical in released {
            self.release_path(&canonical);
        }
        if let Some(git) = &self.git {
            if !self.dirs.iter().any(|dir| dir.request == git.request) {
                if let Some(git) = self.git.take() {
                    // A registration still in flight is released after it
                    // lands: the worker runs its commands in order.
                    self.tickets
                        .retain(|(_, kind)| !matches!(kind, Ticket::Git));
                    for path in &git.paths {
                        self.release_path(path);
                    }
                }
            }
        }
    }
}

/// A watch on one plain file that nothing else announces (a hook spool or
/// log): it rings `wake` after the file's directory reports a change to it,
/// so its reader runs when there is something to read instead of on a timer.
/// The platform watch is established on its own thread (macOS FSEvents can
/// take seconds); until it is [`live`](Self::is_live), or if it never is, the
/// reader keeps its slow fallback timer. Dropping the watch ends the thread.
pub(crate) struct FileWatch {
    state: Arc<FileWatchState>,
}

#[derive(Default)]
struct FileWatchState {
    stop: AtomicBool,
    live: AtomicBool,
    changed: AtomicBool,
    bell: Arc<Bell>,
}

impl FileWatch {
    /// Watch `file` (its directory must exist). `wake` is called once the
    /// watch is established, so anything written before it is read, and after
    /// each change to the file.
    pub(crate) fn start(file: &Path, wake: Wake) -> Option<Self> {
        let directory = file.parent()?.to_path_buf();
        let name = file.file_name()?.to_os_string();
        let state = Arc::new(FileWatchState::default());
        let thread_state = Arc::clone(&state);
        std::thread::Builder::new()
            .name("made-file-watch".into())
            .spawn(move || Self::run(&thread_state, &directory, &name, &wake))
            .ok()?;
        Some(Self { state })
    }

    fn run(state: &FileWatchState, directory: &Path, name: &OsString, wake: &Wake) {
        let generation = RootGeneration::new(1);
        let Ok(mut watcher) = FsWatcher::new_detached(directory, generation) else {
            return;
        };
        watcher.set_wake(state.bell.waker());
        if watcher
            .watch_paths(&[(directory.to_path_buf(), false)])
            .is_err()
        {
            return;
        }
        state.changed.store(true, Ordering::Release);
        state.live.store(true, Ordering::Release);
        wake();
        loop {
            state.bell.wait(None);
            if state.stop.load(Ordering::Acquire) {
                return;
            }
            let touched = watcher.poll_all().iter().any(|event| {
                event.is_rescan()
                    || std::iter::once(&event.path)
                        .chain(event.old_path.as_ref())
                        .any(|path| path.file_name() == Some(name.as_os_str()))
            });
            if touched {
                state.changed.store(true, Ordering::Release);
                wake();
            }
        }
    }

    /// Whether the platform watch is established, so changes ring `wake`.
    pub(crate) fn is_live(&self) -> bool {
        self.state.live.load(Ordering::Acquire)
    }

    /// Whether the file may have changed since the last call.
    pub(crate) fn take_changed(&self) -> bool {
        self.state.changed.swap(false, Ordering::AcqRel)
    }
}

impl Drop for FileWatch {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release);
        self.state.bell.ring();
    }
}

fn preview_result(
    path: &RemotePath,
    kind: PreviewKind,
    offset: u64,
    bytes: &[u8],
    done: bool,
) -> Result<Operation, ErrorCode> {
    Ok(Operation::PreviewResult {
        path: path.clone(),
        kind,
        offset,
        data: Chunk::new(bytes.to_vec()).map_err(|_| ErrorCode::Limit)?,
        done,
    })
}

/// The bytes of one media answer in frames of at most one chunk each.
fn chunked(
    bytes: &[u8],
    frame: impl Fn(u64, Chunk, bool) -> Operation,
) -> Result<Vec<Operation>, ErrorCode> {
    let chunk = |piece: &[u8]| Chunk::new(piece.to_vec()).map_err(|_| ErrorCode::Limit);
    if bytes.is_empty() {
        return Ok(vec![frame(0, chunk(&[])?, true)]);
    }
    let mut result = Vec::with_capacity(bytes.len().div_ceil(MAX_CHUNK_BYTES));
    let mut offset = 0;
    for piece in bytes.chunks(MAX_CHUNK_BYTES) {
        offset += piece.len();
        let start = (offset - piece.len()) as u64;
        result.push(frame(start, chunk(piece)?, offset == bytes.len()));
    }
    Ok(result)
}

/// The names `path` is made of.
fn names_of(path: &RemotePath) -> Vec<Vec<u8>> {
    path.as_bytes()
        .split(|byte| *byte == b'/')
        .filter(|name| !name.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

/// Joins `target` to the folder of `document`, or to `root` for a leading
/// slash, by its bytes: the path as named, and where it is. What leaves the
/// root and the `grant` by its written form is refused before anything is
/// looked up, so nothing tells whether it exists. A grant that leads through a
/// symlink counts in both spellings, and the path is told in that of the grant.
fn target_of(
    guard: &PathGuard,
    root: &RemotePath,
    grant: Option<&RemotePath>,
    document: &RemotePath,
    target: &LinkBytes,
) -> Result<(RemotePath, PathBuf), LinkAnswer> {
    let refused = |error: PathError| match error {
        PathError::OutsideRoot { .. } => LinkAnswer::OutsideRoot,
        PathError::NotFound { .. } => LinkAnswer::Missing,
        PathError::Unreadable { .. } | PathError::InvalidRoot { .. } => LinkAnswer::Unsupported,
    };
    let unsupported = |_: ErrorCode| LinkAnswer::Unsupported;
    let joined = |names: &[Vec<u8>]| {
        let mut path = b"/".to_vec();
        path.extend_from_slice(&names.join(&b'/'));
        RemotePath::new(path).map_err(|_| LinkAnswer::Unsupported)
    };
    let written = target.as_bytes();
    let (mut climbs, mut names) = (0, Vec::new());
    for name in written.split(|byte| *byte == b'/') {
        match name {
            b"" | b"." => {}
            b".." => {
                if names.pop().is_none() {
                    climbs += 1;
                }
            }
            name => names.push(name.to_vec()),
        }
    }
    let mut full = names_of(root);
    if !written.starts_with(b"/") {
        full = names_of(document);
        full.pop();
        if climbs > 0 {
            // From where the folder is, as in the local view: it may be named
            // through a symlink.
            let folder = native(&joined(&full)?).map_err(unsupported)?;
            let folder = guard.resolve_read_existing(folder).map_err(refused)?.path;
            full = names_of(&remote(&folder).map_err(unsupported)?);
        }
    }
    if climbs > full.len() {
        return Err(LinkAnswer::OutsideRoot);
    }
    full.truncate(full.len() - climbs);
    full.extend(names);
    let mut path = joined(&full)?;
    let native_path = native(&path).map_err(unsupported)?;
    if !path.is_within(root) && !grant.is_some_and(|grant| path.is_within(grant)) {
        let below = |read: &PathBuf| {
            let read = names_of(&remote(read).ok()?);
            Some(full.strip_prefix(read.as_slice())?.to_vec())
        };
        let below = guard.read_roots().iter().find_map(below);
        let Some((grant, below)) = grant.zip(below) else {
            return Err(LinkAnswer::OutsideRoot);
        };
        path = joined(&[names_of(grant), below].concat())?;
    }
    let found = guard
        .resolve_read_existing(native_path)
        .map_err(refused)?
        .path;
    Ok((path, found))
}

/// Reads the regular file at `canonical`, a path the guard resolved. Anything
/// else is refused before it is opened, so a pipe or a device cannot block.
fn read_image(canonical: &Path) -> (MediaState, u64, Vec<u8>) {
    let nothing = |state, size| (state, size, Vec::new());
    let refuse = |metadata: &std::fs::Metadata| {
        if !metadata.is_file() {
            Some(nothing(MediaState::NotRegular, 0))
        } else if metadata.len() > MAX_MEDIA_BYTES {
            Some(nothing(MediaState::TooLarge, metadata.len()))
        } else {
            None
        }
    };
    let read = || -> std::io::Result<_> {
        if let Some(refused) = refuse(&std::fs::metadata(canonical)?) {
            return Ok(refused);
        }
        let file = made_platform::open_regular_nonblocking(canonical)?;
        let metadata = file.metadata()?;
        if let Some(refused) = refuse(&metadata) {
            return Ok(refused);
        }
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.take(MAX_MEDIA_BYTES + 1).read_to_end(&mut bytes)?;
        let size = bytes.len() as u64;
        Ok(if size > MAX_MEDIA_BYTES {
            nothing(MediaState::TooLarge, size)
        } else {
            (MediaState::Loaded, size, bytes)
        })
    };
    read().unwrap_or_else(|error| {
        let state = match error.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => MediaState::Missing,
            _ => MediaState::Unreadable,
        };
        nothing(state, 0)
    })
}

/// A text file as the preview and the editor read it.
struct LoadedText {
    kind: PreviewKind,
    text: String,
    version: Option<FileVersionWire>,
    writable: bool,
}

/// Frame boundaries of `text`: at most one chunk each, never inside a character.
fn text_chunks(text: &str) -> Vec<(usize, usize)> {
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + MAX_CHUNK_BYTES).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        chunks.push((start, end));
        start = end;
    }
    chunks
}

/// `bytes` as a stream of chunk frames built by `frame`; always at least one
/// frame, and exactly one with `done`.
fn stream_frames(
    bytes: &[u8],
    frame: impl Fn(u64, Chunk, bool) -> Operation,
) -> Result<Vec<Operation>, ErrorCode> {
    if bytes.is_empty() {
        return Ok(vec![frame(
            0,
            Chunk::new(Vec::new()).map_err(|_| ErrorCode::Limit)?,
            true,
        )]);
    }
    let mut frames = Vec::with_capacity(bytes.len().div_ceil(MAX_CHUNK_BYTES));
    let mut offset = 0;
    for piece in bytes.chunks(MAX_CHUNK_BYTES) {
        offset += piece.len();
        frames.push(frame(
            (offset - piece.len()) as u64,
            Chunk::new(piece.to_vec()).map_err(|_| ErrorCode::Limit)?,
            offset == bytes.len(),
        ));
    }
    Ok(frames)
}

/// The wire path of the child `name` of `folder`.
fn child_of(folder: &RemotePath, name: &[u8]) -> Option<RemotePath> {
    let mut bytes = folder.as_bytes().to_vec();
    if bytes != b"/" {
        bytes.push(b'/');
    }
    bytes.extend_from_slice(name);
    RemotePath::new(bytes).ok()
}

/// The wire path of the folder that holds `path`.
fn parent_of(path: &RemotePath) -> Option<RemotePath> {
    let bytes = path.as_bytes();
    let cut = bytes.iter().rposition(|byte| *byte == b'/')?;
    RemotePath::new(if cut == 0 {
        b"/".to_vec()
    } else {
        bytes[..cut].to_vec()
    })
    .ok()
}

fn file_failed(reason: FileFailure) -> FileOpReply {
    FileOpReply::Failed { reason }
}

fn file_failure(error: &FileOpError) -> FileFailure {
    match error {
        FileOpError::InvalidName(_) => FileFailure::InvalidName,
        FileOpError::OutsideRoot { .. } => FileFailure::OutsideRoot,
        FileOpError::RootNotOperable => FileFailure::RootNotOperable,
        FileOpError::SourceMissing { .. } => FileFailure::SourceMissing,
        FileOpError::NotAFolder { .. } => FileFailure::NotAFolder,
        FileOpError::NameTaken { .. } => FileFailure::NameTaken,
        FileOpError::MoveIntoSelf => FileFailure::MoveIntoSelf,
        FileOpError::CrossesFilesystem => FileFailure::CrossesFilesystem,
        FileOpError::Trash { .. } => FileFailure::Io,
        FileOpError::Io { source, .. } => match source.kind() {
            std::io::ErrorKind::PermissionDenied => FileFailure::PermissionDenied,
            std::io::ErrorKind::ReadOnlyFilesystem => FileFailure::ReadOnlyFilesystem,
            _ => FileFailure::Io,
        },
    }
}

/// An operation that was done but whose new path has no wire spelling (a path
/// past the protocol bound) is reported as no change: the entry is there, and
/// the watcher reconciles the tree.
fn file_reply(result: Result<FileOpDone, FileOpError>) -> FileOpReply {
    use made_explorer::tree::EntryKind;
    let done = match result {
        Ok(FileOpDone::Created { path, kind }) => {
            remote(&path).map_or(FileOpWire::NoChange, |path| FileOpWire::Created {
                path,
                directory: kind == EntryKind::Directory,
            })
        }
        Ok(FileOpDone::Moved { from, to, kind }) => match (remote(&from), remote(&to)) {
            (Ok(from), Ok(to)) => FileOpWire::Moved {
                from,
                to,
                directory: kind == EntryKind::Directory,
            },
            _ => FileOpWire::NoChange,
        },
        Ok(FileOpDone::Trashed { .. } | FileOpDone::NoChange) => FileOpWire::NoChange,
        Err(error) => return file_failed(file_failure(&error)),
    };
    FileOpReply::Done { done }
}

/// One upload of a document the user asked to save, held until its commit.
#[derive(Debug)]
pub struct PendingSave {
    pub path: RemotePath,
    pub expected: FileVersionWire,
    pub overwrite: bool,
    pub owner: Option<OwningRoot>,
    pub total: u64,
    pub bytes: Vec<u8>,
}

/// Saves in flight, in memory and bounded: a save is at most the 2 MiB save
/// cap and a tab has at most two in flight. Nothing survives a detach or a root
/// change, so a half-sent save is never completed or replayed.
#[derive(Debug, Default)]
pub struct Saves {
    pending: HashMap<u64, PendingSave>,
}
impl Saves {
    pub fn begin(&mut self, id: u64, begin: PendingSave) -> Result<(), ErrorCode> {
        if id == 0 || self.pending.contains_key(&id) || self.pending.len() >= 2 {
            return Err(ErrorCode::Limit);
        }
        if begin.total > MAX_SAVE_BYTES {
            return Err(ErrorCode::Limit);
        }
        self.pending.insert(id, begin);
        Ok(())
    }
    pub fn chunk(&mut self, id: u64, offset: u64, data: &Chunk) -> Result<(), ErrorCode> {
        let pending = self.pending.get_mut(&id).ok_or(ErrorCode::InvalidRequest)?;
        let end = offset.checked_add(data.as_bytes().len() as u64);
        if offset != pending.bytes.len() as u64 || end.is_none_or(|end| end > pending.total) {
            self.pending.remove(&id);
            return Err(ErrorCode::InvalidRequest);
        }
        pending.bytes.extend_from_slice(data.as_bytes());
        Ok(())
    }
    pub fn commit(&mut self, id: u64) -> Result<PendingSave, ErrorCode> {
        let pending = self.pending.remove(&id).ok_or(ErrorCode::InvalidRequest)?;
        if pending.bytes.len() as u64 != pending.total {
            return Err(ErrorCode::InvalidRequest);
        }
        Ok(pending)
    }
    pub fn abort(&mut self, id: u64) {
        self.pending.remove(&id);
    }
    pub fn abort_all(&mut self) {
        self.pending.clear();
    }
    pub fn len(&self) -> usize {
        self.pending.len()
    }
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}
