//! The chat of an SSH tab across a connection that comes and goes: the panel
//! on the desktop, the host on the server and a scripted agent.
//! The server is never a Windows computer.
#![cfg(unix)]

use made_chat::fake::FakeAgent;
use made_chat::{
    Action, Activity, Answer, AnswerText, Capabilities, ChatError, Choice, Connection,
    Conversation, Effect, Event, Found, Image, ImageSource, Item, ItemKind, ItemState, Lasts, Open,
    Opened, Outcome, Permission, Prompt, QueuedState, Reason, Request, RequestKind, Subject,
    UserMessage,
};
use made_remote::browser_link::{carry, Link};
use made_remote::chat_agents::ChatAgent;
use made_remote::chat_host::{ChatHost, Start};
use made_remote::chat_link::{self, HostLink, PanelLink, Question, Spec, ToHost, ToPanel};
use made_remote::chat_panel::ChatPanel;
use made_remote::protocol::{LaunchTarget, RemotePath};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Tab {
    agent: FakeAgent,
    host: ChatHost,
    panel: ChatPanel,
    link: Option<PanelLink>,
    folder: tempfile::TempDir,
}

/// The chat of the window.
struct Chat {
    connection: Box<dyn Connection>,
    events: Receiver<Event>,
    conversation: Conversation,
}

/// More than fits one piece, and an image.
fn found_there(open: &Open) -> Option<Found> {
    let id = open.conversation.as_ref()?.as_str();
    (id == "c1").then(|| Found {
        items: earlier(&open.folder).into(),
        whole: true,
        runs: true,
    })
}

fn earlier(folder: &std::path::Path) -> Vec<Item> {
    let image = Image {
        source: ImageSource::Data {
            media_type: "image/png".into(),
            bytes: vec![7; chat_link::PIECE].into(),
        },
        name: None,
    };
    let answer = AnswerText {
        text: format!("[page]({}/page.html)", folder.display()).into(),
        images: vec![image],
    };
    let long = AnswerText {
        text: "x".repeat(chat_link::PIECE).into(),
        images: Vec::new(),
    };
    [answer, long]
        .into_iter()
        .enumerate()
        .map(|(at, text)| Item::new(format!("i{at}"), ItemKind::Answer(text), ItemState::Done))
        .collect()
}

/// CV-20, for the artifacts over the terminal: all of what the agent's own
/// file names arrives, without a connection of the chat.
#[test]
fn what_a_conversation_made_is_found_on_the_server() {
    let agent = FakeAgent::silent();
    let mut tab = Tab::new(agent.clone());
    let folder = std::fs::canonicalize(tab.folder.path()).unwrap();
    tab.connect();
    let asker = tab.panel.asker();
    let found = asker.find(&path(&folder), &"c1".into()).unwrap();
    assert!(found.whole && found.runs);
    let kinds = |items: Vec<Item>| -> Vec<_> { items.into_iter().map(|item| item.kind).collect() };
    assert!(kinds(found.items.into()) == kinds(earlier(&folder)));
    assert!(asker.find(&path(&folder), &"other".into()).is_none());
    assert!(agent.opened().is_empty(), "nothing opens for it");
}

fn agent_of(agent: &FakeAgent) -> ChatAgent {
    let opens = agent.clone();
    ChatAgent {
        program: made_remote::sessions::SessionProgram::Claude,
        open: Arc::new(move |open, events, waker| opens.open(open, events, waker)),
        watch: None,
        look: Some(found_there),
        shared: false,
        options: &[],
        prompt: &[],
        recorded: None,
    }
}

impl Tab {
    fn new(agent: FakeAgent) -> Self {
        let start = Start {
            program: "/bin/agent".into(),
            environment: vec![("SERVER".into(), "1".into())],
            home: None,
        };
        Self {
            host: ChatHost::new(agent_of(&agent), start),
            agent,
            panel: ChatPanel::new(|| {}),
            link: None,
            folder: tempfile::tempdir().unwrap(),
        }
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
        wait("the end", || !self.panel.is_connected());
    }

    fn spec(&self) -> Spec {
        Spec {
            folder: RemotePath::new(self.folder.path().to_str().unwrap()).unwrap(),
            conversation: None,
            branch: None,
            options: Vec::new(),
            watch: false,
        }
    }

