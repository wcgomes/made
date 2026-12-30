//! The images of a conversation, drawn small.
//!
//! What was decoded is held for the whole window, at most [`MOST_DECODED`]
//! bytes over all chats, and leaves with its chat. An image on another server
//! is named, and loaded only when the user asks.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use eframe::egui::{self, ColorImage, Id, TextureHandle, TextureId, TextureOptions, Vec2};
use made_chat::{Image, ImageSource};
use made_explorer::media::MEDIA_SIZE_LIMIT;

use super::files::{FarFiles, FileLook};

/// Decoded pixels of all chats of a window.
pub(super) const MOST_DECODED: usize = 64 * 1024 * 1024;
/// Encoded images from other servers, for one chat. The conversation bounds
/// its own.
const MOST_REMOTE: usize = 64 * 1024 * 1024;
/// Longest side of a decoded image, in pixels.
const LONGEST: u32 = 1024;
/// The same for one among many.
const LONGEST_SMALL: u32 = 480;
/// Images remembered for one chat before those out of sight are forgotten.
const MOST_KNOWN: usize = 200;
/// Images decoded at once, for one chat.
const AT_ONCE: usize = 2;

#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    /// Where the bytes are, which `Entry::bytes` keeps there.
    Data(usize),
    File(PathBuf),
    Remote(String),
    /// The same image with fewer pixels, for a place among many.
    Small(Box<Self>),
}

enum State {
    Waiting(Receiver<Loaded>),
    /// Decoded; the pixels may have left again.
    Known {
        size: Vec2,
        moves: bool,
    },
    /// The user asked for it, and it is on its way.
    Asked,
    Missing,
}

/// The first picture of an image, and whether more follow.
struct Decoded {
    image: ColorImage,
    moves: bool,
}

/// What came of an image, and what its file was before it was read.
struct Loaded {
    file: FileLook,
    image: Option<Decoded>,
}

struct Entry {
    state: State,
    /// The file that `state` is of.
    file: FileLook,
    /// What the file was found to be last. The image is read again once when
    /// that is something else.
    found: FileLook,
    /// It is read again, while the one from before stays.
    next: Option<Receiver<Loaded>>,
    bytes: Option<Arc<[u8]>>,
    /// When it was looked at last, by [`Images::looks`].
    looked: u64,
}

struct Held {
    owner: u64,
    key: Key,
    texture: TextureHandle,
    bytes: usize,
    used: u64,
}

/// The decoded images of a window.
#[derive(Default, Clone)]
struct Shelf(Arc<Mutex<Vec<Held>>>);

