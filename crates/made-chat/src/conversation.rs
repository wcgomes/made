//! The conversation as the view reads it.

use std::collections::{HashSet, VecDeque};
use std::fmt;

use crate::items::Items;
use crate::{
    Action, Activity, AgentOption, Answer, Capabilities, Change, ChatError, Command, Connection,
    ConversationId, Event, FilePath, Item, ItemId, ListChange, ListWhat, OptionKind, Outcome,
    Prompt, PromptId, Queued, QueuedState, Reason, Request, RequestId, Task, TaskId, TaskState,
    Text, Ticket, ValueId,
};

/// Everything known about one conversation, kept by the tab as long as it
/// shows the chat, also over a loss of the connection.
///
/// Events change it through [`Conversation::apply`], at a cost that depends
/// neither on the number of items nor on the text received before. The other
/// methods that change it are what the user does; a view that calls one draws
/// its queue, requests and options again.
pub struct Conversation {
    items: Items,
    /// Lists of which older items exist or are on their way. `None` is the
    /// main one.
    older: Vec<(Option<TaskId>, Older)>,
    activity: Activity,
    id: Option<ConversationId>,
    title: Option<Text>,
    directory: Option<FilePath>,
    version: Option<Text>,
    capabilities: Capabilities,
    requests: Vec<Request>,
    /// Answered by the user, not yet ended by the agent.
    answered: Vec<Request>,
    /// Requests of this connection that must not come back.
    closed: HashSet<RequestId>,
    tickets: u64,
    tasks: Vec<Task>,
    options: Vec<AgentOption>,
    commands: Vec<Command>,
    queue: Vec<Queued>,
    prompts: u64,
}

/// Whether there is more before the first item of a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Older {
    No,
    Yes,
    Loading,
}

/// Why an answer was not given to the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerError {
    /// The request changed, was answered, or ended.
    Gone,
    /// The request does not offer this answer, such as approving one that did
    /// not arrive completely.
    NotOffered,
}

impl fmt::Display for AnswerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Gone => "the request is no longer there",
            Self::NotOffered => "the request does not offer this answer",
        })
    }
}

impl std::error::Error for AnswerError {}

impl Default for Conversation {
    fn default() -> Self {
        Self::new()
    }
}

static NO_ITEMS: VecDeque<Item> = VecDeque::new();

/// What the view reads.
impl Conversation {
    /// An empty conversation that is being opened.
    pub fn new() -> Self {
        Self {
            items: Items::default(),
            older: Vec::new(),
            activity: Activity::Connecting,
            id: None,
            title: None,
            directory: None,
            version: None,
            capabilities: Capabilities::default(),
            requests: Vec::new(),
            answered: Vec::new(),
            closed: HashSet::new(),
            tickets: 0,
            tasks: Vec::new(),
            options: Vec::new(),
            commands: Vec::new(),
            queue: Vec::new(),
            prompts: 0,
        }
    }

    /// The items of the main conversation, or those of a subagent, oldest
    /// first.
    pub fn items(&self, parent: Option<&TaskId>) -> &VecDeque<Item> {
        self.items
            .list(parent)
            .map_or(&NO_ITEMS, |list| &list.items)
    }

    pub fn item(&self, id: &ItemId) -> Option<&Item> {
        self.items.get(id)
    }

    /// Whether older items can be asked for with
    /// [`Conversation::load_older`].
    pub fn older(&self, parent: Option<&TaskId>) -> Older {
        self.older
            .iter()
            .find(|(list, _)| list.as_ref() == parent)
            .map_or(Older::No, |(_, older)| *older)
    }

    pub fn activity(&self) -> &Activity {
        &self.activity
    }

    /// An answer is being produced or waits for the user, or a message is on
    /// its way to the agent.
    pub fn is_working(&self) -> bool {
        self.activity == Activity::Working || self.is_sending()
    }

    /// The agent, or one of its subagents, waits for an answer.
    pub fn needs_attention(&self) -> bool {
        !self.requests.is_empty()
    }

