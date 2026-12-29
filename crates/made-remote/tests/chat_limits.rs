//! What the chat of an SSH tab does at its edges: an agent that takes long to
//! open, more than can be kept, and a server that sends without an end.
//! The server is never a Windows computer.
#![cfg(unix)]

use made_chat::fake::FakeAgent;
use made_chat::{
    Action, Activity, Answer, AnswerText, Capabilities, ChatError, Choice, Connection,
    Conversation, Effect, Event, Image, ImageSource, Item, ItemKind, ItemState, Lasts, Open,
    Opened, Outcome, Permission, Prompt, Request, RequestKind, Subject,
};
use made_remote::browser_link::{carry, Link};
use made_remote::chat_agents::{ChatAgent, OpenChat};
use made_remote::chat_host::{ChatHost, Start};
use made_remote::chat_link::{HostLink, PanelLink, Spec, ToHost, ToPanel};
use made_remote::chat_panel::ChatPanel;
use made_remote::protocol::{LaunchTarget, RemotePath};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MB: usize = 1024 * 1024;

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let limit = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < limit, "still waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn opens(open: OpenChat) -> ChatAgent {
    ChatAgent {
        open,
        watch: None,
        ..ChatAgent::of(LaunchTarget::Codex).unwrap()
    }
}

struct Tab {
    host: ChatHost,
    panel: ChatPanel,
    link: Option<PanelLink>,
    folder: tempfile::TempDir,
}

struct Chat {
    connection: Box<dyn Connection>,
    events: Receiver<Event>,
    conversation: Conversation,
}

impl Tab {
    fn new(agent: ChatAgent) -> Self {
        let start = Start {
            program: "/bin/agent".into(),
            environment: Vec::new(),
            home: None,
        };
        let mut tab = Self {
            host: ChatHost::new(agent, start),
            panel: ChatPanel::new(|| {}),
            link: None,
            folder: tempfile::tempdir().unwrap(),
        };
        tab.connect();
        tab
    }

    fn connect(&mut self) {
        let (panel, host): (PanelLink, HostLink) = (Link::new(|| {}), Link::new(|| {}));
        carry(panel.clone(), host.clone());
        self.host.attach(host);
        self.panel.attach(panel.clone());
        self.link = Some(panel);
        wait("the server", || self.panel.is_connected());
    }

    fn lose_connection(&mut self) {
        self.link.take().unwrap().close();
        self.host.detach();
        wait("the loss", || !self.panel.is_connected());
    }

    fn open(&self) -> Chat {
        let folder = RemotePath::new(self.folder.path().to_str().unwrap()).unwrap();
        let (sender, events) = mpsc::channel();
        let spec = Spec {
            folder,
            conversation: None,
            branch: None,
            options: Vec::new(),
            watch: false,
        };
        Chat {
            connection: self.panel.open(spec, sender, Arc::new(|_| {})),
            events,
            conversation: Conversation::new(),
        }
    }
}

impl Chat {
    fn take(&mut self) {
        for event in self.events.try_iter() {
            self.conversation.apply(event);
            self.connection.took(1);
        }
    }

    fn until(&mut self, what: &str, seen: impl Fn(&Conversation) -> bool) {
        wait(what, || {
            self.take();
            seen(&self.conversation)
        });
    }

    fn texts(&self) -> Vec<String> {
        let items = self.conversation.items(None).iter();
        items
            .map(|item| match &item.kind {
                ItemKind::Answer(answer) => {
                    let text = answer.text.as_str();
                    text[..text.len().min(12)].to_owned()
                }
                ItemKind::Notice(_) => "(notice)".to_owned(),
                _ => "?".to_owned(),
            })
            .collect()
    }
}

fn opened() -> [Event; 2] {
    [
        Event::Opened(Opened {
            conversation: Some("c".into()),
            version: Some("1".into()),
            capabilities: Capabilities::default(),
        }),
        Event::Activity(Activity::Idle(Outcome::None)),
    ]
}

fn answer(id: &str, text: String, image: usize) -> Event {
    let images = (image > 0).then(|| Image {
        source: ImageSource::Data {
            media_type: "image/png".into(),
            bytes: vec![1; image].into(),
        },
        name: None,
    });
    let answer = AnswerText {
        text: text.into(),
        images: images.into_iter().collect(),
    };
    Event::Item(Item::new(id, ItemKind::Answer(answer), ItemState::Done))
}