impl Shelf {
    fn of(ctx: &egui::Context) -> Self {
        ctx.data_mut(|data| {
            data.get_temp_mut_or_default::<Self>(Id::unique("made-chat-images"))
                .clone()
        })
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Held>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the place of an image shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Look {
    Waiting,
    Missing,
    /// On another server, and not asked for.
    Unasked,
    Shown(TextureId, Vec2),
}

pub(super) struct Images {
    /// Where the files are, when that is not here.
    pub(super) far: Option<Arc<dyn FarFiles>>,
    owner: u64,
    entries: HashMap<Key, Entry>,
    shelf: Option<Shelf>,
    looks: u64,
}

impl Drop for Images {
    fn drop(&mut self) {
        if let Some(shelf) = &self.shelf {
            shelf.lock().retain(|held| held.owner != self.owner);
        }
    }
}

fn key(source: &ImageSource) -> Option<Key> {
    Some(match source {
        ImageSource::Data { bytes, .. } => Key::Data(bytes.as_ptr() as usize),
        ImageSource::File(path) => Key::File(path.to_path_buf()),
        ImageSource::Remote(address) => Key::Remote(address.to_string()),
        ImageSource::Missing => return None,
    })
}

pub(super) fn read(path: &PathBuf) -> Option<Vec<u8>> {
    // A pipe or a device is no image, and opening one may wait for ever.
    let known = std::fs::metadata(path).ok()?;
    if !known.is_file() || known.len() > MEDIA_SIZE_LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(MEDIA_SIZE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MEDIA_SIZE_LIMIT).then_some(bytes)
}

impl Entry {
    const fn new(state: State, bytes: Option<Arc<[u8]>>, looked: u64) -> Self {
        Self {
            state,
            file: FileLook::Waiting,
            found: FileLook::Waiting,
            next: None,
            bytes,
            looked,
        }
    }

    /// Takes what was read, with its pixels.
    fn take(
        &mut self,
        ctx: &egui::Context,
        shelf: &Shelf,
        owner: u64,
        key: Key,
        loaded: Loaded,
    ) -> Look {
        self.file = loaded.file;
        let Some(Decoded { image, moves }) = loaded.image else {
            self.state = State::Missing;
            return Look::Missing;
        };
        let size = Vec2::new(image.size[0] as f32, image.size[1] as f32);
        let bytes = image.size[0] * image.size[1] * 4;
        let texture = ctx.load_texture("made-chat-image", image, TextureOptions::LINEAR);
        let id = texture.id();
        let mut held = shelf.lock();
        make_room(&mut held, bytes);
        held.push(Held {
            owner,
            key,
            texture,
            bytes,
            used: ctx.cumulative_frame_nr(),
        });
        self.state = State::Known { size, moves };
        Look::Shown(id, size)
    }
}

impl Images {
    pub(super) fn new(owner: u64) -> Self {
        Self {
            far: None,
            owner,
            entries: HashMap::new(),
            shelf: None,
            looks: 0,
        }
    }

    /// Forgets an image with its pixels: the next one may have its place in
    /// memory, and with it its key.
    fn forget(&mut self, key: &Key) {
        self.entries.remove(key);
        if let Some(shelf) = &self.shelf {
            let mut held = shelf.lock();
            held.retain(|held| held.owner != self.owner || held.key != *key);
        }
    }

    /// Forgets the images that the conversation has no more.
    fn forget_gone(&mut self) {
        let gone = self.entries.iter().filter(|(key, entry)| {
            let bytes = entry.bytes.as_ref();
            // Large and small hold the same bytes.
            let both = match key {
                Key::Data(_) => self
                    .entries
                    .contains_key(&Key::Small(Box::new((*key).clone()))),
                Key::Small(large) => self.entries.contains_key(large),
                _ => false,
            };
            matches!(key, Key::Data(_) | Key::Small(_))
                && bytes.is_some_and(|it| Arc::strong_count(it) == 1 + usize::from(both))
        });
        for key in gone.map(|(key, _)| key.clone()).collect::<Vec<_>>() {
            self.forget(&key);
        }
    }

    /// Forgets the images from other servers that were not looked at for
    /// longest, while they are too many. The user can ask for them again.
    fn limit_remote(&mut self) {
        loop {
            let remote = self.entries.iter().filter_map(|(key, entry)| {
                let bytes = entry.bytes.as_ref()?.len();
                matches!(key, Key::Remote(_)).then_some((key, entry.looked, bytes))
            });
            let (mut total, mut oldest) = (0, None);
            for (key, looked, bytes) in remote {
                total += bytes;
                if oldest.is_none_or(|(_, before)| looked < before) {
                    oldest = Some((key, looked));
                }
            }
            let Some((key, _)) = oldest.filter(|_| total > MOST_REMOTE) else {
                return;
            };
            let key = key.clone();
            self.forget(&key);
        }
    }

    /// The image with few pixels, for a place among many. One of another server
    /// that is not here shows as not asked for.
    pub(super) fn look_small(&mut self, ctx: &egui::Context, source: &ImageSource) -> Look {
        if let ImageSource::Remote(_) = source {
            return self.look(ctx, source);
        }
        match key(source) {
            Some(large) => self.look_at(ctx, source, Key::Small(Box::new(large))),
            None => Look::Missing,
        }
    }

    pub(super) fn look(&mut self, ctx: &egui::Context, source: &ImageSource) -> Look {
        match key(source) {
            Some(key) => self.look_at(ctx, source, key),
            None => Look::Missing,
        }
    }

    /// Reads an image again whose file is now `found`.
    pub(super) fn follow(&mut self, path: &Path, found: FileLook) {
        let large = Key::File(path.to_path_buf());
        let running = self.running();
        for key in [Key::Small(Box::new(large.clone())), large] {
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            let settled = matches!(entry.state, State::Known { .. } | State::Missing);
            if !settled || entry.next.is_some() || entry.found == found {
                continue;
            }
            if entry.file != found {
                if running >= AT_ONCE {
                    continue;
                }
                entry.next = load(&key, self.far.as_ref(), None);
            }
            entry.found = found;
        }
    }

    /// Takes what was read of images that nobody looks at now, which would
    /// keep others from being read.
    fn collect(&mut self, ctx: &egui::Context, shelf: &Shelf) {
        for (key, entry) in &mut self.entries {
            let waiting = match (&entry.next, &entry.state) {
                (Some(next), _) => next,
                (None, State::Waiting(result)) => result,
                _ => continue,
            };
            match waiting.try_recv() {
                Ok(loaded) => {
                    let mine = |held: &Held| held.owner == self.owner && held.key == *key;
                    shelf.lock().retain(|held| !mine(held));
                    entry.next = None;
                    entry.take(ctx, shelf, self.owner, key.clone(), loaded);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) if entry.next.is_some() => entry.next = None,
                Err(TryRecvError::Disconnected) => entry.state = State::Missing,
            }
        }
    }

    fn running(&self) -> usize {
        let entries = self.entries.values();
        entries
            .filter(|entry| matches!(entry.state, State::Waiting(_)) || entry.next.is_some())
            .count()
    }

    fn look_at(&mut self, ctx: &egui::Context, source: &ImageSource, key: Key) -> Look {
        let shelf = self.shelf.get_or_insert_with(|| Shelf::of(ctx)).clone();
        if self.running() >= AT_ONCE {
            self.collect(ctx, &shelf);
        }
        let running = self.running();
        self.looks += 1;
        let looked = self.looks;
        if !self.entries.contains_key(&key) {
            let bytes = match source {
                ImageSource::Data { bytes, .. } => Some(Arc::clone(bytes)),
                ImageSource::Remote(_) => return Look::Unasked,
                _ => None,
            };
            if running >= AT_ONCE {
                return Look::Waiting;
            }
            self.forget_gone();
            if self.entries.len() >= MOST_KNOWN {
                // They are decoded again when they are looked at.
                let held = shelf.lock();
                self.entries.retain(|key, entry| {
                    matches!(entry.state, State::Waiting(_) | State::Asked)
                        || matches!(key, Key::Remote(_))
                        || held.iter().any(|held| held.key == *key)
                });
            }
            let state = start(&key, self.far.as_ref(), bytes.clone());
            self.entries.insert(key, Entry::new(state, bytes, looked));
            return Look::Waiting;
        }
        let Some(entry) = self.entries.get_mut(&key) else {
            return Look::Waiting;
        };
        entry.looked = looked;
        let frame = ctx.cumulative_frame_nr();
        if let Some(next) = &entry.next {
            match next.try_recv() {
                Ok(loaded) => {
                    let mine = |held: &Held| held.owner == self.owner && held.key == key;
                    shelf.lock().retain(|held| !mine(held));
                    entry.next = None;
                    return entry.take(ctx, &shelf, self.owner, key, loaded);
                }
                Err(TryRecvError::Disconnected) => entry.next = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        match &entry.state {
            State::Asked => Look::Waiting,
            State::Missing => Look::Missing,
            State::Known { size, .. } => {
                let size = *size;
                let mut held = shelf.lock();
                let mine = held
                    .iter_mut()
                    .find(|held| held.owner == self.owner && held.key == key);
                if let Some(mine) = mine {
                    mine.used = frame;
                    return Look::Shown(mine.texture.id(), size);
                }
                drop(held);
                if running < AT_ONCE {
                    entry.state = start(&key, self.far.as_ref(), entry.bytes.clone());
                }
                Look::Waiting
            }
            State::Waiting(result) => match result.try_recv() {
                Ok(loaded) => entry.take(ctx, &shelf, self.owner, key, loaded),
                Err(TryRecvError::Disconnected) => {
                    entry.state = State::Missing;
                    Look::Missing
                }
                Err(TryRecvError::Empty) => Look::Waiting,
            },
        }
    }

    /// Whether it is an animation, of which only the first picture shows here.
    pub(super) fn moves(&self, source: &ImageSource) -> bool {
        let Some(large) = key(source) else {
            return false;
        };
        let small = Key::Small(Box::new(large.clone()));
        [large, small].iter().any(|key| {
            let entry = self.entries.get(key);
            entry.is_some_and(|entry| matches!(entry.state, State::Known { moves: true, .. }))
        })
    }

    /// The user asked for an image on another server.
    pub(super) fn ask(&mut self, address: &str) {
        let entry = Entry::new(State::Asked, None, self.looks);
        self.entries.insert(Key::Remote(address.to_owned()), entry);
    }

    /// It is here, or cannot be had.
    pub(super) fn arrived(&mut self, address: &str, bytes: Option<Arc<[u8]>>) {
        let key = Key::Remote(address.to_owned());
        let state = match &bytes {
            Some(_) => start(&key, self.far.as_ref(), bytes.clone()),
            None => State::Missing,
        };
        self.looks += 1;
        let entry = Entry::new(state, bytes, self.looks);
        self.entries.insert(key, entry);
        self.limit_remote();
    }

    /// The image with its bytes, when it came from another server.
    pub(super) fn with_bytes(&self, image: &Image) -> Image {
        let bytes = key(&image.source)
            .filter(|key| matches!(key, Key::Remote(_)))
            .and_then(|key| self.entries.get(&key)?.bytes.clone());
        match bytes {
            Some(bytes) => Image {
                source: ImageSource::Data {
                    media_type: "image/*".into(),
                    bytes,
                },
                name: image.name.clone(),
            },
            None => image.clone(),
        }
    }
}

/// Lets those go that were not looked at for longest, until `bytes` fit.
fn make_room(held: &mut Vec<Held>, bytes: usize) {
    let mut total: usize = held.iter().map(|held| held.bytes).sum();
    while total + bytes > MOST_DECODED && !held.is_empty() {
        let oldest = held
            .iter()
            .enumerate()
            .min_by_key(|(_, held)| held.used)
            .map_or(0, |(index, _)| index);
        total -= held.swap_remove(oldest).bytes;
    }
}

fn start(key: &Key, far: Option<&Arc<dyn FarFiles>>, bytes: Option<Arc<[u8]>>) -> State {
    load(key, far, bytes).map_or(State::Missing, State::Waiting)
}

/// Reads and decodes on a thread of its own.
fn load(
    key: &Key,
    far: Option<&Arc<dyn FarFiles>>,
    bytes: Option<Arc<[u8]>>,
) -> Option<Receiver<Loaded>> {
    let (key, longest) = match key {
        Key::Small(large) => (&**large, LONGEST_SMALL),
        _ => (key, LONGEST),
    };
    let path = match key {
        Key::File(path) => Some(path.clone()),
        _ => None,
    };
    let (sender, result) = mpsc::channel();
    let wake = crate::wake::ambient();
    let far = far.cloned();
    let spawned = std::thread::Builder::new()
        .name("made-chat-image".to_owned())
        .spawn(move || {
            let file = match (&path, &far) {
                (None, _) => FileLook::Waiting,
                (Some(path), None) => FileLook::of(path),
                (Some(path), Some(far)) => {
                    let look = far.look(std::slice::from_ref(path));
                    look.and_then(|look| look.first().copied())
                        .unwrap_or(FileLook::Waiting)
                }
            };
            let bytes = match (bytes, path) {
                (Some(bytes), _) => Some(bytes.to_vec()),
                (None, Some(path)) => match far {
                    Some(far) => far.read(&path),
                    None => read(&path),
                },
                (None, None) => None,
            };
            let image = bytes.and_then(|bytes| {
                let moves = moves(&bytes);
                let image = crate::rendered_images::site_icon(bytes, longest)?;
                Some(Decoded { image, moves })
            });
            // The chat may be gone already.
            let _ = sender.send(Loaded { file, image });
            wake.wake();
        });
    spawned.is_ok().then_some(result)
}

/// Whether the bytes of a GIF or a WebP hold more than one picture.
fn moves(bytes: &[u8]) -> bool {
    if bytes.starts_with(b"RIFF") && bytes.get(8..16) == Some(b"WEBPVP8X") {
        return bytes.get(20).is_some_and(|flags| flags & 0x02 != 0);
    }
    bytes.starts_with(b"GIF8") && count_pictures(bytes).is_some_and(|count| count > 1)
}

/// The pictures of a GIF, counted to two.
fn count_pictures(bytes: &[u8]) -> Option<usize> {
    let table = |flags: u8| {
        if flags & 0x80 == 0 {
            0
        } else {
            3_usize << ((flags & 0x07) + 1)
        }
    };
    let mut at = 13 + table(*bytes.get(10)?);
    let mut count = 0;
    while count < 2 {
        match bytes.get(at) {
            // An extension: its label, then its blocks.
            Some(0x21) => at += 2,
            // A picture: its place, its colors and the size of its codes.
            Some(0x2C) => {
                count += 1;
                at += 11 + table(*bytes.get(at + 9)?);
            }
            _ => break,
        }
        while let Some(length) = bytes.get(at) {
            at += 1 + usize::from(*length);
            if *length == 0 {
                break;
            }
        }
    }
    Some(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GIF of one point with this many pictures.
    pub(super) fn gif(pictures: usize) -> Vec<u8> {
        let mut file = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff".to_vec();
        for _ in 0..pictures {
            file.extend(b"\x21\xf9\x04\x00\x0a\x00\x00\x00");
            file.extend(b"\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00");
        }
        file.push(0x3B);
        file
    }

    #[test]
    fn an_animation_is_told_from_a_picture() {
        assert!(!moves(&gif(1)) && moves(&gif(2)) && moves(&gif(9)));
        assert!(!moves(&gif(2)[..24]), "cut off");
        let webp = |flags: u8| {
            let mut file = b"RIFF\x00\x00\x00\x00WEBPVP8X\x0a\x00\x00\x00".to_vec();
            file.push(flags);
            file
        };
        assert!(moves(&webp(0x12)) && !moves(&webp(0x10)) && !moves(b"RIFF"));
        let ctx = egui::Context::default();
        let mut images = Images::new(1);
        let source = ImageSource::Data {
            media_type: "image/gif".into(),
            bytes: gif(3).into(),
        };
        assert!(matches!(wait(&mut images, &ctx, &source), Look::Shown(..)));
        assert!(images.moves(&source));
    }

    fn wait(images: &mut Images, ctx: &egui::Context, source: &ImageSource) -> Look {
        for _ in 0..1000 {
            let look = images.look(ctx, source);
            if look != Look::Waiting {
                return look;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the image did not arrive");
    }

    fn bmp(side: u32, shade: u8) -> ImageSource {
        // An uncompressed bitmap of 24 bits.
        let row = (side * 3).div_ceil(4) * 4;
        let size = 54 + row * side;
        let mut file = b"BM".to_vec();
        file.extend(size.to_le_bytes());
        file.extend([0; 4]);
        file.extend(54_u32.to_le_bytes());
        file.extend(40_u32.to_le_bytes());
        file.extend(side.to_le_bytes());
        file.extend(side.to_le_bytes());
        file.extend([1, 0, 24, 0]);
        file.extend([0; 24]);
        file.resize(size as usize, shade);
        ImageSource::Data {
            media_type: "image/bmp".into(),
            bytes: file.into(),
        }
    }

    #[test]
    fn decoded_images_of_a_window_stay_within_their_bound_and_leave_with_the_chat() {
        let ctx = egui::Context::default();
        let (mut one, mut two) = (Images::new(1), Images::new(2));
        let sources: Vec<ImageSource> = (0..20).map(|shade| bmp(1024, shade)).collect();
        for (index, source) in sources.iter().enumerate() {
            let images = if index % 2 == 0 { &mut one } else { &mut two };
            assert!(matches!(wait(images, &ctx, source), Look::Shown(..)));
            ctx.run_ui(egui::RawInput::default(), |_| {})
                .textures_delta
                .clear();
        }
        let shelf = Shelf::of(&ctx);
        let total = |shelf: &Shelf| shelf.lock().iter().map(|held| held.bytes).sum::<usize>();
        assert!(total(&shelf) <= MOST_DECODED);
        // One that had to go comes back when it is looked at.
        assert!(matches!(wait(&mut one, &ctx, &sources[0]), Look::Shown(..)));
        drop((one, two));
        assert_eq!(total(&shelf), 0);
    }

    #[test]
    fn encoded_images_leave_with_the_conversation_and_remote_ones_have_a_bound() {
        let ctx = egui::Context::default();
        let mut images = Images::new(1);
        let gone = bmp(8, 1);
        assert!(matches!(wait(&mut images, &ctx, &gone), Look::Shown(..)));
        drop(gone);
        let kept = bmp(8, 2);
        assert!(matches!(wait(&mut images, &ctx, &kept), Look::Shown(..)));
        assert_eq!(images.entries.len(), 1);
        assert_eq!(Shelf::of(&ctx).lock().len(), 1);

        let address = |index: usize| format!("https://example.org/{index}.png");
        let remote = |index: usize| ImageSource::Remote(address(index).as_str().into());
        let large: Arc<[u8]> = vec![0; MOST_REMOTE / 4].into();
        for index in 0..4 {
            images.arrived(&address(index), Some(Arc::clone(&large)));
        }
        // Looking at the first one makes the second one the oldest.
        images.look(&ctx, &remote(0));
        images.arrived(&address(4), Some(large));
        assert_ne!(images.look(&ctx, &remote(0)), Look::Unasked);
        assert_eq!(images.look(&ctx, &remote(1)), Look::Unasked);
        assert_ne!(images.look(&ctx, &remote(4)), Look::Unasked);
    }

    #[test]
    fn a_remote_image_waits_for_the_user_and_a_broken_one_is_missing() {
        let ctx = egui::Context::default();
        let mut images = Images::new(1);
        let remote = ImageSource::Remote("https://example.org/a.png".into());
        assert_eq!(images.look(&ctx, &remote), Look::Unasked);
        images.ask("https://example.org/a.png");
        assert_eq!(images.look(&ctx, &remote), Look::Waiting);
        images.arrived("https://example.org/a.png", None);
        assert_eq!(images.look(&ctx, &remote), Look::Missing);
        let file = ImageSource::File("/nowhere/at/all.png".into());
        assert_eq!(wait(&mut images, &ctx, &file), Look::Missing);
        assert_eq!(images.look(&ctx, &ImageSource::Missing), Look::Missing);
    }
}