    pub fn id(&self) -> Option<&ConversationId> {
        self.id.as_ref()
    }

    pub fn title(&self) -> Option<&Text> {
        self.title.as_ref()
    }

    /// The folder in which the agent works, when it told.
    pub fn directory(&self) -> Option<&FilePath> {
        self.directory.as_ref()
    }

    pub fn version(&self) -> Option<&Text> {
        self.version.as_ref()
    }

    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    /// The requests that wait for the user, in the order in which they came.
    /// The first is on screen.
    pub fn requests(&self) -> &[Request] {
        &self.requests
    }

    /// Subagents and background commands, finished ones included.
    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    pub fn task(&self, id: &TaskId) -> Option<&Task> {
        self.tasks.iter().find(|task| task.id == *id)
    }

    pub fn options(&self) -> &[AgentOption] {
        &self.options
    }

    pub fn option(&self, kind: OptionKind) -> Option<&AgentOption> {
        self.options.iter().find(|option| option.kind == kind)
    }

    pub fn commands(&self) -> &[Command] {
        &self.commands
    }

    /// Messages that the agent has not accepted yet, in the order in which
    /// they were written.
    pub fn queue(&self) -> &[Queued] {
        &self.queue
    }
}

/// What the user does. Each method that returns an action has made sure that
/// it is allowed now; the caller gives the action to
/// [`Conversation::dispatch`].
impl Conversation {
    /// Gives an action to the connection. When it does not get there, the
    /// message, request or option returns to where the user can act on it.
    pub fn dispatch(&mut self, connection: &dyn Connection, action: Action) -> Change {
        let refused: Option<Box<dyn FnOnce(ChatError) -> Event>> = match &action {
            Action::Prompt { id, .. } => {
                let prompt = *id;
                Some(Box::new(move |error| Event::PromptRefused {
                    prompt,
                    error,
                }))
            }
            Action::Answer { request, .. } => {
                let request = request.clone();
                Some(Box::new(move |error| Event::AnswerRefused {
                    request,
                    error,
                }))
            }
            Action::SetOption { option, .. } => {
                let option = *option;
                Some(Box::new(move |error| Event::OptionRefused {
                    option,
                    error,
                }))
            }
            Action::LoadOlder { parent } => {
                let parent = parent.clone();
                Some(Box::new(move |_| Event::Older {
                    parent,
                    items: Vec::new(),
                    more: true,
                }))
            }
            Action::Stop | Action::StopTask(_) | Action::Follow { .. } => None,
        };
        match (connection.send(action), refused) {
            (Err(error), Some(refused)) => self.apply(refused(error)),
            _ => Change::default(),
        }
    }

    /// Puts a message at the end of the queue, whether or not the agent works.
    /// [`Conversation::next_prompt`] sends it when its turn has come.
    pub fn enqueue(&mut self, prompt: Prompt) -> PromptId {
        self.prompts += 1;
        let id = PromptId(self.prompts);
        self.queue.push(Queued {
            id,
            prompt,
            state: QueuedState::Waiting,
        });
        id
    }

    /// The next message to send, when the agent is idle and none is on its
    /// way. The owner asks after each message of the user and each change of
    /// `status` or `queue`.
    pub fn next_prompt(&mut self) -> Option<Action> {
        let id = self
            .queue
            .iter()
            .find(|queued| queued.state == QueuedState::Waiting)?
            .id;
        self.is_idle().then(|| self.begin(id)).flatten()
    }

    /// Sends a message now at the user's wish: one that was held or refused,
    /// or a waiting one during an answer where the agent accepts that.
    pub fn prompt_now(&mut self, id: PromptId) -> Option<Action> {
        let steers = self.activity == Activity::Working && self.capabilities.prompt_during_answer;
        (steers || self.is_idle()).then(|| self.begin(id)).flatten()
    }

    /// Lets a held or refused message wait for its turn again.
    pub fn release(&mut self, id: PromptId) {
        for queued in &mut self.queue {
            if queued.id == id && queued.state != QueuedState::Sending {
                queued.state = QueuedState::Waiting;
            }
        }
    }

