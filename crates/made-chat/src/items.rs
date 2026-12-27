//! The lists of items: the main one and one per subagent, with an index, so
//! that no event walks a list.

use std::collections::{HashMap, VecDeque};

use crate::{Item, ItemChange, ItemId, ItemKind, ItemState, TaskId, TaskState, Text, What};

#[derive(Default)]
pub(crate) struct Items {
    main: List,
    tasks: HashMap<TaskId, List>,
    index: HashMap<ItemId, Place>,
    /// Identifiers of the unfinished items, which are few.
    open: Vec<ItemId>,
    revisions: u64,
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
        let revision = self.new_revision();
        let id = item.id.clone();
        let Some(known) = self.get_mut(&id) else {
            item.revision = revision;
            let parent = item.parent.clone();
            self.track(&id, item.state);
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
        if known.state.is_settled() && !item.state.is_settled() {
            return None;
        }
        let state = item.state;
        let same_state = known.state == state;
        known.state = state;
        let what = match update(&mut known.kind, item.kind) {
            Some(What::Replaced) => {
                known.revision = revision;
                What::Replaced
            }
            Some(what) => what,
            None if same_state => return None,
            None => What::State,
        };
        let parent = known.parent.clone();
        self.track(&id, state);
        Some(ItemChange { id, parent, what })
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
        let item = self.get_mut(id)?;
        if item.state == state || (item.state.is_settled() && !state.is_settled()) {
            return None;
        }
        item.state = state;
        let parent = item.parent.clone();
        self.track(id, state);
        Some(ItemChange {
            id: id.clone(),
            parent,
            what: What::State,
        })
    }

    /// Replaces a list. Items that are the same keep their revision.
    pub(crate) fn replace(&mut self, parent: Option<&TaskId>, items: Vec<Item>) {
        let mut before: HashMap<ItemId, Item> = HashMap::new();
        let gone = match parent {
            None => {
                self.tasks.clear();
                self.index.clear();
                self.open.clear();
                std::mem::take(&mut self.main)
            }
            Some(task) => {
                let gone = self.tasks.remove(task).unwrap_or_default();
                for item in &gone.items {
                    self.index.remove(&item.id);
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
            }
        }
    }

    /// Puts older items before those of a list and returns how many were new.
    pub(crate) fn prepend(&mut self, parent: Option<&TaskId>, items: Vec<Item>) -> usize {
        let mut added = 0;
        for mut item in items.into_iter().rev() {
            if self.index.contains_key(&item.id) {
                continue;
            }
            item.parent = parent.cloned();
            item.revision = self.new_revision();
            let id = item.id.clone();
            self.track(&id, item.state);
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