fn permission() -> Event {
    let kind = RequestKind::Permission(Permission {
        subjects: vec![Subject::Command {
            command: "make".into(),
            directory: None,
        }],
        reason: None,
        incomplete: None,
        choices: vec![Choice::new("yes", Effect::Allow, Lasts::Once)],
    });
    Event::Request(Request::new("r", kind))
}

/// A scripted agent that can go on without its tab, and that counts how many
/// connections it has.
#[derive(Clone)]
struct Agent {
    says: FakeAgent,
    outlives: Arc<AtomicBool>,
    live: Arc<AtomicUsize>,
}

struct Counted(Box<dyn Connection>, Agent);

impl Connection for Counted {
    fn send(&self, action: Action) -> Result<(), ChatError> {
        self.0.send(action)
    }
    fn outlives_tab(&self) -> bool {
        self.1.outlives.load(Ordering::SeqCst)
    }
    fn close(self: Box<Self>, limit: Duration) {
        let Self(connection, agent) = *self;
        connection.close(limit);
        agent.live.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Agent {
    fn new() -> Self {
        Self {
            says: FakeAgent::silent(),
            outlives: Arc::default(),
            live: Arc::default(),
        }
    }

    fn open(
        &self,
        open: Open,
        events: Sender<Event>,
        waker: made_chat::Waker,
    ) -> Result<Box<dyn Connection>, ChatError> {
        let connection = self.says.open(open, events, waker)?;
        self.live.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Counted(connection, self.clone())))
    }

    fn at_once(&self) -> ChatAgent {
        let agent = self.clone();
        opens(Arc::new(move |open, events, waker| {
            agent.open(open, events, waker)
        }))
    }

    /// Opening waits for the sender, once it told the receiver.
    fn slowly(&self) -> (ChatAgent, Receiver<()>, Sender<()>) {
        let (agent, (tells, begun), (go, gate)) = (self.clone(), mpsc::channel(), mpsc::channel());
        let (tells, gate) = (Mutex::new(tells), Mutex::new(gate));
        let open = opens(Arc::new(move |open, events, waker| {
            tells.lock().unwrap().send(()).unwrap();
            let _ = gate.lock().unwrap().recv();
            agent.open(open, events, waker)
        }));
        (open, begun, go)
    }

    fn live(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }

    /// A tab with an open conversation that has one answer.
    fn chatting(&self) -> (Tab, Chat) {
        let tab = Tab::new(self.at_once());
        let mut chat = tab.open();
        wait("the agent", || self.live() == 1);
        opened().into_iter().for_each(|event| self.says.say(event));
        self.says.say(answer("a", "before".to_owned(), 0));
        chat.until("the answer", |chat| !chat.items(None).is_empty());
        (tab, chat)
    }
}

/// Codex learns only later that it reached its shared server.
#[test]
fn an_agent_that_comes_to_outlive_the_tab_says_so() {
    let agent = Agent::new();
    let (mut tab, mut chat) = agent.chatting();
    assert!(!chat.connection.outlives_tab());
    agent.outlives.store(true, Ordering::SeqCst);
    agent.says.say(Event::Activity(Activity::Working));
    wait("the news", || chat.connection.outlives_tab());

    // And while the tab has no connection.
    tab.lose_connection();
    agent.outlives.store(false, Ordering::SeqCst);
    agent.says.say(answer("b", "more".to_owned(), 0));
    tab.connect();
    chat.until("the rest", |chat| chat.items(None).len() == 2);
    wait("the news", || !chat.connection.outlives_tab());
    tab.lose_connection();
    agent.outlives.store(true, Ordering::SeqCst);
    tab.connect();
    wait("the news", || chat.connection.outlives_tab());
}

