//! The conversation as the view reads it.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::time::SystemTime;

use crate::items::Items;
use crate::{
    Action, Activity, AgentOption, Answer, Branch, Capabilities, Change, ChatError, Command,
    Connection, ContextUse, ConversationId, Cost, Event, FilePath, FileRule, Found, Function, Item,
    ItemId, ItemKind, ListChange, ListWhat, OptionKind, Outcome, OwnCommand, Part, PointId, Points,
    Preview, Prompt, PromptId, Queued, QueuedState, Reason, Request, RequestId, Rewound, Scope,
    ServerId, Servers, Task, TaskId, TaskState, Text, Ticket, Typed, ValueId,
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
    /// The connection ended before all older items of the main list came.
    lacks_start: bool,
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
    only_there: Vec<Text>,
    servers: Option<Servers>,
    queue: Vec<Queued>,
    /// Messages to subagents that are not accepted yet.
    told: Vec<(TaskId, Queued)>,
    prompts: u64,
    context: Option<ContextUse>,
    provider_usage: Option<crate::ProviderUsage>,
    cost: Option<Cost>,
    compacting: bool,
    suggestion: Option<Text>,
    points: Asked<Points>,
    preview: Option<(PointId, Asked<Preview>)>,
    restorable: bool,
    /// What the agent was asked to do to the conversation and has not
    /// answered.
    changing: Option<(Function, Scope)>,
    rewound: Option<Rewound>,
    branched: Option<Result<Branch, ChatError>>,
    earlier: Earlier,
}

/// Something that the view asked the agent for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Asked<T> {
    #[default]
    Not,
    Waiting,
    Here(T),
    Refused(ChatError),
}

impl<T> From<Result<T, ChatError>> for Asked<T> {
    fn from(answer: Result<T, ChatError>) -> Self {
        answer.map_or_else(Self::Refused, Self::Here)
    }
}

/// Whether there is more before the first item of a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Older {
    No,
    Yes,
    Loading,
}

/// What is known of the files and images before the loaded items.
#[derive(Debug, Default)]
pub enum Earlier {
    #[default]
    Unasked,
    Looking,
    /// The items that have some, oldest first.
    Found {
        items: VecDeque<Item>,
        /// Nothing before them was left out.
        whole: bool,
    },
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

/// For one that goes on without a view, until another view takes it over.
impl Conversation {
    /// An empty conversation for a connection that another view opened. Its
    /// messages get other identifiers than those of that view, whose last one
    /// the agent may not have accepted yet.
    pub fn taking_over() -> Self {
        let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let since = since.map_or(0, |since| since.as_millis());
        Self {
            prompts: u64::try_from(since).unwrap_or(0),
            ..Self::new()
        }
    }

    /// Notes what a view elsewhere told the agent, as that view does.
    pub fn note_action(&mut self, action: &Action) {
        match action {
            Action::Prompt { id, prompt } => {
                // What the agent refused is again with the view that sent it.
                self.queue
                    .retain(|queued| queued.state == QueuedState::Sending);
                self.queue.push(Queued {
                    id: *id,
                    prompt: prompt.clone(),
                    state: QueuedState::Sending,
                });
            }
            Action::PromptTask { task, id, prompt } => {
                self.told
                    .retain(|(_, queued)| queued.state == QueuedState::Sending);
                let queued = Queued {
                    id: *id,
                    prompt: prompt.clone(),
                    state: QueuedState::Sending,
                };
                self.told.push((task.clone(), queued));
            }
            Action::Answer { request, .. } => {
                let mut known = self.requests.iter();
                if let Some(index) = known.position(|known| known.id == *request) {
                    self.closed.insert(request.clone());
                    self.answered.push(self.requests.remove(index));
                }
            }
            _ => {}
        }
    }