    fn open(&self) -> Chat {
        let before = self.agent.opened().len();
        let (sender, events) = mpsc::channel();
        let connection = self.panel.open(self.spec(), sender, Arc::new(|_| {}));
        let mut chat = Chat {
            connection,
            events,
            conversation: Conversation::new(),
        };
        wait("the agent", || self.agent.opened().len() > before);
        self.agent.say(Event::Opened(Opened {
            conversation: Some("c".into()),
            version: Some("1".into()),
            capabilities: Capabilities::default(),
        }));
        self.agent
            .say(Event::Activity(Activity::Idle(Outcome::None)));
        chat.until("open", |chat| {
            *chat.activity() == Activity::Idle(Outcome::None)
        });
        chat
    }
}

impl Chat {
    fn take(&mut self) {
        for event in self.events.try_iter() {
            self.conversation.apply(event);
        }
    }

    fn until(&mut self, what: &str, seen: impl Fn(&Conversation) -> bool) {
        wait(what, || {
            self.take();
            seen(&self.conversation)
        });
    }

    fn dispatch(&mut self, action: Action) {
        self.conversation.dispatch(self.connection.as_ref(), action);
    }

    fn text(&self) -> String {
        let texts = self
            .conversation
            .items(None)
            .iter()
            .map(|item| match &item.kind {
                ItemKind::Answer(answer) => answer.text.as_str(),
                _ => "",
            });
        texts.collect()
    }
}

#[track_caller]
fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "no sign of {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn answer(id: &str) -> Event {
    Event::Item(Item::new(
        id,
        ItemKind::Answer(AnswerText::default()),
        ItemState::Running,
    ))
}

fn permission() -> Event {
    Event::Request(Request::new(
        "r",
        RequestKind::Permission(Permission {
            subjects: vec![Subject::Address("example.com".into())],
            reason: None,
            incomplete: None,
            choices: vec![Choice::new("yes", Effect::Allow, Lasts::Once)],
        }),
    ))
}

/// CV-20, Connection lost during an answer.
#[test]
fn an_answer_is_whole_after_connections_that_were_lost() {
    let mut tab = Tab::new(FakeAgent::silent());
    tab.connect();
    let mut chat = tab.open();
    tab.agent.say(Event::Activity(Activity::Working));
    tab.agent.say(answer("a"));
    let mut whole = String::new();
    for round in 0..12 {
        for piece in 0..300 {
            let piece = format!("{round}.{piece} ");
            tab.agent.say(Event::Append {
                id: "a".into(),
                text: piece.as_str().into(),
            });
            whole += &piece;
            if piece.ends_with("50 ") {
                chat.take();
            }
        }
        tab.lose_connection();
        assert!(whole.starts_with(&{
            chat.take();
            chat.text()
        }));
        // The agent goes on meanwhile.
        for piece in 0..50 {
            let piece = format!("away {piece} ");
            tab.agent.say(Event::Append {
                id: "a".into(),
                text: piece.as_str().into(),
            });
            whole += &piece;
        }
        tab.connect();
    }
    tab.agent.say(Event::ItemState {
        id: "a".into(),
        state: ItemState::Done,
    });
    tab.agent
        .say(Event::Activity(Activity::Idle(Outcome::Completed)));
    chat.until("the end of the answer", |chat| {
        *chat.activity() == Activity::Idle(Outcome::Completed)
    });
    assert_eq!(chat.text(), whole);
    assert_eq!(chat.conversation.items(None).len(), 1);
    assert_eq!(tab.agent.opened().len(), 1, "it was not interrupted");
}

/// CV-20, Permission asked while disconnected.
#[test]
fn a_permission_that_was_asked_for_meanwhile_is_answered_once() {
    let mut tab = Tab::new(FakeAgent::silent());
    tab.connect();
    let mut chat = tab.open();
    tab.lose_connection();
    tab.agent.say(Event::Activity(Activity::Working));
    tab.agent.say(permission());
    std::thread::sleep(Duration::from_millis(50));
    chat.take();
    assert!(chat.conversation.requests().is_empty());
    tab.connect();
    chat.until("the request", |chat| chat.requests().len() == 1);
    let ticket = chat.conversation.requests()[0].ticket();
    let yes = Answer::Choice {
        choice: "yes".into(),
        reason: None,
    };
    let action = chat.conversation.answer(ticket, yes).unwrap();
    chat.dispatch(action.clone());
    wait("the answer", || !tab.agent.taken().is_empty());
    tab.lose_connection();
    tab.connect();
    tab.agent.say(Event::RequestEnded("r".into()));
    tab.agent
        .say(Event::Activity(Activity::Idle(Outcome::Completed)));
    chat.until("the rest", |chat| {
        *chat.activity() == Activity::Idle(Outcome::Completed)
    });
    assert_eq!(tab.agent.taken(), [action]);
}

