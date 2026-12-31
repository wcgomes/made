//! The lists of items: the main one and one per subagent, with an index, so
//! that no event walks a list.

use std::collections::{HashMap, VecDeque};
use std::time::SystemTime;

use crate::{
    Image, ImageSource, Item, ItemChange, ItemId, ItemKind, ItemState, Made, TaskId, TaskState,
    Text, What,
};

/// Encoded images kept of one conversation. The oldest go first.
pub const MAX_IMAGES: usize = 128 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Items {
    /// The time of what the agent is telling, see [`Items::date`].
    pub(crate) now: Option<SystemTime>,
    main: List,
    tasks: HashMap<TaskId, List>,
    index: HashMap<ItemId, Place>,
    /// Task lists that took the place of an earlier one of the same answer.
    renewed: HashMap<ItemId, ItemId>,
    /// Identifiers of the unfinished items, which are few.
    open: Vec<ItemId>,
    pictures: Pictures,
    revisions: u64,
}

/// The items that hold encoded images.
#[derive(Default)]
struct Pictures {
    /// The oldest first.
    order: VecDeque<ItemId>,
    sizes: HashMap<ItemId, usize>,
    total: usize,
}

impl Pictures {
    /// Notes what the item holds now; one that is new is the oldest or the
    /// newest.
    fn note(&mut self, id: &ItemId, size: usize, oldest: bool) {
        if size == 0 {
            return self.forget(id);
        }
        self.total += size;
        match self.sizes.insert(id.clone(), size) {
            Some(before) => self.total -= before,
            None if oldest => self.order.push_front(id.clone()),
            None => self.order.push_back(id.clone()),
        }
    }

    fn forget(&mut self, id: &ItemId) {
        if let Some(size) = self.sizes.remove(id) {
            self.total -= size;
            self.order.retain(|known| known != id);
        }
    }
}

#[derive(Default)]
pub(crate) struct List {
    pub(crate) items: VecDeque<Item>,
    /// The position of the first item. It falls below zero as older ones are
    /// added, so that the positions in the index stay right.
    first: i64,
}

struct Place {
    parent: Option<TaskId>,
    position: i64,
}

impl Items {
    pub(crate) fn list(&self, parent: Option<&TaskId>) -> Option<&List> {
        match parent {
            None => Some(&self.main),
            Some(task) => self.tasks.get(task),
        }
    }

    /// The subagents that have a list.
    pub(crate) fn tasks(&self) -> impl Iterator<Item = &TaskId> {
        self.tasks.keys()
    }

    pub(crate) fn get(&self, id: &ItemId) -> Option<&Item> {
        let place = self.index.get(id)?;
        let list = self.list(place.parent.as_ref())?;
        list.items
            .get(usize::try_from(place.position - list.first).ok()?)
    }

    fn get_mut(&mut self, id: &ItemId) -> Option<&mut Item> {
        let place = self.index.get(id)?;
        let list = match &place.parent {
            None => &mut self.main,
            Some(task) => self.tasks.get_mut(task)?,
        };
        list.items
            .get_mut(usize::try_from(place.position - list.first).ok()?)
    }

    fn list_mut(&mut self, parent: Option<&TaskId>) -> &mut List {
        match parent {
            None => &mut self.main,
            Some(task) => self.tasks.entry(task.clone()).or_default(),
        }
    }

    fn new_revision(&mut self) -> u64 {
        self.revisions += 1;
        self.revisions
    }

