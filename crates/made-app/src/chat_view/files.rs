//! The images, pages and other files that the items of a conversation show,
//! and what is known of a file on disk.
//!
//! Nothing here reads or searches a folder: a file is looked for only by the
//! name that the conversation gave it, on a thread of its own.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use eframe::egui;
use made_chat::{
    may_name_file, FileChangeKind, Image, ImageSource, Item, ItemId, ItemKind, ItemState,
};
use made_explorer::media::{classify, MediaKind};

use super::item::{leads_to, target, GONE, REFUSED};
use crate::browser::{page_kind, PageKind};
use crate::rendered_images::{data_address_bytes, Named};
use crate::rendered_view::document::Document;

/// A file is looked for again after this many seconds, when it is drawn.
const AGAIN: f64 = 2.0;
/// Items at the end that are looked at in every frame. Those before change no
/// more.
const LAST: usize = 64;

/// Something that the agent made or showed.
#[derive(Clone, PartialEq)]
pub(super) enum Thing {
    Image(Image),
    File(PathBuf, PageKind),
}

/// The images that a text shows.
pub(super) fn images_of(document: &Document, folder: &Path) -> Vec<Image> {
    let images = document.images().map(|(image, alt)| {
        let source = match image {
            Named::Web(address) => ImageSource::Remote(address.into()),
            Named::File(Some(file)) => ImageSource::File(target(file, folder).into()),
            Named::Drive(path) => ImageSource::File(PathBuf::from(path).into()),
            Named::File(None) => ImageSource::Missing,
            Named::Data(address) => {
                data_address_bytes(address).map_or(ImageSource::Missing, |bytes| {
                    ImageSource::Data {
                        media_type: "image/*".into(),
                        bytes: bytes.into(),
                    }
                })
            }
        };
        let name = (!alt.is_empty()).then(|| alt.into());
        Image { source, name }
    });
    images.collect()
}

/// The files for the browser that the links of a text lead to, each once.
pub(super) fn files_of(document: &Document, folder: &Path) -> Vec<(PathBuf, PageKind)> {
    let mut files: Vec<(PathBuf, PageKind)> = Vec::new();
    for link in document.links() {
        let Some((path, _)) = leads_to(link, folder) else {
            continue;
        };
        if let Some(kind) = page_kind(&path) {
            if !files.iter().any(|(known, _)| *known == path) {
                files.push((path, kind));
            }
        }
    }
    files
}

/// What the agent made or showed with `item`. Images of the user and other
/// files that changed are none of it.
pub(super) fn things_of(item: &Item, folder: &Path) -> Vec<Thing> {
    let mut things = Vec::new();
    let mut add = |image: Image| {
        let source = match image.source {
            ImageSource::Missing => return,
            ImageSource::File(path) => ImageSource::File(folder.join(path.as_path()).into()),
            other => other,
        };
        things.push(Thing::Image(Image { source, ..image }));
    };
    match &item.kind {
        ItemKind::Answer(answer) => {
            answer.images.iter().cloned().for_each(&mut add);
            if item.state != ItemState::Running && may_name_file(&answer.text) {
                let document = Document::read(&answer.text);
                images_of(&document, folder).into_iter().for_each(&mut add);
                let files = files_of(&document, folder).into_iter();
                things.extend(files.map(|(path, kind)| Thing::File(path, kind)));
            }
        }
        ItemKind::Tool(tool) => {
            tool.images.iter().cloned().for_each(&mut add);
            if item.state == ItemState::Done {
                for change in &tool.changes {
                    if change.kind == FileChangeKind::Deleted {
                        continue;
                    }
                    let path = folder.join(change.path.as_path());
                    if let Some(kind) = page_kind(&path) {
                        things.push(Thing::File(path, kind));
                    } else if let Some(MediaKind::Image(_) | MediaKind::Svg) = classify(&path) {
                        let source = ImageSource::File(path.into());
                        things.push(Thing::Image(Image { source, name: None }));
                    }
                }
            }
        }
        _ => {}
    }
    things
}