/// SSH-20: another Made, or this one started again, knows nothing of the
/// conversation that goes on.
#[test]
fn another_made_goes_on_with_the_answer_and_its_question() {
    let mut tab = Tab::new(FakeAgent::silent());
    tab.connect();
    let mut chat = tab.open();
    let first = chat.conversation.enqueue(Prompt {
        text: "go".into(),
        ..Prompt::default()
    });
    let action = chat.conversation.next_prompt().unwrap();
    chat.dispatch(action);
    wait("the message", || tab.agent.taken().len() == 1);
    tab.agent.say(Event::PromptAccepted(first));
    tab.agent.say(answer("a"));
    for piece in ["Hel", "lo"] {
        tab.agent.say(Event::Append {
            id: "a".into(),
            text: piece.into(),
        });
    }
    tab.agent.say(permission());
    chat.until("the request", |chat| chat.requests().len() == 1);
    tab.lose_connection();
    tab.host.pass_on();

    tab.panel = ChatPanel::new(|| {});
    let (sender, events) = mpsc::channel();
    let mut other = Chat {
        connection: tab.panel.take_over(sender, Arc::new(|_| {})),
        events,
        conversation: Conversation::taking_over(),
    };
    assert!(
        other.connection.send(Action::Stop).is_err(),
        "not there yet"
    );
    tab.connect();
    other.until("all of it", |chat| chat.requests().len() == 1);
    assert_eq!(other.text(), "Hello");
    other.until("the work", |chat| *chat.activity() == Activity::Working);
    assert_eq!(tab.agent.opened().len(), 1, "it was not interrupted");

    // It goes on over a connection that was lost, and each action arrives once.
    tab.lose_connection();
    tab.agent.say(Event::Append {
        id: "a".into(),
        text: ", world".into(),
    });
    tab.connect();
    other.until("the rest", |chat| chat.items(None).len() == 1);
    wait("the text", || {
        other.take();
        other.text() == "Hello, world"
    });
    let ticket = other.conversation.requests()[0].ticket();
    let yes = Answer::Choice {
        choice: "yes".into(),
        reason: None,
    };
    let answer = other.conversation.answer(ticket, yes).unwrap();
    other.dispatch(answer.clone());
    wait("the answer", || tab.agent.taken().len() == 2);
    assert_eq!(tab.agent.taken()[1], answer);
    drop(other);
    wait("its end", || tab.host.standing().is_none());

    // What it opens after that is no earlier connection of the first Made.
    let _next = tab.open();
    assert_eq!(tab.agent.opened().len(), 2);
    drop(chat);
}

/// SSH-20: nothing is there to go on with, and what another Made asks first is
/// not taken for a question of the earlier one.
#[test]
fn another_made_without_a_conversation_begins_anew() {
    let mut tab = Tab::new(FakeAgent::silent());
    tab.connect();
    drop(tab.open());
    wait("its end", || tab.host.standing().is_none());
    tab.lose_connection();
    tab.host.pass_on();
    tab.panel = ChatPanel::new(|| {});
    let (sender, events) = mpsc::channel();
    let _connection = tab.panel.take_over(sender, Arc::new(|_| {}));
    tab.connect();
    let end = events.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(end, Event::Activity(Activity::Ended(_))));
    let _chat = tab.open();
    assert_eq!(tab.agent.opened().len(), 2);
}