    /// Adds an item at the end of its list or updates the known one.
    pub(crate) fn put(&mut self, mut item: Item) -> Option<ItemChange> {
        let mut begins_again = false;
        if let Some(earlier) = self.earlier_list(&item) {
            // The first word of another list counts, also after the end of
            // the one that it renews.
            let before = self.renewed.insert(item.id, earlier.clone());
            begins_again = before.is_none();
            item.id = earlier;
        }
        let revision = self.new_revision();
        let id = item.id.clone();
        let Some(known) = self.get_mut(&id) else {
            item.revision = revision;
            let parent = item.parent.clone();
            self.track(&id, item.state);
            self.pictures.note(&id, image_bytes(&item.kind), false);
            let list = self.list_mut(parent.as_ref());
            let position = list.first + list.items.len() as i64;
            list.items.push_back(item);
            let place = Place {
                parent: parent.clone(),
                position,
            };
            self.index.insert(id.clone(), place);
            return Some(ItemChange {
                id,
                parent,
                what: What::Added,
            });
        };
        if known.state.is_settled() && !item.state.is_settled() && !begins_again {
            return None;
        }
        known.at = item.at.or(known.at);
        let told = item.made.is_some() && item.made != known.made;
        known.made = item.made.or(known.made.take());
        let state = item.state;
        let same = known.state == state && !told;
        known.state = state;
        let what = match update(&mut known.kind, item.kind) {
            Some(What::Replaced) => {
                known.revision = revision;
                What::Replaced
            }
            Some(what) => what,
            None if same => return None,
            None => What::State,
        };
        let parent = known.parent.clone();
        let size = image_bytes(&known.kind);
        self.pictures.note(&id, size, false);
        self.track(&id, state);
        Some(ItemChange { id, parent, what })
    }

    /// The item that shows the task list `item`: that of an earlier one in the
    /// same answer, which it brings up to date.
    fn earlier_list(&self, item: &Item) -> Option<ItemId> {
        if !is_task_list(item) || self.index.contains_key(&item.id) {
            return None;
        }
        if let Some(earlier) = self.renewed.get(&item.id) {
            return Some(earlier.clone());
        }
        let items = &self.list(item.parent.as_ref())?.items;
        let answer = items.iter().rev();
        let mut answer = answer.take_while(|item| !matches!(item.kind, ItemKind::User(_)));
        Some(answer.find(|item| is_task_list(item))?.id.clone())
    }

    pub(crate) fn append(&mut self, id: &ItemId, text: &str) -> Option<ItemChange> {
        let revision = self.new_revision();
        let item = self.get_mut(id)?;
        if text.is_empty() || item.state.is_finished() {
            return None;
        }
        let (from, grew) = match &mut item.kind {
            ItemKind::Answer(answer) => grow(&mut answer.text, text),
            ItemKind::Thinking(thinking) => grow(&mut thinking.text, text),
            ItemKind::Plan(plan) => grow(&mut plan.text, text),
            ItemKind::Tool(tool) => {
                let from = tool.output.len();
                (from, tool.output.push(text))
            }
            _ => return None,
        };
        if !grew {
            item.revision = revision;
        }
        Some(ItemChange {
            id: id.clone(),
            parent: item.parent.clone(),
            what: if grew {
                What::Appended { from }
            } else {
                What::Replaced
            },
        })
    }

    pub(crate) fn set_state(&mut self, id: &ItemId, state: ItemState) -> Option<ItemChange> {
        let shown = self.renewed.get(id).cloned();
        let id = shown.as_ref().unwrap_or(id);
        let item = self.get_mut(id)?;
        if item.state == state || (item.state.is_settled() && !state.is_settled()) {
            return None;
        }
        item.state = state;
        let parent = item.parent.clone();
        self.track(id, state);
        self.date(id, self.now);
        Some(ItemChange {
            id: id.clone(),
            parent,
            what: What::State,
        })
    }

    pub(crate) fn set_made(&mut self, id: &ItemId, made: Made) -> Option<ItemChange> {
        let item = self.get_mut(id)?;
        item.made = Some(made);
        Some(ItemChange {
            id: id.clone(),
            parent: item.parent.clone(),
            what: What::State,
        })
    }

    /// Dates an item that the user just sent or that was just finished.
    pub(crate) fn date(&mut self, id: &ItemId, now: Option<SystemTime>) {
        if let Some(item) = self.get_mut(id) {
            if item.state.is_finished() || matches!(item.kind, ItemKind::User(_)) {
                item.at = item.at.or(now);
            }
        }
    }