/// Tells which items of a list to look at again.
#[derive(Default)]
pub(super) struct Watch {
    seen: Option<(ItemId, ItemId, usize)>,
}

impl Watch {
    /// The first item that may be another one than last time. 0 when others
    /// came or went than at the end.
    pub(super) fn changed_from(&mut self, items: &VecDeque<Item>) -> usize {
        let (Some(first), Some(last)) = (items.front(), items.back()) else {
            self.seen = None;
            return 0;
        };
        let from = match &self.seen {
            Some((start, end, count))
                if *start == first.id && items.get(count - 1).is_some_and(|it| it.id == *end) =>
            {
                (*count).min(items.len().saturating_sub(LAST))
            }
            _ => 0,
        };
        let same = self.seen.as_ref().is_some_and(|(start, end, count)| {
            *count == items.len() && *start == first.id && *end == last.id
        });
        if !same {
            self.seen = Some((first.id.clone(), last.id.clone(), items.len()));
        }
        from
    }
}

/// What is known of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileLook {
    Waiting,
    Gone,
    /// Made may not read it.
    Refused,
    /// Its size, and when it was written.
    Here(u64, Option<SystemTime>),
}

impl FileLook {
    /// What is said in the place of a file that cannot be had.
    pub(super) fn missing(self) -> Option<&'static str> {
        match self {
            Self::Gone => Some(GONE),
            Self::Refused => Some(REFUSED),
            Self::Waiting | Self::Here(..) => None,
        }
    }

    /// Looks at the disk, so never on the thread of the window.
    pub(super) fn of(path: &Path) -> Self {
        match std::fs::metadata(path) {
            Ok(known) if known.is_file() => Self::Here(known.len(), known.modified().ok()),
            _ => Self::Gone,
        }
    }
}

/// The files of a conversation on another computer. Its functions wait for the
/// answer, on threads for that, and return `None` when none comes.
pub trait FarFiles: Send + Sync {
    /// In the order of `paths`.
    fn look(&self, paths: &[PathBuf]) -> Option<Vec<FileLook>>;
    /// The content of an image.
    fn read(&self, path: &Path) -> Option<Vec<u8>>;
    /// Whether it reads files of this computer, not another one.
    fn is_local(&self) -> bool {
        false
    }
}

/// The files of a local conversation: only inside the workspace root, the
/// supported TUI roots, or folders allowed read-only for this Made session.
pub struct LocalFiles {
    root: PathBuf,
    shared: crate::tab_mode::TabModes,
}

impl LocalFiles {
    pub fn new(root: PathBuf, shared: crate::tab_mode::TabModes) -> Self {
        Self { root, shared }
    }

    fn folder_allowed(&self, folder: &Path) -> bool {
        let root = std::fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
        if folder.starts_with(&root) {
            return true;
        }
        let tui_roots = crate::outside::local_tui_roots();
        if crate::outside::under_any(folder, &tui_roots) {
            return true;
        }
        self.shared.outside_local(folder) == Some(true)
    }

    fn allowed(&self, canonical: &Path) -> bool {
        if self.folder_allowed(canonical) {
            return true;
        }
        canonical
            .parent()
            .is_some_and(|folder| self.folder_allowed(folder))
    }
}

impl FarFiles for LocalFiles {
    fn look(&self, paths: &[PathBuf]) -> Option<Vec<FileLook>> {
        let looks = paths
            .iter()
            .map(|path| {
                let canonical = std::fs::canonicalize(path).ok();
                let target = canonical.as_deref().unwrap_or(path.as_path());
                match std::fs::metadata(target) {
                    Ok(known) if known.is_file() => {
                        let media =
                            matches!(classify(target), Some(MediaKind::Image(_) | MediaKind::Svg));
                        if media
                            && !canonical
                                .as_deref()
                                .is_some_and(|canonical| self.allowed(canonical))
                        {
                            FileLook::Refused
                        } else {
                            FileLook::Here(known.len(), known.modified().ok())
                        }
                    }
                    _ => FileLook::Gone,
                }
            })
            .collect();
        Some(looks)
    }

    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        let canonical = std::fs::canonicalize(path).ok()?;
        if !self.allowed(&canonical) {
            return None;
        }
        super::images::read(&canonical)
    }

    fn is_local(&self) -> bool {
        true
    }
}