/// The server took each action, and the connection broke before Made heard so.
#[test]
fn an_action_that_was_not_confirmed_reaches_the_agent_once() {
    let mut tab = Tab::new(FakeAgent::silent());
    tab.connect();
    let mut chat = tab.open();
    for index in 0..20 {
        let id = chat.conversation.enqueue(Prompt {
            text: format!("message {index}").into(),
            images: vec![Image {
                source: ImageSource::Data {
                    media_type: "image/png".into(),
                    bytes: vec![index; 200_000].into(),
                },
                name: None,
            }],
            ..Prompt::default()
        });
        let action = chat.conversation.next_prompt().unwrap();
        chat.dispatch(action);
        if index % 3 == 0 {
            // Somewhere on the way, there or back.
            std::thread::sleep(Duration::from_millis(u64::from(index)));
            tab.lose_connection();
            tab.connect();
        }
        wait("the message", || {
            tab.agent.taken().len() == usize::from(index) + 1
        });
        tab.agent.say(Event::PromptAccepted(id));
        tab.agent
            .say(Event::Activity(Activity::Idle(Outcome::Completed)));
        chat.until("its turn", |chat| {
            chat.queue().is_empty() && *chat.activity() == Activity::Idle(Outcome::Completed)
        });
    }
    let texts: Vec<_> = tab
        .agent
        .taken()
        .iter()
        .map(|action| match action {
            Action::Prompt { prompt, .. } => {
                let ImageSource::Data { bytes, .. } = &prompt.images[0].source else {
                    panic!("no image")
                };
                assert_eq!(bytes.len(), 200_000);
                format!("{} {}", prompt.text.as_str(), bytes[0])
            }
            _ => panic!("another action"),
        })
        .collect();
    let sent: Vec<_> = (0..20).map(|it| format!("message {it} {it}")).collect();
    assert_eq!(texts, sent);
}

#[test]
fn what_the_agent_refuses_comes_back_to_where_the_user_can_act() {
    let refuses = FakeAgent::new(|_| Err(ChatError::with_detail(Reason::Refused, "no")));
    let mut tab = Tab::new(refuses);
    tab.connect();
    let mut chat = tab.open();
    chat.conversation.enqueue(Prompt {
        text: "hello".into(),
        ..Prompt::default()
    });
    let action = chat.conversation.next_prompt().unwrap();
    chat.dispatch(action);
    chat.until("the refusal", |chat| {
        matches!(chat.queue()[0].state(), QueuedState::Refused(_))
    });
    let QueuedState::Refused(error) = chat.conversation.queue()[0].state().clone() else {
        unreachable!()
    };
    assert_eq!(error.detail().unwrap().as_str(), "no");
}

#[test]
fn one_large_event_is_kept_whole() {
    let mut tab = Tab::new(FakeAgent::silent());
    tab.connect();
    let mut chat = tab.open();
    // One that is larger alone is no reason: it would come again.
    let long = |id: String, bytes: usize| {
        Event::Item(Item::new(
            id,
            ItemKind::User(UserMessage {
                images: vec![Image {
                    source: ImageSource::Data {
                        media_type: "image/png".into(),
                        bytes: vec![1; bytes].into(),
                    },
                    name: None,
                }],
                ..UserMessage::default()
            }),
            ItemState::Done,
        ))
    };
    tab.lose_connection();
    tab.agent.say(long("large".to_owned(), 40 * 1024 * 1024));
    tab.agent.say(long("small".to_owned(), 1));
    tab.connect();
    chat.until("both", |chat| chat.items(None).len() == 2);
    let whole = chat.conversation.items(None).iter().all(|item| {
        matches!(&item.kind, ItemKind::User(user) if user.images[0].source != ImageSource::Missing)
    });
    assert!(whole && !tab.panel.is_behind());
}

#[test]
fn a_chat_that_opens_without_a_connection_begins_when_there_is_one() {
    let mut tab = Tab::new(FakeAgent::silent());
    let (sender, events) = mpsc::channel();
    let connection = tab.panel.open(tab.spec(), sender, Arc::new(|_| {}));
    connection.send(Action::ListServers).unwrap();
    assert!(tab.agent.opened().is_empty());
    tab.connect();
    wait("the action", || tab.agent.taken() == [Action::ListServers]);
    let opened = &tab.agent.opened()[0];
    assert_eq!(opened.program, std::path::Path::new("/bin/agent"));
    assert_eq!(opened.environment.len(), 1, "the server's own variables");

    // One that closes while Made is away ends when it is back.
    tab.lose_connection();
    let closes = std::thread::spawn(move || connection.close(Duration::from_secs(1)));
    std::thread::sleep(Duration::from_millis(50));
    assert!(!closes.is_finished());
    tab.connect();
    closes.join().unwrap();
    tab.agent.say(Event::Title("late".into()));
    assert!(events.recv_timeout(Duration::from_millis(50)).is_err());
}