    /// Takes a message out of the queue, unless it is already on its way.
    pub fn remove_queued(&mut self, id: PromptId) -> Option<Prompt> {
        let index = self
            .queue
            .iter()
            .position(|queued| queued.id == id && queued.state != QueuedState::Sending)?;
        Some(self.queue.remove(index).prompt)
    }

    /// Stops the answer. Messages that wait are held, so that none is sent
    /// because the answer ended.
    pub fn stop(&mut self) -> Option<Action> {
        if !self.is_working() {
            return None;
        }
        self.hold_queue();
        Some(Action::Stop)
    }

    /// Answers the request that `ticket` names, once.
    pub fn answer(&mut self, ticket: Ticket, answer: Answer) -> Result<Action, AnswerError> {
        let index = self
            .requests
            .iter()
            .position(|request| request.ticket() == ticket)
            .ok_or(AnswerError::Gone)?;
        if !self.requests[index].offers(&answer) {
            return Err(AnswerError::NotOffered);
        }
        let request = self.requests.remove(index);
        let id = request.id.clone();
        self.closed.insert(id.clone());
        self.answered.push(request);
        Ok(Action::Answer {
            request: id,
            answer,
        })
    }

    /// Changes the model, effort or mode to a value that the agent offers. The
    /// caller has asked the user before one that skips approvals.
    pub fn set_option(&mut self, kind: OptionKind, value: &ValueId) -> Option<Action> {
        let option = self.options.iter_mut().find(|option| option.kind == kind)?;
        if !option.values.iter().any(|offered| offered.id == *value) {
            return None;
        }
        option.changing = Some(value.clone());
        option.refused = None;
        Some(Action::SetOption {
            option: kind,
            value: value.clone(),
        })
    }

    pub fn stop_task(&self, id: &TaskId) -> Option<Action> {
        let task = self.task(id)?;
        (task.can_stop && task.state == TaskState::Running).then(|| Action::StopTask(id.clone()))
    }

    /// Asks for older items, once until they are there.
    pub fn load_older(&mut self, parent: Option<&TaskId>) -> Option<Action> {
        if self.older(parent) != Older::Yes {
            return None;
        }
        self.set_older(parent.cloned(), Older::Loading);
        Some(Action::LoadOlder {
            parent: parent.cloned(),
        })
    }

    /// Prepares for another connection to the same conversation. What is on
    /// screen stays until the connection reports the history. Requests of the
    /// earlier connection are gone.
    pub fn reopen(&mut self) -> Change {
        let mut change = self.end();
        self.activity = Activity::Connecting;
        change.status = true;
        change
    }
}