/// The files that were looked for.
#[derive(Default)]
pub(super) struct Files {
    /// Where they are, when that is not here.
    pub(super) far: Option<Arc<dyn FarFiles>>,
    known: HashMap<PathBuf, (FileLook, f64)>,
    wanted: Vec<(PathBuf, FileLook)>,
    running: Option<Receiver<Vec<(PathBuf, FileLook)>>>,
}

impl Files {
    /// Whether the files are those of this computer, whether read directly or
    /// through the local gate.
    pub(super) fn local(&self) -> bool {
        self.far.as_ref().is_none_or(|far| far.is_local())
    }

    /// What is known of `path`. It is looked for when that was long ago.
    pub(super) fn look(&mut self, path: &Path, now: f64) -> FileLook {
        let known = self.known.get(path).copied();
        let look = known.map_or(FileLook::Waiting, |(look, _)| look);
        let old = known.is_none_or(|(_, at)| now - at >= AGAIN);
        if old && !self.wanted.iter().any(|(wanted, _)| wanted == path) {
            self.wanted.push((path.to_path_buf(), look));
        }
        look
    }

    /// Whether `path` was not there when it was looked for last.
    pub(super) fn is_missing(&self, path: &Path) -> bool {
        let known = self.known.get(path);
        known.is_some_and(|(look, _)| look.missing().is_some())
    }

    /// Looks for all of them again when they are drawn.
    pub(super) fn forget_times(&mut self) {
        for (_, at) in self.known.values_mut() {
            *at = f64::NEG_INFINITY;
        }
    }

    /// Takes what was found and looks for what is wanted, once a frame.
    pub(super) fn step(&mut self, ctx: &egui::Context, now: f64) {
        if let Some(running) = &self.running {
            match running.try_recv() {
                Ok(found) => {
                    self.running = None;
                    for (path, look) in found {
                        let before = self.known.insert(path, (look, now));
                        if before.is_none_or(|(before, _)| before != look) {
                            ctx.request_repaint();
                        }
                    }
                }
                Err(TryRecvError::Disconnected) => self.running = None,
                Err(TryRecvError::Empty) => {
                    // An answer from far away wakes the window by itself.
                    if self.far.is_none()
                        && self
                            .wanted
                            .iter()
                            .any(|(_, look)| *look == FileLook::Waiting)
                    {
                        ctx.request_repaint_after(Duration::from_millis(100));
                    }
                }
            }
        }
        if self.wanted.is_empty() || self.running.is_some() {
            return;
        }
        let wanted = std::mem::take(&mut self.wanted);
        let (sender, found) = mpsc::channel();
        let wake = crate::wake::ambient();
        let far = self.far.clone();
        let started = std::thread::Builder::new()
            .name("made-chat-files".to_owned())
            .spawn(move || {
                let (paths, before): (Vec<_>, Vec<_>) = wanted.into_iter().unzip();
                let looks = match far {
                    Some(far) => far.look(&paths).unwrap_or_else(|| before.clone()),
                    None => paths.iter().map(|path| FileLook::of(path)).collect(),
                };
                let changed = looks != before;
                let looks: Vec<_> = paths.into_iter().zip(looks).collect();
                // The chat may be gone already.
                let _ = sender.send(looks);
                // An idle window stays idle when nothing is new.
                if changed {
                    wake.wake();
                }
            });
        self.running = started.is_ok().then_some(found);
    }
}