    /// The events that bring an empty conversation to where this one is. What a
    /// view asked for itself, such as a list of points, is not part of it.
    pub fn replay(&self) -> Vec<Event> {
        let mut events = vec![Event::Opened(crate::Opened {
            conversation: self.id.clone(),
            version: self.version.clone(),
            capabilities: self.capabilities.clone(),
        })];
        events.extend(self.title.clone().map(Event::Title));
        events.extend(self.directory.clone().map(Event::Directory));
        // The main list first: it takes the place of every other.
        let tasks = self.items.tasks().map(Some);
        for parent in std::iter::once(None).chain(tasks) {
            events.push(Event::History {
                parent: parent.cloned(),
                items: self.items(parent).iter().cloned().collect(),
                more: self.older(parent) != Older::No,
            });
        }
        events.extend(self.tasks.iter().cloned().map(Event::Task));
        events.push(Event::Options(self.options.clone()));
        events.push(Event::Commands(self.commands.clone()));
        events.push(Event::OnlyThere(self.only_there.clone()));
        events.extend(self.servers.clone().map(Event::Servers));
        events.push(Event::Context(self.context.clone()));
        events.push(Event::ProviderUsage(self.provider_usage.clone()));
        events.extend(self.cost.map(Event::Cost));
        events.push(Event::Restorable(self.restorable));
        events.extend(self.requests.iter().cloned().map(Event::Request));
        let queue = self.queue.iter().map(|queued| (None, queued));
        let told = self.told.iter();
        let told = told.map(|(task, queued)| (Some(task.clone()), queued));
        events.extend(queue.chain(told).filter_map(|(task, queued)| {
            let refused = match &queued.state {
                QueuedState::Sending => None,
                QueuedState::Refused(error) => Some(error.clone()),
                QueuedState::Waiting | QueuedState::Held => return None,
            };
            Some(Event::Given {
                task,
                id: queued.id,
                prompt: queued.prompt.clone(),
                refused,
            })
        }));
        events.push(Event::Activity(self.activity.clone()));
        // The activity ends what these tell.
        events.push(Event::Compacting(self.compacting));
        events.extend(self.suggestion.clone().map(Event::Suggestion));
        events
    }
}

/// What the view reads.
impl Conversation {
    /// An empty conversation that is being opened.
    pub fn new() -> Self {
        Self {
            items: Items::default(),
            older: Vec::new(),
            lacks_start: false,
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
            only_there: Vec::new(),
            servers: None,
            queue: Vec::new(),
            told: Vec::new(),
            prompts: 0,
            context: None,
            provider_usage: None,
            cost: None,
            compacting: false,
            suggestion: None,
            points: Asked::Not,
            preview: None,
            restorable: false,
            changing: None,
            rewound: None,
            branched: None,
            earlier: Earlier::Unasked,
        }
    }

