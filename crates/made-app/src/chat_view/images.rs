//! The images of a conversation, drawn small.
//!
//! What was decoded is held for the whole window, at most [`MOST_DECODED`]
//! bytes over all chats, and leaves with its chat. An image on another server
//! is named, and loaded only when the user asks.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use eframe::egui::{self, ColorImage, Id, TextureHandle, TextureId, TextureOptions, Vec2};
use made_chat::{Image, ImageSource};
use made_explorer::media::MEDIA_SIZE_LIMIT;

/// Decoded pixels of all chats of a window.
pub(super) const MOST_DECODED: usize = 64 * 1024 * 1024;
/// Longest side of a decoded image, in pixels.
const LONGEST: u32 = 1024;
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
}

enum State {
    Waiting(Receiver<Option<ColorImage>>),
    /// Decoded; the pixels may have left again.
    Known(Vec2),
    /// The user asked for it, and it is on its way.
    Asked,
    Missing,
}

struct Entry {
    state: State,
    bytes: Option<Arc<[u8]>>,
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
    owner: u64,
    entries: HashMap<Key, Entry>,
    shelf: Option<Shelf>,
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

fn read(path: &PathBuf) -> Option<Vec<u8>> {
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

impl Images {
    pub(super) fn new(owner: u64) -> Self {
        Self {
            owner,
            entries: HashMap::new(),
            shelf: None,
        }
    }

    pub(super) fn look(&mut self, ctx: &egui::Context, source: &ImageSource) -> Look {
        let Some(key) = key(source) else {
            return Look::Missing;
        };
        let running = self
            .entries
            .values()
            .filter(|entry| matches!(entry.state, State::Waiting(_)))
            .count();
        let shelf = self.shelf.get_or_insert_with(|| Shelf::of(ctx)).clone();
        if !self.entries.contains_key(&key) {
            let bytes = match source {
                ImageSource::Data { bytes, .. } => Some(Arc::clone(bytes)),
                ImageSource::Remote(_) => return Look::Unasked,
                _ => None,
            };
            if running >= AT_ONCE {
                return Look::Waiting;
            }
            if self.entries.len() >= MOST_KNOWN {
                // They are decoded again when they are looked at.
                let held = shelf.lock();
                self.entries.retain(|key, entry| {
                    matches!(entry.state, State::Waiting(_) | State::Asked)
                        || matches!(key, Key::Remote(_))
                        || held.iter().any(|held| held.key == *key)
                });
            }
            let state = start(&key, bytes.clone());
            self.entries.insert(key.clone(), Entry { state, bytes });
            return Look::Waiting;
        }
        let Some(entry) = self.entries.get_mut(&key) else {
            return Look::Waiting;
        };
        let frame = ctx.cumulative_frame_nr();
        match &entry.state {
            State::Asked => Look::Waiting,
            State::Missing => Look::Missing,
            State::Known(size) => {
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
                    entry.state = start(&key, entry.bytes.clone());
                }
                Look::Waiting
            }
            State::Waiting(result) => match result.try_recv() {
                Ok(Some(image)) => {
                    let size = Vec2::new(image.size[0] as f32, image.size[1] as f32);
                    let bytes = image.size[0] * image.size[1] * 4;
                    let texture =
                        ctx.load_texture("made-chat-image", image, TextureOptions::LINEAR);
                    let id = texture.id();
                    let mut held = shelf.lock();
                    make_room(&mut held, bytes);
                    held.push(Held {
                        owner: self.owner,
                        key,
                        texture,
                        bytes,
                        used: frame,
                    });
                    entry.state = State::Known(size);
                    Look::Shown(id, size)
                }
                Ok(None) | Err(TryRecvError::Disconnected) => {
                    entry.state = State::Missing;
                    Look::Missing
                }
                Err(TryRecvError::Empty) => Look::Waiting,
            },
        }
    }

    /// The user asked for an image on another server.
    pub(super) fn ask(&mut self, address: &str) {
        let entry = Entry {
            state: State::Asked,
            bytes: None,
        };
        self.entries.insert(Key::Remote(address.to_owned()), entry);
    }

    /// It is here, or cannot be had.
    pub(super) fn arrived(&mut self, address: &str, bytes: Option<Arc<[u8]>>) {
        let key = Key::Remote(address.to_owned());
        let state = match &bytes {
            Some(_) => start(&key, bytes.clone()),
            None => State::Missing,
        };
        self.entries.insert(key, Entry { state, bytes });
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

fn start(key: &Key, bytes: Option<Arc<[u8]>>) -> State {
    let path = match key {
        Key::File(path) => Some(path.clone()),
        _ => None,
    };
    let (sender, result) = mpsc::channel();
    let wake = crate::wake::ambient();
    let spawned = std::thread::Builder::new()
        .name("made-chat-image".to_owned())
        .spawn(move || {
            let bytes = match (bytes, path) {
                (Some(bytes), _) => Some(bytes.to_vec()),
                (None, Some(path)) => read(&path),
                (None, None) => None,
            };
            let image = bytes.and_then(|bytes| crate::rendered_images::site_icon(bytes, LONGEST));
            // The chat may be gone already.
            let _ = sender.send(image);
            wake.wake();
        });
    match spawned {
        Ok(_) => State::Waiting(result),
        Err(_) => State::Missing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
