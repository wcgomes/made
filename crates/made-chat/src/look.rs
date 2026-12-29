//! Looks through a whole conversation for what names a file or has an image,
//! without loading it.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::items::images_mut;
use crate::{Diff, Event, Image, ImageSource, Item, ItemKind, Output, ToolUse};

/// How much of a stored conversation is read for it,
pub(crate) const MOST_READ: u64 = 512 * 1024 * 1024;
/// and how many bytes of images are kept.
const MOST_IMAGES: usize = 64 * 1024 * 1024;

/// Whether a text may name an image or a file, before it is parsed for that.
pub fn may_name_file(text: &str) -> bool {
    text.contains("](") || text.contains("![") || text.contains("]:") || text.contains('<')
}

/// What names files or has images in a conversation that is not open here.
#[derive(Default, Serialize, Deserialize)]
pub struct Found {
    /// Oldest first, without the rest of what they say.
    pub items: VecDeque<Item>,
    /// Nothing before them was left out.
    pub whole: bool,
    /// The interface that shows it also runs something in the background, which
    /// ends with it.
    pub runs: bool,
}

impl Found {
    /// See [`Event::images_mut`].
    pub fn images_mut(&mut self) -> Vec<&mut Image> {
        let items = self.items.iter_mut();
        items.flat_map(|item| images_mut(&mut item.kind)).collect()
    }

    pub(crate) fn event(self) -> Event {
        let Self { items, whole, .. } = self;
        Event::Earlier { items, whole }
    }
}

/// What was found so far, going back from the end.
#[derive(Default)]
pub(crate) struct Finds {
    items: VecDeque<Item>,
    images: usize,
}

impl Finds {
    /// Takes the next older items, oldest first. False when no more is kept.
    pub(crate) fn take(&mut self, items: Vec<Item>) -> bool {
        for item in items.into_iter().rev().filter_map(trace) {
            let images = match &item.kind {
                ItemKind::Answer(answer) => &answer.images,
                ItemKind::Tool(tool) => &tool.images,
                _ => continue,
            };
            self.images += images.iter().map(size).sum::<usize>();
            if self.images > MOST_IMAGES {
                return false;
            }
            self.items.push_front(item);
        }
        true
    }

    /// `whole` says that nothing was left out.
    pub(crate) fn event(self, whole: bool) -> Event {
        self.found(whole).event()
    }

    pub(crate) fn found(self, whole: bool) -> Found {
        Found {
            items: self.items,
            whole,
            runs: false,
        }
    }
}

fn size(image: &Image) -> usize {
    match &image.source {
        ImageSource::Data { bytes, .. } => bytes.len(),
        _ => 0,
    }
}

/// The part of an item that names files or has images, if it does.
fn trace(mut item: Item) -> Option<Item> {
    match &mut item.kind {
        ItemKind::Answer(answer) if !answer.images.is_empty() || may_name_file(&answer.text) => {}
        ItemKind::Tool(tool) if !tool.images.is_empty() || !tool.changes.is_empty() => {
            tool.what = ToolUse::Other("".into());
            tool.description = None;
            tool.input = None;
            tool.output = Output::default();
            for change in &mut tool.changes {
                change.diff = Diff::Unknown;
            }
        }
        _ => return None,
    }
    Some(item)
}