#[test]
fn an_agent_that_cannot_start_and_a_lost_session_are_told_as_the_end() {
    let mut tab = Tab::new(FakeAgent::silent());
    tab.connect();
    let (sender, events) = mpsc::channel();
    let spec = Spec {
        folder: RemotePath::new("/not/there").unwrap(),
        ..tab.spec()
    };
    let connection = tab.panel.open(spec, sender, Arc::new(|_| {}));
    let event = events.recv_timeout(Duration::from_secs(10)).unwrap();
    let Event::Activity(Activity::Ended(error)) = event else {
        panic!("another event");
    };
    assert_eq!(*error.reason(), Reason::NotStarted);
    connection.close(Duration::from_secs(1));

    let mut chat = tab.open();
    tab.panel.lose();
    chat.until("the end", |chat| {
        *chat.activity() == Activity::Ended(Reason::Ended.into())
    });
    // Nothing waits for a server that is gone.
    chat.connection.close(Duration::from_secs(60));
}

fn path(path: &std::path::Path) -> RemotePath {
    RemotePath::new(path.to_str().unwrap()).unwrap()
}

#[test]
fn the_server_tells_about_its_folders_and_files() {
    let mut tab = Tab::new(FakeAgent::silent());
    let folder = std::fs::canonicalize(tab.folder.path()).unwrap();
    std::fs::create_dir_all(folder.join("app/.git")).unwrap();
    std::fs::write(folder.join("app/view.rs"), "").unwrap();
    let place = tab.panel.ask(Question::Place {
        folder: path(&folder.join("app")),
        conversation: None,
    });
    // It waits for the connection.
    tab.connect();
    let answer = place.recv_timeout(Duration::from_secs(10)).unwrap();
    let chat_link::Answer::Place(place) = answer else {
        panic!("another answer");
    };
    let coverage = place.coverage.unwrap();
    assert_eq!(coverage.shown, folder.join("app"));
    assert_eq!(
        coverage.reach(),
        made_remote::folder_trust::Reach::Repository
    );
    assert!(place.gone.is_none() && !place.stored && !place.nothing);
    let files = tab.panel.ask(Question::Files {
        folder: path(&folder.join("app")),
        query: "VIEW".into(),
    });
    let answer = files.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(answer, chat_link::Answer::Files(vec!["view.rs".to_owned()]));
}

/// The panel learns of a file only what is below the folder it names, as with
/// every other file of the server.
#[test]
fn files_are_looked_at_below_a_folder_alone() {
    let outer = tempfile::tempdir().unwrap();
    let outer = std::fs::canonicalize(outer.path()).unwrap();
    let root = outer.join("root");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("page.html"), "four").unwrap();
    std::fs::write(outer.join("secret"), "secret").unwrap();
    let mut tab = Tab::new(FakeAgent::silent());
    let looks = tab.panel.ask(Question::Looks {
        root: path(&root),
        grant: None,
        paths: vec![
            path(&root.join("page.html")),
            path(&root.join("nothing")),
            path(&outer.join("secret")),
            path(&root),
        ],
    });
    tab.connect();
    let answer = looks.recv_timeout(Duration::from_secs(10)).unwrap();
    let chat_link::Answer::Looks(seen) = answer else {
        panic!("another answer");
    };
    let chat_link::FileSeen::Here {
        path: found,
        size: 4,
        modified: Some(_),
    } = &seen[0]
    else {
        panic!("the page is not seen: {:?}", seen[0]);
    };
    assert_eq!(*found, path(&root.join("page.html")));
    assert_eq!(seen[1], chat_link::FileSeen::Gone);
    assert_eq!(seen[2], chat_link::FileSeen::Refused);
    assert_eq!(seen[3], chat_link::FileSeen::Refused);

    // The content of one arrives in pieces, for another thread.
    let image: Vec<u8> = (0..chat_link::PIECE + 5).map(|at| at as u8).collect();
    std::fs::write(root.join("image.png"), &image).unwrap();
    let asker = tab.panel.asker();
    let piece = |file: &std::path::Path, offset: usize| {
        let question = Question::Piece {
            root: path(&root),
            grant: None,
            path: path(file),
            offset: offset as u64,
        };
        match asker.ask(question) {
            Some(chat_link::Answer::Piece(piece)) => piece,
            _ => panic!("another answer"),
        }
    };
    let first = piece(&root.join("image.png"), 0).unwrap();
    let last = piece(&root.join("image.png"), chat_link::PIECE).unwrap();
    assert_eq!(first.size, image.len() as u64);
    assert!([first.bytes, last.bytes].concat() == image);
    assert!(piece(&outer.join("secret"), 0).is_none());
    drop(tab.panel);
    assert!(asker.ask(looks_at_nothing()).is_none());
}

