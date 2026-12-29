//! Shows a conversation while Claude Code's own interface still works on it.
//!
//! Two processes must never have one conversation, so nothing is started here:
//! the stored conversation is read again whenever it grew. It is never
//! written, and nothing can be sent. The owner closes this and opens the
//! conversation once the interface has ended.

use std::collections::HashSet;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use super::transcript::{data_directory, is_plain, Files, Page, Pages};
use crate::process::start;
use crate::{
    Action, Activity, Capabilities, ChatError, Connection, Event, Item, ItemKind, ItemState, Open,
    Opened, Outlet, Reason, TaskId, TaskState, Waker,
};

/// How often the file is looked at.
const LOOK: Duration = Duration::from_millis(400);

/// Opens a conversation that another process works on, to read along.
///
/// # Errors
///
/// Fails with [`Reason::NotFound`] when nothing of it is stored.
pub fn watch(
    open: Open,
    events: Sender<Event>,
    waker: Waker,
) -> Result<Box<dyn Connection>, ChatError> {
    let not_found = || ChatError::from(Reason::NotFound);
    let id = open.conversation.clone().ok_or_else(not_found)?;
    if !is_plain(id.as_str()) {
        return Err(not_found());
    }
    let data = data_directory(&open.environment).ok_or_else(not_found)?;
    let files = Files::find(&data, &open.folder, id.as_str()).ok_or_else(not_found)?;
    let (actions, inbox) = channel();
    let (finished, done) = channel();
    let mut watch = Watching {
        files,
        outlet: Outlet::new(events, waker),
        older: None,
        opened: HashSet::new(),
    };
    start("made-chat", move || {
        let _finished: Sender<()> = finished;
        watch.outlet.send(Event::Opened(Opened {
            conversation: Some(id),
            version: None,
            capabilities: Capabilities::default(),
        }));
        watch.run(&inbox);
    })?;
    Ok(Box::new(Watcher { actions, done }))
}

struct Watcher {
    /// The engine ends when this is gone.
    actions: Sender<Action>,
    done: Receiver<()>,
}

impl Connection for Watcher {
    fn send(&self, action: Action) -> Result<(), ChatError> {
        match action {
            Action::LoadOlder { .. } | Action::LookBack | Action::Follow { .. } => {
                self.actions.send(action).map_err(|_| Reason::Ended.into())
            }
            _ => Err(Reason::Refused.into()),
        }
    }

    fn close(self: Box<Self>, limit: Duration) {
        let Self { actions, done } = *self;
        drop(actions);
        let _ = done.recv_timeout(limit);
    }
}

struct Watching {
    files: Files,
    outlet: Outlet,
    /// Where the pages before the first one go on.
    older: Option<Pages>,
    /// The subagents that the user looks at.
    opened: HashSet<TaskId>,
}

impl Watching {
    fn run(&mut self, inbox: &Receiver<Action>) {
        self.outlet.send(Event::Activity(Activity::Loading));
        let mut length = self.files.length();
        self.older = self.files.conversation(None);
        if let Some(mut page) = self
            .older
            .as_mut()
            .map(|pages| pages.next(&self.files, None))
        {
            goes_on(&mut page);
            self.outlet.send(Event::History {
                parent: None,
                items: page.items,
                more: page.more,
            });
            for task in page.tasks {
                self.outlet.send(Event::Task(task));
            }
            if let Some(title) = self.older.as_mut().and_then(Pages::title) {
                self.outlet.send(Event::Title(title));
            }
        }
        self.outlet.send(Event::Activity(Activity::Working));
        loop {
            match inbox.recv_timeout(LOOK) {
                Ok(action) => self.act(action),
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {
                    for task in &self.opened {
                        self.show_subagent(task);
                    }
                    let now = self.files.length();
                    if now != length {
                        length = now;
                        self.read_again();
                    }
                }
            }
        }
    }

    /// Reports the newest page. What is known and the same changes nothing.
    fn read_again(&self) {
        let Some(mut pages) = self.files.conversation(None) else {
            return;
        };
        let mut page = pages.next(&self.files, None);
        goes_on(&mut page);
        for item in page.items {
            self.outlet.send(Event::Item(item));
        }
        for task in page.tasks {
            self.outlet.send(Event::Task(task));
        }
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::LookBack => self.files.look_back(None, self.outlet.clone()),
            Action::LoadOlder { parent: None } => {
                let page = self.older.as_mut().map(|it| it.next(&self.files, None));
                let (items, tasks, more) =
                    page.map_or_else(Default::default, |page| (page.items, page.tasks, page.more));
                for task in tasks {
                    self.outlet.send(Event::Task(task));
                }
                self.outlet.send(Event::Older {
                    parent: None,
                    items,
                    more,
                });
            }
            Action::LoadOlder { parent } => {
                self.outlet.send(Event::Older {
                    parent,
                    items: Vec::new(),
                    more: false,
                });
            }
            Action::Follow { task, open: true } => {
                self.show_subagent(&task);
                self.opened.insert(task);
            }
            Action::Follow { task, .. } => {
                self.opened.remove(&task);
            }
            _ => {}
        }
    }

    fn show_subagent(&self, task: &TaskId) {
        let Some(mut pages) = self.files.subagent(task.as_str()) else {
            return;
        };
        let mut page = pages.next(&self.files, Some(task));
        goes_on(&mut page);
        self.outlet.send(Event::History {
            parent: Some(task.clone()),
            items: page.items,
            more: false,
        });
    }
}

/// What has no end since the last message of the user is what the agent does
/// now, and not what it left unfinished.
fn goes_on(page: &mut Page) {
    let is_message = |item: &Item| matches!(item.kind, ItemKind::User(_));
    let now = page.items.iter().rposition(is_message).unwrap_or(0);
    let mut tasks = HashSet::new();
    for item in &mut page.items[now..] {
        if item.state == ItemState::Interrupted {
            item.state = ItemState::Running;
        }
        if let ItemKind::Tool(tool) = &item.kind {
            tasks.extend(tool.task.clone());
        }
    }
    for task in &mut page.tasks {
        if task.state == TaskState::Lost && tasks.contains(&task.id) {
            task.state = TaskState::Running;
        }
    }
}