    /// Replaces a list. Items that are the same keep their revision.
    pub(crate) fn replace(&mut self, parent: Option<&TaskId>, items: Vec<Item>) {
        let mut before: HashMap<ItemId, Item> = HashMap::new();
        let gone = match parent {
            None => {
                self.tasks.clear();
                self.index.clear();
                self.renewed.clear();
                self.open.clear();
                self.pictures = Pictures::default();
                std::mem::take(&mut self.main)
            }
            Some(task) => {
                let gone = self.tasks.remove(task).unwrap_or_default();
                for item in &gone.items {
                    self.index.remove(&item.id);
                    self.pictures.forget(&item.id);
                    self.open.retain(|open| *open != item.id);
                }
                gone
            }
        };
        before.extend(gone.items.into_iter().map(|item| (item.id.clone(), item)));
        for mut item in items {
            item.parent = parent.cloned();
            let id = item.id.clone();
            self.put(item);
            if let (Some(old), Some(new)) = (before.get(&id), self.get_mut(&id)) {
                if old.kind == new.kind {
                    new.revision = old.revision;
                }
                new.at = new.at.or(old.at);
                new.made = new.made.take().or_else(|| old.made.clone());
            }
        }
    }

    /// Puts older items before those of a list and returns how many were new.
    pub(crate) fn prepend(&mut self, parent: Option<&TaskId>, items: Vec<Item>) -> usize {
        let mut added = 0;
        // The items may end within the answer that the list begins with, whose
        // task list is the newer one.
        let mut newer = self.list(parent).and_then(|list| {
            let items = list.items.iter();
            let mut answer = items.take_while(|item| !matches!(item.kind, ItemKind::User(_)));
            Some(answer.find(|item| is_task_list(item))?.id.clone())
        });
        for mut item in renew_lists(items).into_iter().rev() {
            if matches!(item.kind, ItemKind::User(_)) {
                newer = None;
            }
            if self.index.contains_key(&item.id) {
                continue;
            }
            if let Some(newer) = newer.as_ref().filter(|_| is_task_list(&item)) {
                self.renewed.insert(item.id, newer.clone());
                continue;
            }
            item.parent = parent.cloned();
            item.revision = self.new_revision();
            let id = item.id.clone();
            self.track(&id, item.state);
            self.pictures.note(&id, image_bytes(&item.kind), true);
            let list = self.list_mut(parent);
            list.first -= 1;
            let position = list.first;
            list.items.push_front(item);
            let place = Place {
                parent: parent.cloned(),
                position,
            };
            self.index.insert(id, place);
            added += 1;
        }
        added
    }

    /// Lets the oldest images go while there are more than [`MAX_IMAGES`].
    pub(crate) fn limit_images(&mut self) -> Vec<ItemChange> {
        let mut changes = Vec::new();
        while self.pictures.total > MAX_IMAGES {
            let Some(id) = self.pictures.order.front().cloned() else {
                break;
            };
            self.pictures.forget(&id);
            let revision = self.new_revision();
            let Some(item) = self.get_mut(&id) else {
                continue;
            };
            for image in images_mut(&mut item.kind) {
                if matches!(image.source, ImageSource::Data { .. }) {
                    image.source = ImageSource::Missing;
                }
            }
            item.revision = revision;
            changes.push(ItemChange {
                id,
                parent: item.parent.clone(),
                what: What::Replaced,
            });
        }
        changes
    }

    /// Finishes what an ended answer left unfinished in one list. Tool calls
    /// whose task still runs stay as they are, and so does an open question
    /// after a completed answer, because the user may still reply.
    pub(crate) fn close(
        &mut self,
        parent: Option<&TaskId>,
        completed: bool,
        runs: impl Fn(&TaskId) -> bool,
    ) -> Vec<ItemChange> {
        self.close_where(|item| {
            if item.parent.as_ref() != parent {
                return None;
            }
            match &item.kind {
                ItemKind::Tool(tool) if tool.task.as_ref().is_some_and(&runs) => None,
                ItemKind::Question(_) if completed => None,
                ItemKind::Tool(_) => Some(ItemState::Interrupted),
                _ if completed => Some(ItemState::Done),
                _ => Some(ItemState::Interrupted),
            }
        })
    }

    /// Interrupts all that is unfinished, in every list.
    pub(crate) fn interrupt_all(&mut self) -> Vec<ItemChange> {
        self.close_where(|_| Some(ItemState::Interrupted))
    }

    /// Finishes the tool calls that started a task as the task finished.
    pub(crate) fn finish_calls_of(&mut self, task: &TaskId, state: TaskState) -> Vec<ItemChange> {
        self.close_where(|item| match &item.kind {
            ItemKind::Tool(tool) if tool.task.as_ref() == Some(task) => Some(match state {
                TaskState::Done => ItemState::Done,
                TaskState::Failed => ItemState::Failed,
                _ => ItemState::Interrupted,
            }),
            _ => None,
        })
    }