/// What the connection reports.
impl Conversation {
    /// Applies an event and says what changed.
    pub fn apply(&mut self, event: Event) -> Change {
        let mut change = Change::default();
        match event {
            Event::Opened(opened) => {
                if opened.conversation.is_some() {
                    self.id = opened.conversation;
                }
                self.version = opened.version;
                self.capabilities = opened.capabilities;
                change.about = true;
            }
            Event::Identity(id) => change.about = replace(&mut self.id, Some(id)),
            Event::Title(title) => change.about = replace(&mut self.title, Some(title)),
            Event::Directory(directory) => {
                change.about = replace(&mut self.directory, Some(directory));
            }
            Event::Activity(activity) => return self.set_activity(activity),
            Event::History {
                parent,
                items,
                more,
            } => {
                if parent.is_none() {
                    change.tasks = !self.tasks.is_empty();
                    self.tasks.clear();
                    self.older.clear();
                }
                self.items.replace(parent.as_ref(), items);
                change.items.extend(self.items.limit_images());
                self.set_older(parent.clone(), if more { Older::Yes } else { Older::No });
                change.lists.push(ListChange {
                    parent,
                    what: ListWhat::Replaced,
                });
            }
            Event::Older {
                parent,
                items,
                more,
            } => {
                let added = self.items.prepend(parent.as_ref(), items);
                change.items.extend(self.items.limit_images());
                self.set_older(parent.clone(), if more { Older::Yes } else { Older::No });
                change.lists.push(ListChange {
                    parent,
                    what: ListWhat::Older(added),
                });
            }
            Event::Item(item) => {
                change.items.extend(self.items.put(item));
                change.items.extend(self.items.limit_images());
            }
            Event::Append { id, text } => change.items.extend(self.items.append(&id, &text)),
            Event::ItemState { id, state } => {
                change.items.extend(self.items.set_state(&id, state));
            }
            Event::Task(task) => return self.put_task(task),
            Event::TaskOutput { id, text } => {
                if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
                    task.output.push(&text);
                    change.tasks = !text.is_empty();
                }
            }
            Event::Request(request) => {
                change.requests = self.put_request(request);
                change.status = change.requests;
            }
            Event::RequestEnded(id) => {
                let before = self.requests.len();
                self.requests.retain(|request| request.id != id);
                self.answered.retain(|request| request.id != id);
                self.closed.insert(id);
                change.requests = self.requests.len() != before;
                change.status = change.requests;
            }
            Event::AnswerRefused { request, error } => {
                change.requests = self.take_answer_back(&request, &error);
                change.status = change.requests;
            }
            Event::PromptAccepted(id) => {
                let before = self.queue.len();
                self.queue
                    .retain(|queued| queued.id != id || queued.state != QueuedState::Sending);
                if self.queue.len() != before {
                    self.activity = Activity::Working;
                    change.queue = true;
                    change.status = true;
                }
            }
            Event::PromptRefused { prompt, error } => {
                let sending = self
                    .queue
                    .iter_mut()
                    .find(|queued| queued.id == prompt && queued.state == QueuedState::Sending);
                if let Some(queued) = sending {
                    queued.state = QueuedState::Refused(error);
                    self.hold_queue();
                    change.queue = true;
                    change.status = true;
                }
            }
            Event::Options(options) => change.options = replace(&mut self.options, options),
            Event::OptionRefused { option, error } => {
                if let Some(option) = self.options.iter_mut().find(|known| known.kind == option) {
                    option.changing = None;
                    option.refused = Some(error);
                    change.options = true;
                }
            }
            Event::Commands(commands) => change.commands = replace(&mut self.commands, commands),
        }
        change
    }

    fn set_activity(&mut self, activity: Activity) -> Change {
        let mut change = match &activity {
            Activity::Ended(_) => self.end(),
            Activity::Idle(outcome) => {
                let completed = matches!(outcome, Outcome::None | Outcome::Completed);
                let tasks = &self.tasks;
                let items = self
                    .items
                    .close(None, completed, |task| is_running(tasks, task));
                let held = !completed && self.hold_queue();
                Change {
                    items,
                    queue: held,
                    ..Change::default()
                }
            }
            Activity::Connecting | Activity::Loading | Activity::Working => Change::default(),
        };
        change.status |= replace(&mut self.activity, activity);
        change
    }

    /// Finishes everything that depends on the connection.
    fn end(&mut self) -> Change {
        let items = self.items.interrupt_all();
        let mut tasks = false;
        for task in &mut self.tasks {
            if task.state == TaskState::Running {
                task.state = TaskState::Lost;
                tasks = true;
            }
        }
        let requests = !self.requests.is_empty();
        self.requests.clear();
        self.answered.clear();
        self.closed.clear();
        let mut options = false;
        for option in &mut self.options {
            options |= option.changing.take().is_some();
        }
        for (_, older) in &mut self.older {
            // The next connection says again whether there is more.
            *older = Older::No;
        }
        let mut queue = false;
        for queued in &mut self.queue {
            if queued.state == QueuedState::Sending {
                queued.state = QueuedState::Refused(Reason::Ended.into());
                queue = true;
            }
        }
        queue |= self.hold_queue();
        Change {
            items,
            requests,
            status: requests,
            tasks,
            options,
            queue,
            ..Change::default()
        }
    }

    fn put_task(&mut self, mut task: Task) -> Change {
        let id = task.id.clone();
        let state = task.state;
        match self.tasks.iter_mut().find(|known| known.id == id) {
            Some(known) => {
                if known.state.is_settled() && !state.is_settled() {
                    return Change::default();
                }
                if task.output.is_empty() {
                    task.output = std::mem::take(&mut known.output);
                }
                task.prompt = task.prompt.or_else(|| known.prompt.take());
                task.result = task.result.or_else(|| known.result.take());
                task.name = task.name.or_else(|| known.name.take());
                task.model = task.model.or_else(|| known.model.take());
                task.effort = task.effort.or_else(|| known.effort.take());
                task.started = task.started.or(known.started);
                *known = task;
            }
            None => self.tasks.push(task),
        }
        let mut items = Vec::new();
        if state != TaskState::Running {
            let tasks = &self.tasks;
            items = self
                .items
                .close(Some(&id), state == TaskState::Done, |task| {
                    is_running(tasks, task)
                });
            items.extend(self.items.finish_calls_of(&id, state));
        }
        Change {
            items,
            tasks: true,
            ..Change::default()
        }
    }

    /// Whether the request is new or differs from the one on screen.
    fn put_request(&mut self, mut request: Request) -> bool {
        if self.closed.contains(&request.id) {
            return false;
        }
        self.tickets += 1;
        request.ticket = self.tickets;
        match self
            .requests
            .iter_mut()
            .find(|known| known.id == request.id)
        {
            Some(known) if known.same_as(&request) => return false,
            Some(known) => *known = request,
            None => self.requests.push(request),
        }
        true
    }

    /// Whether the request waits for the user again.
    fn take_answer_back(&mut self, id: &RequestId, error: &ChatError) -> bool {
        let Some(index) = self.answered.iter().position(|request| request.id == *id) else {
            return false;
        };
        let request = self.answered.remove(index);
        if matches!(error.reason(), Reason::Withdrawn | Reason::Ended) {
            return false;
        }
        self.closed.remove(id);
        self.put_request(request)
    }

    fn is_sending(&self) -> bool {
        self.queue
            .iter()
            .any(|queued| queued.state == QueuedState::Sending)
    }

    fn is_idle(&self) -> bool {
        matches!(self.activity, Activity::Idle(_)) && !self.is_sending()
    }

    fn begin(&mut self, id: PromptId) -> Option<Action> {
        let queued = self
            .queue
            .iter_mut()
            .find(|queued| queued.id == id && queued.state != QueuedState::Sending)?;
        queued.state = QueuedState::Sending;
        Some(Action::Prompt {
            id,
            prompt: queued.prompt.clone(),
        })
    }

    /// Whether any message was waiting.
    fn hold_queue(&mut self) -> bool {
        let mut held = false;
        for queued in &mut self.queue {
            if queued.state == QueuedState::Waiting {
                queued.state = QueuedState::Held;
                held = true;
            }
        }
        held
    }

    fn set_older(&mut self, parent: Option<TaskId>, older: Older) {
        match self.older.iter_mut().find(|(list, _)| *list == parent) {
            Some((_, known)) => *known = older,
            None => self.older.push((parent, older)),
        }
    }
}

impl fmt::Debug for Conversation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Conversation")
            .field("activity", &self.activity)
            .field("items", &self.items(None).len())
            .field("requests", &self.requests.len())
            .field("tasks", &self.tasks.len())
            .field("queue", &self.queue.len())
            .finish_non_exhaustive()
    }
}

fn is_running(tasks: &[Task], id: &TaskId) -> bool {
    tasks
        .iter()
        .any(|task| task.id == *id && task.state == TaskState::Running)
}

/// Stores `new` and says whether it differs.
fn replace<T: PartialEq>(known: &mut T, new: T) -> bool {
    let differs = *known != new;
    *known = new;
    differs
}