#[test]
fn a_granted_folder_is_read_only_outside_the_root() {
    let outer = tempfile::tempdir().unwrap();
    let outer = std::fs::canonicalize(outer.path()).unwrap();
    let root = outer.join("root");
    let allowed = outer.join("allowed");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&allowed).unwrap();
    std::fs::write(allowed.join("pic.png"), b"png").unwrap();
    std::fs::write(outer.join("secret"), b"secret").unwrap();
    let mut tab = Tab::new(FakeAgent::silent());
    tab.connect();
    let asker = tab.panel.asker();
    let looks = asker.ask(Question::Looks {
        root: path(&root),
        grant: Some(path(&allowed)),
        paths: vec![
            path(&allowed.join("pic.png")),
            path(&outer.join("secret")),
            path(&root.join("missing")),
        ],
    });
    let Some(chat_link::Answer::Looks(seen)) = looks else {
        panic!("another answer");
    };
    assert!(matches!(
        &seen[0],
        chat_link::FileSeen::Here { path: found, size: 3, .. }
            if *found == path(&allowed.join("pic.png"))
    ));
    assert_eq!(seen[1], chat_link::FileSeen::Refused);
    assert_eq!(seen[2], chat_link::FileSeen::Gone);

    let piece = |grant: Option<RemotePath>, file: &std::path::Path| {
        let question = Question::Piece {
            root: path(&root),
            grant,
            path: path(file),
            offset: 0,
        };
        match asker.ask(question) {
            Some(chat_link::Answer::Piece(piece)) => piece,
            _ => panic!("another answer"),
        }
    };
    assert!(piece(Some(path(&allowed)), &allowed.join("pic.png"))
        .is_some_and(|piece| piece.bytes == b"png"));
    assert!(piece(None, &allowed.join("pic.png")).is_none());
    assert!(piece(Some(path(&allowed)), &outer.join("secret")).is_none());
}

fn looks_at_nothing() -> Question {
    Question::Looks {
        root: RemotePath::new("/").unwrap(),
        grant: None,
        paths: Vec::new(),
    }
}

/// A server that is not one of Made's own cannot say anything twice or leave
/// anything out.
#[test]
fn an_event_out_of_order_ends_the_channel() {
    let panel = ChatPanel::new(|| {});
    let (ours, theirs): (PanelLink, HostLink) = (Link::new(|| {}), Link::new(|| {}));
    carry(ours.clone(), theirs.clone());
    panel.attach(ours.clone());
    assert!(matches!(theirs.receive(), Some((ToHost::Hello { .. }, _))));
    theirs.send(&ToPanel::Hello {
        generation: 0,
        taken: 0,
    });
    wait("the greeting", || panel.is_connected());
    let (sender, events) = mpsc::channel();
    let woken = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&woken);
    let _connection = panel.open(
        Spec {
            folder: RemotePath::new("/").unwrap(),
            conversation: None,
            branch: None,
            options: Vec::new(),
            watch: false,
        },
        sender,
        Arc::new(move |_| {
            count.fetch_add(1, Ordering::Relaxed);
        }),
    );
    assert!(matches!(theirs.receive(), Some((ToHost::Open { .. }, _))));
    let say = |number, text: &str| {
        let content = serde_json::json!({ "text": text.len(), "images": [] });
        let message = ToPanel::Event {
            generation: 1,
            number,
            after: number - 1,
            content: serde_json::from_value(content).unwrap(),
        };
        theirs.send_data(&message, &[text.as_bytes()])
    };
    say(1, r#"{"Compacting":true}"#);
    say(1, r#"{"Compacting":true}"#);
    assert!(events.recv_timeout(Duration::from_secs(10)).is_ok());
    assert!(events.recv_timeout(Duration::from_millis(50)).is_err());
    assert_eq!(woken.load(Ordering::Relaxed), 1);
    say(3, r#"{"Compacting":false}"#);
    wait("the end", || ours.is_closed());
    assert!(events.try_recv().is_err());
}

#[test]
fn every_agent_that_a_tab_can_have_has_a_chat() {
    for target in [
        LaunchTarget::OpenCode,
        LaunchTarget::Grok,
        LaunchTarget::Claude,
        LaunchTarget::Antigravity,
        LaunchTarget::Codex,
    ] {
        assert!(ChatAgent::of(target).is_some());
    }
}