    fn close_where(&mut self, end: impl Fn(&Item) -> Option<ItemState>) -> Vec<ItemChange> {
        let mut changes = Vec::new();
        for id in self.open.clone() {
            if let Some(state) = self.get(&id).and_then(&end) {
                changes.extend(self.set_state(&id, state));
            }
        }
        changes
    }

    fn track(&mut self, id: &ItemId, state: ItemState) {
        if state.is_finished() {
            self.open.retain(|open| open != id);
        } else if !self.open.contains(id) {
            self.open.push(id.clone());
        }
    }
}

/// Whether it is only steps, without a text to read.
fn is_task_list(item: &Item) -> bool {
    matches!(&item.kind, ItemKind::Plan(plan) if plan.text.is_empty() && !plan.steps.is_empty())
}

/// Leaves one task list in each answer: the last, where the first was.
fn renew_lists(items: Vec<Item>) -> Vec<Item> {
    let mut kept: Vec<Item> = Vec::with_capacity(items.len());
    let mut shown: Option<usize> = None;
    for item in items {
        if matches!(item.kind, ItemKind::User(_)) {
            shown = None;
        } else if is_task_list(&item) {
            if let Some(at) = shown {
                kept[at].kind = item.kind;
                kept[at].state = item.state;
                continue;
            }
            shown = Some(kept.len());
        }
        kept.push(item);
    }
    kept
}

fn images(kind: &ItemKind) -> &[Image] {
    match kind {
        ItemKind::User(message) => &message.images,
        ItemKind::Answer(answer) => &answer.images,
        ItemKind::Tool(tool) => &tool.images,
        _ => &[],
    }
}

pub(crate) fn images_mut(kind: &mut ItemKind) -> &mut [Image] {
    match kind {
        ItemKind::User(message) => &mut message.images,
        ItemKind::Answer(answer) => &mut answer.images,
        ItemKind::Tool(tool) => &mut tool.images,
        _ => &mut [],
    }
}

fn image_bytes(kind: &ItemKind) -> usize {
    let sizes = images(kind).iter().map(|image| match &image.source {
        ImageSource::Data { bytes, .. } => bytes.len(),
        _ => 0,
    });
    sizes.sum()
}

fn grow(text: &mut Text, more: &str) -> (usize, bool) {
    let from = text.len();
    text.push(more);
    (from, true)
}

/// Takes over the content of a newer version and says how it differs; `None`
/// when it does not.
fn update(known: &mut ItemKind, newer: ItemKind) -> Option<What> {
    match (known, newer) {
        (ItemKind::Answer(known), ItemKind::Answer(newer)) => {
            let same_images = known.images == newer.images;
            known.images = newer.images;
            let text = update_text(&mut known.text, newer.text);
            if same_images {
                text
            } else {
                Some(What::Replaced)
            }
        }
        (ItemKind::Thinking(known), ItemKind::Thinking(newer)) => {
            update_text(&mut known.text, newer.text)
        }
        (ItemKind::Plan(known), ItemKind::Plan(newer)) => {
            let same_steps = known.steps == newer.steps;
            known.steps = newer.steps;
            let text = update_text(&mut known.text, newer.text);
            if same_steps {
                text
            } else {
                Some(What::Replaced)
            }
        }
        (ItemKind::Tool(known), ItemKind::Tool(mut newer)) => {
            if newer.output.is_empty() {
                newer.output = std::mem::take(&mut known.output);
                let output = std::mem::take(&mut newer.output);
                let same = *known == newer;
                newer.output = output;
                *known = newer;
                (!same).then_some(What::Replaced)
            } else if *known == newer {
                None
            } else {
                *known = newer;
                Some(What::Replaced)
            }
        }
        (known, newer) => {
            if *known == newer {
                None
            } else {
                *known = newer;
                Some(What::Replaced)
            }
        }
    }
}

fn update_text(known: &mut Text, newer: Text) -> Option<What> {
    if newer.is_empty() || *known == newer {
        None
    } else if newer.starts_with(known.as_str()) {
        let from = known.len();
        *known = newer;
        Some(What::Appended { from })
    } else {
        *known = newer;
        Some(What::Replaced)
    }
}
