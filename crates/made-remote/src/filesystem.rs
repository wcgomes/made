//! Server-side filesystem authority. All content reads reuse the local guards.
use crate::{
    git::GitRunner,
    git_diff::{DiffRequest, DiffText},
    protocol::*,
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
    watch::FsWatcher,
};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// These lossless native conversions are platform capabilities, not display conversions.
pub fn native(path: &RemotePath) -> Result<PathBuf, ErrorCode> {
    made_platform::remote_path_from_bytes(path.as_bytes()).map_err(|_| ErrorCode::Unsupported)
}
pub fn remote(path: &Path) -> Result<RemotePath, ErrorCode> {
    RemotePath::new(made_platform::remote_path_bytes(path).map_err(|_| ErrorCode::Unsupported)?)
        .map_err(|_| ErrorCode::InvalidRequest)
}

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
        })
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
        let loaded = self.load_text(path)?;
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
        let loaded = self.load_text(path)?;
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
    fn load_text(&self, path: &RemotePath) -> Result<LoadedText, ErrorCode> {
        let native = native(path)?;
        let plain = |kind| LoadedText {
            kind,
            text: String::new(),
            version: None,
            writable: false,
        };
        // Keep missing classification in PreviewLoader, but never open a special entry.
        if let Ok(canonical) = self.guard.resolve_existing(&native) {
            if std::fs::metadata(canonical).is_ok_and(|m| !m.is_file()) {
                return Ok(plain(PreviewKind::NotRegular));
            }
        }
        let preview =
            PreviewLoader::from_guard(self.guard.clone(), RootGeneration::new(self.generation))
                .load(native);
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
        let native = native(path)?;
        let (state, size, bytes) = if self
            .guard
            .resolve_existing(&native)
            .is_ok_and(|canonical| std::fs::metadata(canonical).is_ok_and(|m| !m.is_file()))
        {
            (MediaState::NotRegular, 0, Vec::new())
        } else {
            match MediaLoader::from_guard(self.guard.clone(), RootGeneration::new(self.generation))
                .load(native)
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
        let (guard, root) = self.document_root(document, owner)?;
        let (state, size, bytes) = match target_of(guard, &root, document, target) {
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
        let (guard, root) = self.document_root(document, owner)?;
        let answer = match target_of(guard, &root, document, target) {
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
    fn document_root(
        &self,
        document: &RemotePath,
        owner: Option<&OwningRoot>,
    ) -> Result<(&PathGuard, RemotePath), ErrorCode> {
        let guard = self.guard_for(owner)?;
        let root = remote(guard.root())?;
        if !document.is_within(&root) || document == &root {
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
        if let Some(parent) = request.path.parent() {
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
        let watcher = FsWatcher::new_non_recursive(canonical, RootGeneration::new(self.generation))
            .map_err(|_| ErrorCode::Unavailable)?;
        self.watcher = Some((path.clone(), watcher));
        Ok(())
    }
    pub fn cancel_watch(&mut self) {
        self.watcher = None;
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
/// root by its written form is refused before anything is looked up, so nothing
/// tells whether it exists.
fn target_of(
    guard: &PathGuard,
    root: &RemotePath,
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
            let folder = guard.resolve_existing(folder).map_err(refused)?;
            full = names_of(&remote(&folder).map_err(unsupported)?);
        }
    }
    if climbs > full.len() {
        return Err(LinkAnswer::OutsideRoot);
    }
    full.truncate(full.len() - climbs);
    full.extend(names);
    let path = joined(&full)?;
    if !path.is_within(root) {
        return Err(LinkAnswer::OutsideRoot);
    }
    let found = guard
        .resolve_existing(native(&path).map_err(unsupported)?)
        .map_err(refused)?;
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