/// CV-20: the agent goes on, its work is not opened anew under it, and a
/// request it has meanwhile can be answered.
#[test]
fn an_agent_goes_on_when_more_happened_than_is_kept() {
    let agent = Agent::new();
    let (mut tab, mut chat) = agent.chatting();
    tab.lose_connection();
    agent.says.say(Event::Activity(Activity::Working));
    for index in 0..4 {
        let id = format!("long{index}");
        agent.says.say(answer(&id, "x".repeat(15 * MB), 0));
    }
    // A text that the desktop has the beginning of would have a hole.
    agent.says.say(permission());
    agent.says.say(answer("b", "after".to_owned(), 0));
    std::thread::sleep(Duration::from_millis(200));
    tab.connect();
    chat.until("the request", |chat| !chat.requests().is_empty());
    chat.until("the answer after it", |chat| chat.items(None).len() == 3);
    assert_eq!(chat.texts(), ["before", "(notice)", "after"]);
    assert_eq!(*chat.conversation.activity(), Activity::Working);
    assert_eq!((agent.live(), agent.says.opened().len()), (1, 1));
    let ticket = chat.conversation.requests()[0].ticket();
    let allow = Answer::Choice {
        choice: "yes".into(),
        reason: None,
    };
    let action = chat.conversation.answer(ticket, allow).unwrap();
    chat.connection.send(action).unwrap();
    wait("the answer", || agent.says.taken().len() == 1);

    // It is to be opened again, which waits for the end of the work.
    wait("the word", || tab.panel.is_behind());
    agent
        .says
        .say(Event::Activity(Activity::Idle(Outcome::Completed)));
    chat.until("the end", |chat| {
        matches!(chat.activity(), Activity::Idle(_))
    });
    assert_eq!(agent.live(), 1);
    let _again = tab.open();
    assert!(!tab.panel.is_behind());
}

/// Images go before words do.
#[test]
fn images_are_the_first_that_is_not_kept() {
    let agent = Agent::new();
    let (mut tab, mut chat) = agent.chatting();
    tab.lose_connection();
    agent.says.say(Event::Activity(Activity::Working));
    for index in 0..5 {
        let id = format!("shot{index}");
        agent.says.say(answer(&id, id.clone(), 14 * MB));
    }
    std::thread::sleep(Duration::from_millis(200));
    tab.connect();
    chat.until("the answers", |chat| chat.items(None).len() == 6);
    let texts = chat.texts();
    assert_eq!(
        texts,
        ["before", "shot0", "shot1", "shot2", "shot3", "shot4"]
    );
    let items = chat.conversation.items(None).iter();
    let missing = items.filter(|item| {
        matches!(&item.kind, ItemKind::Answer(answer) if answer.images.iter().any(|image| image.source == ImageSource::Missing))
    });
    assert!((1..5).contains(&missing.count()));
    assert_eq!(agent.live(), 1);
}

/// It would be too large each time.
#[test]
fn a_conversation_that_is_too_large_to_open_is_not_opened_for_ever() {
    let agent = Agent::new();
    let (mut tab, mut chat) = agent.chatting();
    tab.lose_connection();
    for index in 0..4 {
        let id = format!("long{index}");
        agent.says.say(answer(&id, "x".repeat(15 * MB), 0));
    }
    agent
        .says
        .say(Event::Activity(Activity::Idle(Outcome::None)));
    std::thread::sleep(Duration::from_millis(200));
    tab.connect();
    chat.until("the notice", |chat| chat.items(None).len() == 2);
    assert_eq!(chat.texts(), ["before", "(notice)"]);
    assert!(!tab.panel.is_behind(), "nothing happened since it opened");
}