    /// One that is open elsewhere, with nothing but its files and images.
    pub fn found(Found { items, whole, .. }: Found) -> Self {
        Self {
            earlier: Earlier::Found { items, whole },
            ..Self::new()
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

    /// The files and images before the loaded items, see
    /// [`Conversation::look_back`].
    pub fn earlier(&self) -> &Earlier {
        &self.earlier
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

    /// The first message of the user, once all before it is known. It names a
    /// conversation that the agent gave no title.
    pub fn first_prompt(&self) -> Option<&Text> {
        if self.lacks_start || self.older(None) != Older::No {
            return None;
        }
        self.items(None).iter().find_map(|item| match &item.kind {
            ItemKind::User(user) if !user.text.trim().is_empty() => Some(&user.text),
            _ => None,
        })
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

    /// The agent's MCP servers. `None` until it tells, and where it does not.
    pub fn servers(&self) -> Option<&Servers> {
        self.servers.as_ref()
    }

    /// Messages that the agent has not accepted yet, in the order in which
    /// they were written.
    pub fn queue(&self) -> &[Queued] {
        &self.queue
    }

    /// The messages to a subagent that it does not have yet.
    pub fn told<'a>(&'a self, task: &'a TaskId) -> impl Iterator<Item = &'a Queued> {
        let told = self.told.iter().filter(move |(to, _)| to == task);
        told.map(|(_, queued)| queued)
    }

    /// Quota and billing information for the tab's effective provider.
    pub fn provider_usage(&self) -> Option<&crate::ProviderUsage> {
        self.provider_usage.as_ref()
    }

    /// How much of the model's context is in use, when the agent tells.
    pub fn context(&self) -> Option<&ContextUse> {
        self.context.as_ref()
    }

    /// What it has cost so far, when the agent tells.
    pub fn cost(&self) -> Option<Cost> {
        self.cost
    }

    /// Whether the agent shortens the conversation it works from, when it
    /// tells so other than with an item.
    pub fn is_compacting(&self) -> bool {
        self.compacting
    }

    /// What the agent thinks that the user may want to write next.
    pub fn suggestion(&self) -> Option<&Text> {
        self.suggestion.as_ref()
    }

    /// The agent's own commands that Made carries out with a function of the
    /// agent, those that work now, for the list of `/` beside
    /// [`Conversation::commands`].
    pub fn own_commands(&self) -> impl Iterator<Item = &'static OwnCommand> + '_ {
        let restorable = self.restorable;
        self.capabilities
            .own
            .commands
            .iter()
            .filter(move |own| own.function != Function::Restore || restorable)
    }

    /// What a text asks for. The view looks before it makes a message of it;
    /// [`Conversation::dispatch`] refuses one that is none.
    pub fn typed(&self, text: &str) -> Typed {
        self.capabilities
            .own
            .recognize(text, &self.commands, &self.only_there)
    }

    /// The answer to [`Conversation::list_points`], until the next message.
    pub fn points(&self) -> &Asked<Points> {
        &self.points
    }

    /// The answer to the last [`Conversation::preview`].
    pub fn preview_of(&self, point: &PointId) -> &Asked<Preview> {
        match &self.preview {
            Some((known, preview)) if known == point => preview,
            _ => &Asked::Not,
        }
    }

    /// Messages were taken back and [`Conversation::restore`] brings them
    /// back.
    pub fn can_restore(&self) -> bool {
        self.restorable
    }

    /// What the agent is doing to the conversation. No message goes to it
    /// meanwhile.
    pub fn changing(&self) -> Option<Function> {
        self.changing.map(|(function, _)| function)
    }
}

/// What the user does. Each method that returns an action has made sure that
/// it is allowed now; the caller gives the action to
/// [`Conversation::dispatch`].
impl Conversation {
    /// What a connection reports when the action did not reach the agent, for
    /// one that learns it only after [`Connection::send`].
    pub fn refusal(&self, action: &Action) -> Option<Box<dyn FnOnce(ChatError) -> Event>> {
        match action {
            Action::Prompt { id, .. } | Action::PromptTask { id, .. } => {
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
            Action::SwitchServer { server, .. } | Action::ReconnectServer(server) => {
                let server = server.clone();
                Some(Box::new(move |error| Event::ServerRefused {
                    server,
                    error,
                }))
            }
            Action::LookBack => Some(Box::new(|_| Event::Earlier {
                items: VecDeque::new(),
                whole: false,
            })),
            Action::LoadOlder { parent } => {
                let parent = parent.clone();
                Some(Box::new(move |_| Event::Older {
                    parent,
                    items: Vec::new(),
                    more: true,
                }))
            }
            Action::ListPoints => Some(Box::new(|error| Event::Points(Err(error)))),
            Action::Preview { point } => {
                let point = point.clone();
                Some(Box::new(move |error| Event::Preview {
                    point,
                    preview: Err(error),
                }))
            }
            Action::TakeBack { scope, .. } => {
                let scope = *scope;
                Some(Box::new(move |error| {
                    Event::Rewound(Rewound::refused(Function::TakeBack, scope, error))
                }))
            }
            Action::Restore => {
                let scope = self.restored_scope();
                Some(Box::new(move |error| {
                    Event::Rewound(Rewound::refused(Function::Restore, scope, error))
                }))
            }
            Action::Branch { .. } => Some(Box::new(|error| Event::Branched(Err(error)))),
            Action::Stop | Action::StopTask(_) | Action::Follow { .. } | Action::ListServers => {
                None
            }
        }
    }

    /// Gives an action to the connection. When it does not get there, the
    /// message, request or option returns to where the user can act on it.
    pub fn dispatch(&mut self, connection: &dyn Connection, action: Action) -> Change {
        let refused = self.refusal(&action);
        if let Action::Prompt { id, prompt } | Action::PromptTask { id, prompt, .. } = &action {
            // The last gate before the model: a command of the agent's own
            // interface is not a message.
            if prompt.command.is_none() && self.typed(&prompt.text) != Typed::Message {
                return self.apply(Event::PromptRefused {
                    prompt: *id,
                    error: Reason::NotAMessage.into(),
                });
            }
        }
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

    /// Sends a message to a subagent. It does not wait for the main agent.
    pub fn tell(&mut self, task: &TaskId, prompt: Prompt) -> Option<Action> {
        let takes = |known: &Task| known.id == *task && known.takes_messages;
        if !self.tasks.iter().any(takes) {
            return None;
        }
        self.prompts += 1;
        let id = PromptId(self.prompts);
        let queued = Queued {
            id,
            prompt: prompt.clone(),
            state: QueuedState::Sending,
        };
        self.told.push((task.clone(), queued));
        Some(Action::PromptTask {
            task: task.clone(),
            id,
            prompt,
        })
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
        let told = self.told.iter_mut();
        let mut told = told.filter(|(_, queued)| queued.state != QueuedState::Sending);
        if let Some((task, queued)) = told.find(|(_, queued)| queued.id == id) {
            let takes = |known: &Task| known.id == *task && known.takes_messages;
            if !self.tasks.iter().any(takes) {
                return None;
            }
            queued.state = QueuedState::Sending;
            return Some(Action::PromptTask {
                task: task.clone(),
                id,
                prompt: queued.prompt.clone(),
            });
        }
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
        let gone = |queued: &Queued| queued.id == id && queued.state != QueuedState::Sending;
        if let Some(at) = self.told.iter().position(|(_, queued)| gone(queued)) {
            return Some(self.told.remove(at).1.prompt);
        }
        let index = self.queue.iter().position(gone)?;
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

    /// Asks for the servers again. It changes nothing.
    pub fn list_servers(&self) -> Option<Action> {
        self.servers.as_ref().map(|_| Action::ListServers)
    }

    pub fn switch_server(&mut self, id: &ServerId, on: bool) -> Option<Action> {
        let servers = self.servers.as_mut()?;
        servers.switch?;
        let server = servers.get_mut(id)?;
        if server.is_changing() || server.is_on() == on {
            return None;
        }
        server.changing = Some(on);
        server.refused = None;
        Some(Action::SwitchServer {
            server: id.clone(),
            on,
        })
    }

    pub fn reconnect_server(&mut self, id: &ServerId) -> Option<Action> {
        let server = self.servers.as_mut()?.get_mut(id)?;
        if !server.can_reconnect || server.is_changing() {
            return None;
        }
        server.changing = Some(true);
        server.refused = None;
        Some(Action::ReconnectServer(id.clone()))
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

    /// Asks once for the files and images before the loaded items.
    pub fn look_back(&mut self) -> Option<Action> {
        if self.older(None) == Older::No || !matches!(self.earlier, Earlier::Unasked) {
            return None;
        }
        self.earlier = Earlier::Looking;
        Some(Action::LookBack)
    }

    /// Asks which messages can be taken back or branched at. It changes
    /// nothing.
    pub fn list_points(&mut self) -> Option<Action> {
        let own = &self.capabilities.own;
        let has_points = own
            .take_back
            .is_some_and(|back| back.chosen || own.escape_twice.is_some())
            || own.branch.is_some_and(|branch| branch.before_message);
        if !has_points || !self.is_idle() {
            return None;
        }
        self.points = Asked::Waiting;
        self.preview = None;
        Some(Action::ListPoints)
    }

    /// Asks what taking back to one of the points would do. It changes
    /// nothing.
    pub fn preview(&mut self, point: &PointId) -> Option<Action> {
        if !self.is_idle() || !self.allows(point, None) {
            return None;
        }
        self.preview = Some((point.clone(), Asked::Waiting));
        Some(Action::Preview {
            point: point.clone(),
        })
    }

    /// Takes back the messages from one of the points on, after the user
    /// confirmed it. The answer is in [`Conversation::take_rewound`].
    pub fn take_back(&mut self, point: &PointId, scope: Scope) -> Option<Action> {
        if !self.is_idle() || !self.allows(point, Some(scope)) {
            return None;
        }
        Some(self.begin_take_back(Some(point.clone()), scope))
    }

    /// Takes back the last message, where the agent's command does that at
    /// once.
    pub fn take_back_last(&mut self) -> Option<Action> {
        let back = self.capabilities.own.take_back?;
        if back.chosen || !self.is_idle() {
            return None;
        }
        Some(self.begin_take_back(None, scope_of(back.files)))
    }

    /// Brings back everything that was taken back.
    pub fn restore(&mut self) -> Option<Action> {
        if !self.restorable || !self.is_idle() {
            return None;
        }
        self.changing = Some((Function::Restore, self.restored_scope()));
        self.rewound = None;
        Some(Action::Restore)
    }

    /// Makes a copy of the conversation, whole or up to before one of the
    /// points. The answer is in [`Conversation::take_branched`].
    pub fn branch(&mut self, before: Option<&PointId>, name: Option<Text>) -> Option<Action> {
        self.capabilities.own.branch?;
        let known = before.is_none_or(|point| {
            matches!(&self.points, Asked::Here(points)
                if points.points.iter().any(|known| known.id == *point && known.can_branch))
        });
        if !known || !self.is_idle() {
            return None;
        }
        self.changing = Some((Function::Branch, Scope::Conversation));
        self.branched = None;
        Some(Action::Branch {
            before: before.cloned(),
            name,
        })
    }

    /// What became of the last [`Conversation::take_back`] or
    /// [`Conversation::restore`], once. The conversation is already what the
    /// agent holds.
    pub fn take_rewound(&mut self) -> Option<Rewound> {
        self.rewound.take()
    }

    /// The new conversation, or why there is none, once.
    pub fn take_branched(&mut self) -> Option<Result<Branch, ChatError>> {
        self.branched.take()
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
    /// The time at which the next events arrived, for items whose time the
    /// agent leaves out.
    pub fn tell_time(&mut self, now: SystemTime) {
        self.items.now = Some(now);
    }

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
                self.only_there.clear();
                change.about = true;
            }
            Event::Identity(id) => change.about = replace(&mut self.id, Some(id)),
            Event::Title(title) => {
                let title = Some(title).filter(|title| !title.trim().is_empty());
                change.about = replace(&mut self.title, title);
            }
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
                    self.earlier = Earlier::Unasked;
                    self.suggestion = None;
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
            // One that was asked for before the list was replaced is of another.
            Event::Earlier { items, whole } => {
                if matches!(self.earlier, Earlier::Looking) {
                    self.earlier = Earlier::Found { items, whole };
                    change.about = true;
                }
            }
            Event::Item(item) => {
                let id = item.id.clone();
                change.items.extend(self.items.put(item));
                self.items.date(&id, self.items.now);
                change.items.extend(self.items.limit_images());
            }
            Event::Append { id, text } => change.items.extend(self.items.append(&id, &text)),
            Event::ItemState { id, state } => {
                change.items.extend(self.items.set_state(&id, state));
            }
            Event::Made { id, made } => change.items.extend(self.items.set_made(&id, made)),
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
                let told = self.told.len();
                self.told.retain(|(_, queued)| queued.id != id);
                change.queue = self.told.len() != told;
                let before = self.queue.len();
                self.queue
                    .retain(|queued| queued.id != id || queued.state != QueuedState::Sending);
                if self.queue.len() != before {
                    self.activity = Activity::Working;
                    self.suggestion = None;
                    self.forget_points();
                    change.queue = true;
                    change.status = true;
                }
            }
            Event::PromptRefused { prompt, error } => {
                let mut told = self.told.iter_mut();
                if let Some((_, queued)) = told.find(|(_, queued)| queued.id == prompt) {
                    queued.state = QueuedState::Refused(error);
                    change.queue = true;
                    return change;
                }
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
            Event::Given {
                task,
                id,
                prompt,
                refused,
            } => {
                let state = refused.map_or(QueuedState::Sending, QueuedState::Refused);
                let queued = Queued { id, prompt, state };
                match task {
                    Some(task) => self.told.push((task, queued)),
                    None => self.queue.push(queued),
                }
                change.queue = true;
                change.status = true;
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
            Event::OnlyThere(only_there) => self.only_there = only_there,
            Event::Servers(mut servers) => {
                if let Some(known) = &self.servers {
                    servers.go_on_from(known);
                }
                change.servers = replace(&mut self.servers, Some(servers));
            }
            Event::ServerRefused { server, error } => {
                let servers = self.servers.as_mut();
                if let Some(server) = servers.and_then(|known| known.get_mut(&server)) {
                    server.changing = None;
                    server.refused = Some(error);
                    change.servers = true;
                }
            }
            Event::Context(context) => change.context = replace(&mut self.context, context),
            Event::ProviderUsage(usage) => {
                change.context = replace(&mut self.provider_usage, usage);
            }
            Event::Cost(cost) => change.context = replace(&mut self.cost, Some(cost)),
            Event::Compacting(compacting) => {
                change.status = replace(&mut self.compacting, compacting);
            }
            Event::Suggestion(text) => {
                change.status = replace(&mut self.suggestion, Some(text));
            }
            Event::Points(points) => {
                if self.points == Asked::Waiting {
                    self.points = points.into();
                    change.rewind = true;
                }
            }
            Event::Preview { point, preview } => {
                if let Some((known, waiting)) = &mut self.preview {
                    if *known == point {
                        *waiting = preview.into();
                        change.rewind = true;
                    }
                }
            }
            Event::Restorable(restorable) => {
                change.rewind = replace(&mut self.restorable, restorable);
            }
            Event::Rewound(rewound) => {
                self.changing = None;
                self.forget_points();
                change.queue = !rewound.is_complete() && self.hold_queue();
                self.rewound = Some(rewound);
                change.rewind = true;
                change.status = true;
            }
            Event::Branched(branched) => {
                self.changing = None;
                self.branched = Some(branched);
                change.rewind = true;
                change.status = true;
            }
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
                // What was stopped before the conversation opened holds nothing.
                let opens = matches!(self.activity, Activity::Connecting | Activity::Loading);
                let held = !completed && !opens && self.hold_queue();
                Change {
                    items,
                    queue: held,
                    ..Change::default()
                }
            }
            Activity::Working => {
                // The agent may have begun by itself.
                self.suggestion = None;
                self.forget_points();
                Change::default()
            }
            Activity::Connecting | Activity::Loading => Change::default(),
        };
        self.compacting &= activity == Activity::Working;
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
        // Nobody tells any more how they are.
        let servers = self.servers.take().is_some();
        let context = self.provider_usage.take().is_some();
        self.lacks_start |= self.older(None) != Older::No;
        for (_, older) in &mut self.older {
            // The next connection says again whether there is more.
            *older = Older::No;
        }
        let mut queue = false;
        let told = self.told.iter_mut().map(|(_, queued)| queued);
        for queued in self.queue.iter_mut().chain(told) {
            if queued.state == QueuedState::Sending {
                queued.state = QueuedState::Refused(Reason::Ended.into());
                queue = true;
            }
        }
        queue |= self.hold_queue();
        let rewind = self.changing.is_some() || self.restorable;
        self.restorable = false;
        self.forget_points();
        match self.changing.take() {
            Some((Function::Branch, _)) => self.branched = Some(Err(Reason::Ended.into())),
            // The connection was lost before the agent said what it did.
            Some((function, scope)) => {
                let error = Reason::Ended.into();
                self.rewound = Some(Rewound::failed(function, scope, Part::Unknown, error));
            }
            None => {}
        }
        Change {
            rewind,
            items,
            requests,
            status: requests,
            tasks,
            options,
            servers,
            context,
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
        matches!(self.activity, Activity::Idle(_)) && !self.is_sending() && self.changing.is_none()
    }

    fn begin_take_back(&mut self, point: Option<PointId>, scope: Scope) -> Action {
        self.changing = Some((Function::TakeBack, scope));
        self.rewound = None;
        Action::TakeBack { point, scope }
    }

    /// Whether the point can be taken back in this scope, or in any.
    fn allows(&self, point: &PointId, scope: Option<Scope>) -> bool {
        let Asked::Here(points) = &self.points else {
            return false;
        };
        points
            .points
            .iter()
            .find(|known| known.id == *point)
            .is_some_and(|known| match scope {
                Some(scope) => known.scopes.contains(&scope),
                None => !known.scopes.is_empty(),
            })
    }

    fn restored_scope(&self) -> Scope {
        self.capabilities
            .own
            .take_back
            .map_or(Scope::Conversation, |back| scope_of(back.files))
    }

    fn forget_points(&mut self) {
        self.points = Asked::Not;
        self.preview = None;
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
        self.lacks_start &= parent.is_some();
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

/// What an agent takes back that does not let the user choose.
fn scope_of(files: FileRule) -> Scope {
    match files {
        FileRule::Stay => Scope::Conversation,
        FileRule::Chosen(_) | FileRule::Always(_) => Scope::Both,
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