#[test]
fn a_chat_that_closes_while_its_agent_opens_leaves_none() {
    let agent = Agent::new();
    let (opens, begun, go) = agent.slowly();
    let mut tab = Tab::new(opens);
    let chat = tab.open();
    begun.recv().unwrap();
    // The channel of a new connection is read while the first one waits.
    tab.lose_connection();
    tab.connect();
    let since = Instant::now();
    let closes = std::thread::spawn(move || {
        chat.connection.close(Duration::from_secs(4));
        since.elapsed()
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(!closes.is_finished(), "its end was told too early");
    go.send(()).unwrap();
    assert!(closes.join().unwrap() < Duration::from_secs(4));
    assert_eq!((agent.says.opened().len(), agent.live()), (1, 0));
}

#[test]
fn a_message_that_comes_while_its_agent_opens_reaches_it() {
    let agent = Agent::new();
    let (opens, begun, go) = agent.slowly();
    let mut tab = Tab::new(opens);
    let chat = tab.open();
    begun.recv().unwrap();
    let image = Image {
        source: ImageSource::Data {
            media_type: "image/png".into(),
            bytes: vec![9; MB].into(),
        },
        name: Some("shot.png".into()),
    };
    // No agent takes images only as files: they go as they are.
    let mut writes = Conversation::new();
    opened().into_iter().for_each(|event| {
        writes.apply(event);
    });
    let prompt = Prompt {
        text: "Look".into(),
        images: vec![image],
        ..Prompt::default()
    };
    writes.enqueue(prompt);
    let message = writes.next_prompt().unwrap();
    chat.connection.send(Action::ListServers).unwrap();
    chat.connection.send(message.clone()).unwrap();
    tab.lose_connection();
    tab.connect();
    std::thread::sleep(Duration::from_millis(300));
    assert!(agent.says.taken().is_empty());
    go.send(()).unwrap();
    wait("the message", || agent.says.taken().len() == 2);
    assert_eq!(agent.says.taken(), [Action::ListServers, message]);
    let written = std::fs::read_dir(tab.folder.path()).unwrap().count();
    assert_eq!(written, 0, "nothing is written for an image");
}

/// The second conversation is not lost to the first, which opens late.
#[test]
fn a_later_opening_is_the_one_that_stays() {
    let agent = Agent::new();
    let (opens, begun, go) = agent.slowly();
    let mut tab = Tab::new(opens);
    let first = tab.open();
    begun.recv().unwrap();
    tab.lose_connection();
    drop(first);
    let mut second = tab.open();
    tab.connect();
    go.send(()).unwrap();
    go.send(()).unwrap();
    begun.recv().unwrap();
    wait("the first to end", || {
        agent.says.opened().len() == 2 && agent.live() == 1
    });
    opened().into_iter().for_each(|event| agent.says.say(event));
    second.until("the second", |chat| chat.id().is_some());
}

#[test]
fn a_tab_that_ends_waits_for_an_agent_that_opens() {
    let agent = Agent::new();
    let (opens, begun, go) = agent.slowly();
    let tab = Tab::new(opens);
    let _chat = tab.open();
    begun.recv().unwrap();
    let host = Arc::new(tab.host);
    let ends = {
        let host = Arc::clone(&host);
        std::thread::spawn(move || host.end(Duration::from_secs(4)))
    };
    std::thread::sleep(Duration::from_millis(300));
    assert!(!ends.is_finished());
    go.send(()).unwrap();
    ends.join().unwrap();
    assert_eq!((agent.says.opened().len(), agent.live()), (1, 0));
}

/// A server that sends without an end to a window that takes nothing.
#[test]
fn what_waits_for_the_window_has_a_limit() {
    let panel = ChatPanel::new(|| {});
    let (ours, theirs): (PanelLink, HostLink) = (Link::new(|| {}), Link::new(|| {}));
    carry(ours.clone(), theirs.clone());
    panel.attach(ours.clone());
    theirs.receive().unwrap();
    theirs.send(&ToPanel::Hello {
        generation: 0,
        taken: 0,
    });
    wait("the greeting", || panel.is_connected());
    let (sender, events) = mpsc::channel();
    let spec = Spec {
        folder: RemotePath::new("/work").unwrap(),
        conversation: None,
        branch: None,
        options: Vec::new(),
        watch: false,
    };
    let woken = Arc::new(AtomicBool::new(false));
    let wakes = Arc::clone(&woken);
    let connection = panel.open(
        spec,
        sender,
        Arc::new(move |why| {
            wakes.fetch_or(why == made_chat::Wake::Status, Ordering::SeqCst);
        }),
    );
    assert!(matches!(theirs.receive(), Some((ToHost::Open { .. }, _))));
    let reads = theirs.clone();
    std::thread::spawn(move || while reads.receive().is_some() {});
    let text = "x".repeat(5 * MB);
    let text = format!("{{\"Append\":{{\"id\":\"a\",\"text\":\"{text}\"}}}}");
    let send = |number: u64| {
        let content = serde_json::json!({ "text": text.len(), "images": [] });
        let event = ToPanel::Event {
            generation: 1,
            number,
            after: number - 1,
            content: serde_json::from_value(content).unwrap(),
        };
        theirs.send_data(&event, &[text.as_bytes()])
    };
    // A window that takes them can have as many as there are.
    let mut taken = 0;
    for number in 1..=30 {
        assert!(send(number));
        wait("the event", || {
            let count = events.try_iter().count();
            connection.took(count);
            taken += count;
            taken as u64 == number
        });
    }
    assert!(!woken.load(Ordering::SeqCst));
    assert!((31..=130).any(|number| !send(number)), "nothing ended it");
    assert!(woken.load(Ordering::SeqCst), "a hidden tab takes them too");
    wait("the end", || !panel.is_connected());
    assert!(events.try_iter().count() < 20);
}
