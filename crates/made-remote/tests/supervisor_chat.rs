//! The chat of an SSH tab over its real parts: a supervisor with a real
//! terminal, the client of the desktop and a loopback connection. The agent is
//! scripted, or a program that does not want to end.
#![cfg(unix)]

#[path = "../../made-app/tests/isolated_home/mod.rs"]
mod isolated_home;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use isolated_home::isolated;
use made_chat::fake::FakeAgent;
use made_chat::{Activity, Connection, Event, OptionKind, Outcome, ProviderUsage, UsageBilling};
use made_platform::ssh::SshEvent;
use made_remote::chat_agents::{ChatAgent, Recorded};
use made_remote::chat_link::{self, Answer, ChildChange, Question, Spec};
use made_remote::chat_panel::ChatPanel;
use made_remote::client::{ClientStream, RemoteClient};
use made_remote::kept::{Record, Standing};
use made_remote::protocol::*;
use made_remote::supervisor::{capability_bytes, ChildLaunch, Endpoint, Supervisor};
use made_terminal::{PtyEvent, TerminalCore, TerminalSize, TerminalTransport};

const LIMIT: Duration = Duration::from_secs(20);

/// The desktop's end of the connection.
struct Socket {
    stream: TcpStream,
    received: Receiver<SshEvent>,
}

impl ClientStream for Socket {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.stream.write_all(bytes)
    }
    fn poll(&mut self) -> Option<SshEvent> {
        self.received.try_recv().ok()
    }
    fn detach(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

struct Tab {
    temp: tempfile::TempDir,
    folder: PathBuf,
    identity: Identity,
    first: Operation,
    endpoint: Endpoint,
    runner: thread::JoinHandle<Result<(), ErrorCode>>,
    panel: ChatPanel,
    client: Option<RemoteClient>,
    screen: TerminalCore,
    exits: usize,
}

fn path(path: &Path) -> RemotePath {
    RemotePath::new(path.as_os_str().as_encoded_bytes().to_vec()).unwrap()
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let limit = Instant::now() + LIMIT;
    while !done() {
        assert!(Instant::now() < limit, "still waiting for {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn activity(events: &Receiver<Event>) -> Activity {
    match events.recv_timeout(LIMIT).expect("an event") {
        Event::Activity(activity) => activity,
        _ => panic!("another event"),
    }
}

fn is_alive(process: &str) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", process])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// The program of the agent: it writes how it was started into `started`,
/// says so and then reads.
const PROGRAM: &str = "#!/bin/sh\necho \"$$ $*\" >> started\necho \"works with $*\"\ncat\n";

/// It and its child end only by force.
const STUBBORN: &str = "#!/bin/sh\ntrap '' HUP INT TERM\nsleep 300 &\necho \"$$ $!\" >> started\n\
                        while :; do sleep 1; done\n";

impl Tab {
    fn new(agent: ChatAgent, program: &str, chat: bool) -> Self {
        Self::with(agent, program, chat, |supervisor| supervisor)
    }

    fn with(
        agent: ChatAgent,
        program: &str,
        chat: bool,
        change: impl FnOnce(Supervisor) -> Supervisor,
    ) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let folder = std::fs::canonicalize(temp.path()).unwrap().join("work");
        std::fs::create_dir_all(&folder).unwrap();
        let script = temp.path().join("agent");
        std::fs::write(&script, program).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = temp.path().join("remote/runtime/sha256-0123456789abcdef");
        made_platform::ensure_private_directory(&runtime).unwrap();
        let identity = Identity {
            authority: AuthorityId::random().unwrap(),
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        };
        let first = Operation::Open {
            resume: None,
            directory: path(&folder),
            target: LaunchTarget::Claude,
            rows: 24,
            cols: 80,
            chat,
        };
        let supervisor = Supervisor::create(
            &WireEnvelope::new(identity.clone(), 1, first.clone()),
            runtime.clone(),
            temp.path(),
            Path::new(env!("CARGO_BIN_EXE_made-remote")),
            ChildLaunch {
                program: script.clone(),
                args: Vec::new(),
                cwd: folder.clone(),
                env: vec![
                    ("HOME".into(), temp.path().into()),
                    ("PATH".into(), "/usr/bin:/bin".into()),
                    ("TERM".into(), "xterm-256color".into()),
                ],
            },
            None,
        )
        .expect("supervisor create");
        let home = Some(temp.path().to_path_buf());
        let supervisor = change(supervisor.with_chat(agent, script, home));
        let runner = thread::spawn(move || supervisor.run());
        let mut endpoint = None;
        wait("the endpoint", || {
            let bytes = std::fs::read(runtime.join("endpoint.json")).ok();
            endpoint = bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok());
            endpoint.is_some()
        });
        let mut tab = Self {
            temp,
            folder,
            identity,
            first,
            endpoint: endpoint.unwrap(),
            runner,
            panel: ChatPanel::new(|| {}),
            client: None,
            screen: TerminalCore::with_size(TerminalSize { rows: 24, cols: 80 }, 1_000),
            exits: 0,
        };
        let first = tab.first.clone();
        tab.connect(first);
        tab
    }

    fn connect(&mut self, first: Operation) {
        let mut stream = TcpStream::connect(self.endpoint.addr).expect("connect");
        stream.set_nodelay(true).unwrap();
        let identity = self.identity.clone();
        stream
            .write_all(&capability_bytes(&identity).unwrap())
            .unwrap();
        stream.write_all(&identity.authority.0).unwrap();
        stream.write_all(&identity.epoch.to_be_bytes()).unwrap();
        let mut reads = stream.try_clone().unwrap();
        let (sender, received) = mpsc::channel();
        thread::spawn(move || {
            let mut buffer = [0; 16 * 1024];
            while let Ok(count @ 1..) = reads.read(&mut buffer) {
                if sender
                    .send(SshEvent::Data(buffer[..count].to_vec()))
                    .is_err()
                {
                    break;
                }
            }
        });
        let client =
            RemoteClient::new(Socket { stream, received }, identity, path(&self.folder)).unwrap();
        client.request(first, None).unwrap();
        wait("the attachment", || {
            client
                .poll_reply()
                .is_some_and(|reply| reply.operation == Operation::Attached)
        });
        let asked = client.request(Operation::Capabilities, None).unwrap();
        wait("what the server can do", || {
            let Some(reply) = client.poll_reply() else {
                return false;
            };
            assert_eq!(reply.request_id, asked);
            let Operation::CapabilitiesResult { capabilities } = reply.operation else {
                panic!("another answer");
            };
            assert_eq!(capabilities.chat, chat_link::VERSION);
            true
        });
        self.client = Some(client);
        self.begin_channel();
    }

    /// The channel of the chat on the connection that there is.
    fn begin_channel(&mut self) -> chat_link::PanelLink {
        let link = self.client.as_ref().unwrap().chat_link().unwrap();
        self.panel.attach(link.clone());
        // The channel follows the picture of the terminal, which the window
        // takes.
        wait("the channel", || {
            self.pump();
            self.panel.is_connected()
        });
        link
    }

    fn lose_connection(&mut self) {
        self.client.take().unwrap().disconnect();
        wait("the end of the channel", || !self.panel.is_connected());
    }

    /// Made quits; what the server answers.
    fn leave(&mut self) -> Operation {
        let client = self.client.take().unwrap();
        let id = client.request(Operation::Leave, None).unwrap();
        let mut answer = None;
        wait("the answer", || {
            let reply = client.poll_reply().filter(|reply| reply.request_id == id);
            answer = reply.map(|reply| reply.operation);
            answer.is_some()
        });
        client.disconnect();
        answer.unwrap()
    }

    fn connect_again(&mut self) {
        self.identity.epoch += 1;
        self.screen = TerminalCore::with_size(TerminalSize { rows: 24, cols: 80 }, 1_000);
        self.connect(Operation::Attach { rows: 24, cols: 80 });
    }

    /// Take what the terminal shows.
    fn pump(&mut self) {
        let mut terminal = self.client.as_ref().unwrap().terminal_transport();
        while let Some(event) = terminal.poll() {
            match event {
                PtyEvent::Data(bytes) => self.screen.feed(&bytes),
                PtyEvent::Exited(_) => {
                    self.exits += 1;
                    break;
                }
                _ => {}
            }
        }
    }

    fn until_shown(&mut self, text: &str) {
        wait(text, || {
            self.pump();
            self.screen.screen_text().contains(text)
        });
    }

    fn open(&self) -> (Box<dyn Connection>, Receiver<Event>) {
        let (sender, events) = mpsc::channel();
        let spec = Spec {
            folder: path(&self.folder),
            conversation: None,
            branch: None,
            options: Vec::new(),
            watch: false,
        };
        let connection = self.panel.open(spec, sender, Arc::new(|_| {}));
        (connection, events)
    }

    fn change(&self, change: ChildChange) -> Result<Option<String>, ()> {
        let answer = self.panel.ask(Question::Change(change));
        match answer.recv_timeout(LIMIT).expect("the change was done") {
            Answer::Changed(outcome) => {
                outcome.map(|mode| mode.map(|mode| mode.as_str().to_owned()))
            }
            _ => panic!("another answer"),
        }
    }

    fn start(&self, prompt: Option<&str>) -> Result<Option<String>, ()> {
        self.change(ChildChange::Start {
            folder: path(&self.folder),
            conversation: Some("c1".into()),
            options: vec![(OptionKind::Model, "opus".into())],
            prompt: prompt.map(Into::into),
        })
    }

    fn end(&self) -> Result<Option<String>, ()> {
        self.change(ChildChange::End {
            folder: path(&self.folder),
            conversation: Some("c1".into()),
        })
    }

    /// Each start of the program, as it wrote it.
    fn started(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.folder.join("started")).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    /// Close the tab as its tab in the window does. How long the end took.
    fn close(self) -> Duration {
        let since = Instant::now();
        let client = self.client.unwrap();
        client.request(Operation::Close, None).unwrap();
        self.runner.join().unwrap().unwrap();
        since.elapsed()
    }
}

/// An agent like Claude Code, whose conversation is `agent`.
fn scripted(agent: &FakeAgent) -> ChatAgent {
    let opens = agent.clone();
    ChatAgent {
        open: Arc::new(move |open, events, waker| opens.open(open, events, waker)),
        watch: None,
        recorded: Some(Recorded {
            length: |_, _| Some(7),
            nothing: |_| false,
            since: |_, id, length| Some(format!("{id} after {length}")),
            strictest: "strict",
        }),
        ..ChatAgent::of(LaunchTarget::Claude).unwrap()
    }
}

#[test]
fn a_tab_opens_in_the_chat_and_goes_to_the_terminal_and_back() {
    if isolated("a_tab_opens_in_the_chat_and_goes_to_the_terminal_and_back") {
        return;
    }
    let agent = FakeAgent::silent();
    let mut tab = Tab::new(scripted(&agent), PROGRAM, true);
    // Nothing of the agent runs before the user trusted the folder.
    thread::sleep(Duration::from_millis(200));
    tab.pump();
    assert!(agent.opened().is_empty() && tab.started().is_empty());
    assert_eq!(tab.exits, 0, "an empty terminal has not ended");

    let (connection, events) = tab.open();
    wait("the agent", || !agent.opened().is_empty());
    let open = &agent.opened()[0];
    assert_eq!(open.folder, tab.folder);
    assert_eq!(open.program, tab.temp.path().join("agent"));
    let has = |name: &str| open.environment.iter().any(|(key, _)| key == name);
    assert!(has("HOME") && !has("MADE_CLAUDE_SPOOL"));
    agent.say(Event::Activity(Activity::Working));
    assert_eq!(activity(&events), Activity::Working);

    // To the terminal, with what the agent was at.
    connection.close(Duration::from_secs(1));
    assert_eq!(tab.start(Some("keep this private")), Ok(None));
    tab.until_shown("works with --resume c1 --model opus keep this private");
    assert_eq!(tab.started().len(), 1);
    let runtime = tab
        .temp
        .path()
        .join("remote/runtime/sha256-0123456789abcdef");
    let kept = std::fs::read(runtime.join("child-agent.json")).unwrap();
    let kept: ChildLaunch = serde_json::from_slice(&kept).unwrap();
    assert_eq!(
        kept.args,
        ["--resume", "c1", "--model", "opus"],
        "no prompt"
    );
    assert_eq!(tab.start(None), Err(()), "it runs already");

    // And back, over a connection that is lost meanwhile.
    let process = tab.started()[0].split(' ').next().unwrap().to_owned();
    assert!(is_alive(&process));
    assert_eq!(tab.end(), Ok(Some("c1 after 7".to_owned())));
    assert!(!is_alive(&process), "the program has ended");
    tab.pump();
    assert_eq!(tab.exits, 0, "a switch is no end of the terminal");
    tab.lose_connection();
    let question = tab.panel.ask(Question::Change(ChildChange::Start {
        folder: path(&tab.folder),
        conversation: None,
        options: Vec::new(),
        prompt: None,
    }));
    tab.connect_again();
    let answer = question.recv_timeout(LIMIT).unwrap();
    assert!(matches!(answer, Answer::Changed(Ok(None))));
    tab.until_shown("works with");
    let screen = tab.screen.screen_text();
    assert!(!screen.contains("private"), "a fresh screen: {screen}");
    assert_eq!(tab.started().len(), 2);
    assert_eq!(tab.end(), Ok(Some("c1 after 7".to_owned())));
    tab.close();
}

/// CV-20, `Closing`: the agent does not answer, and nothing of it is left.
#[test]
fn closing_the_tab_ends_an_agent_that_does_not_want_to() {
    if isolated("closing_the_tab_ends_an_agent_that_does_not_want_to") {
        return;
    }
    let agent = ChatAgent::of(LaunchTarget::Claude).unwrap();
    let other = FakeAgent::silent();
    let beside = Tab::new(scripted(&other), PROGRAM, true);
    let tab = Tab::new(agent, STUBBORN, true);
    let _chat = tab.open();
    wait("the agent", || !tab.started().is_empty());
    let started = tab.started().join(" ");
    assert!(started.split(' ').all(is_alive));
    let took = tab.close();
    assert!(took < Duration::from_secs(5), "{took:?}");
    let left: Vec<&str> = started.split(' ').filter(|it| is_alive(it)).collect();
    assert!(left.is_empty(), "{left:?} still run");
    // The other tab of the server goes on.
    let _chat = beside.open();
    wait("the other agent", || !other.opened().is_empty());
    beside.close();
}

#[test]
fn the_end_of_the_lease_ends_the_agent() {
    if isolated("the_end_of_the_lease_ends_the_agent") {
        return;
    }
    let agent = ChatAgent::of(LaunchTarget::Claude).unwrap();
    let mut tab = Tab::with(agent, STUBBORN, true, |supervisor| {
        supervisor.with_waits(Duration::from_secs(2), Duration::from_secs(60))
    });
    let _chat = tab.open();
    wait("the agent", || !tab.started().is_empty());
    let started = tab.started().join(" ");
    tab.lose_connection();
    assert!(started.split(' ').all(is_alive), "it goes on without Made");
    tab.runner.join().unwrap().unwrap();
    assert!(!started.split(' ').any(is_alive));
}

/// SSH-20: what works goes on past the lease, and ends once it has finished.
#[test]
fn an_agent_that_works_goes_on_after_made_left_until_it_has_finished() {
    if isolated("an_agent_that_works_goes_on_after_made_left_until_it_has_finished") {
        return;
    }
    let agent = FakeAgent::silent();
    let mut tab = Tab::with(scripted(&agent), PROGRAM, true, |supervisor| {
        supervisor
            .with_waits(Duration::from_secs(1), Duration::from_secs(60))
            .with_left_rest(Duration::from_millis(300))
    });
    let (_connection, events) = tab.open();
    wait("the agent", || !agent.opened().is_empty());
    agent.say(Event::Activity(Activity::Working));
    assert_eq!(activity(&events), Activity::Working);
    assert_eq!(tab.leave(), Operation::Left);
    thread::sleep(Duration::from_millis(1500));
    assert!(agent.is_open() && !tab.runner.is_finished());
    agent.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    tab.runner.join().unwrap().unwrap();
    assert!(!agent.is_open());
}

/// SSH-20: nothing but the agent wakes the server part by then.
#[test]
fn what_the_agent_does_after_made_left_is_known_at_once() {
    if isolated("what_the_agent_does_after_made_left_is_known_at_once") {
        return;
    }
    // Where Grok is on the computer, the supervisor looks every second for it.
    std::env::set_var("PATH", "/usr/bin:/bin");
    let agent = FakeAgent::silent();
    let mut tab = Tab::with(scripted(&agent), PROGRAM, true, |supervisor| {
        supervisor.with_left_rest(Duration::from_millis(300))
    });
    let (_connection, events) = tab.open();
    wait("the agent", || !agent.opened().is_empty());
    agent.say(Event::Activity(Activity::Working));
    assert_eq!(activity(&events), Activity::Working);
    assert_eq!(tab.leave(), Operation::Left);
    // Longer than whatever the leaving itself makes it look for.
    thread::sleep(Duration::from_secs(2));
    let runtime = tab
        .temp
        .path()
        .join("remote/runtime/sha256-0123456789abcdef");
    let standing = || Record::read(&runtime).unwrap().session.standing;
    assert_eq!(standing(), Standing::Works);
    let question = made_chat::RequestKind::Unknown {
        name: "new".into(),
        choices: Vec::new(),
    };
    agent.say(Event::Request(made_chat::Request::new("r", question)));
    wait("the question", || standing() == Standing::Waits);
    agent.say(Event::RequestEnded("r".into()));
    agent.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    wait("the end", || tab.runner.is_finished());
}

/// SSH-20: an agent that cannot open after Made left leaves no session.
#[test]
fn an_agent_that_fails_to_open_after_made_left_ends_the_session() {
    if isolated("an_agent_that_fails_to_open_after_made_left_ends_the_session") {
        return;
    }
    std::env::set_var("PATH", "/usr/bin:/bin");
    let begins = Arc::new(AtomicBool::new(false));
    let began = Arc::clone(&begins);
    let agent = ChatAgent {
        open: Arc::new(move |_, _, _| {
            began.store(true, Ordering::Relaxed);
            // Longer than whatever the leaving itself makes the server look for.
            thread::sleep(Duration::from_secs(3));
            Err(made_chat::Reason::NotStarted.into())
        }),
        ..scripted(&FakeAgent::silent())
    };
    let mut tab = Tab::with(agent, PROGRAM, true, |supervisor| {
        supervisor.with_left_rest(Duration::from_millis(300))
    });
    let _chat = tab.open();
    wait("the opening", || begins.load(Ordering::Relaxed));
    assert_eq!(tab.leave(), Operation::Left);
    wait("the end", || tab.runner.is_finished());
}

/// SSH-20: a question waits for the user as long as a session without Made.
#[test]
fn a_question_after_made_left_waits_for_the_lease() {
    if isolated("a_question_after_made_left_waits_for_the_lease") {
        return;
    }
    let agent = FakeAgent::silent();
    let mut tab = Tab::with(scripted(&agent), PROGRAM, true, |supervisor| {
        supervisor
            .with_waits(Duration::from_secs(2), Duration::from_secs(60))
            .with_left_rest(Duration::from_millis(100))
    });
    let (_connection, events) = tab.open();
    wait("the agent", || !agent.opened().is_empty());
    agent.say(Event::Activity(Activity::Working));
    assert_eq!(activity(&events), Activity::Working);
    assert_eq!(tab.leave(), Operation::Left);
    let asked = Instant::now();
    let question = made_chat::RequestKind::Unknown {
        name: "new".into(),
        choices: Vec::new(),
    };
    agent.say(Event::Request(made_chat::Request::new("r", question)));
    tab.runner.join().unwrap().unwrap();
    assert!(asked.elapsed() >= Duration::from_secs(2));
}

/// SSH-20: nothing is left behind of an agent that rests.
#[test]
fn an_agent_that_rests_ends_when_made_leaves() {
    if isolated("an_agent_that_rests_ends_when_made_leaves") {
        return;
    }
    let agent = FakeAgent::silent();
    let mut tab = Tab::new(scripted(&agent), PROGRAM, true);
    let _chat = tab.open();
    wait("the agent", || !agent.opened().is_empty());
    agent.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    thread::sleep(Duration::from_millis(100));
    assert!(matches!(tab.leave(), Operation::Closed { .. }));
    tab.runner.join().unwrap().unwrap();
    assert!(!agent.is_open());
}

#[test]
fn an_answer_goes_on_while_the_tab_has_no_connection() {
    if isolated("an_answer_goes_on_while_the_tab_has_no_connection") {
        return;
    }
    let agent = FakeAgent::silent();
    let mut tab = Tab::new(scripted(&agent), PROGRAM, true);
    let (_connection, events) = tab.open();
    wait("the agent", || !agent.opened().is_empty());
    agent.say(Event::Activity(Activity::Working));
    assert_eq!(activity(&events), Activity::Working);
    tab.lose_connection();
    let usage = ProviderUsage {
        provider: "Remote provider".into(),
        plan: None,
        windows: Vec::new(),
        balance: None,
        billing: Some(UsageBilling::Api),
        fallback_enabled: None,
        triggered_windows: Vec::new(),
        stale: false,
    };
    agent.say(Event::ProviderUsage(Some(usage.clone())));
    agent.say(Event::Activity(Activity::Idle(Outcome::Completed)));
    tab.connect_again();
    let message = events
        .recv_timeout(LIMIT)
        .expect("the provider usage update");
    assert!(matches!(message, Event::ProviderUsage(Some(received)) if received == usage));
    assert_eq!(activity(&events), Activity::Idle(Outcome::Completed));
    assert_eq!(agent.opened().len(), 1);
    tab.close();
}

/// What makes no sense ends the channel for both sides, and only the channel.
#[test]
fn a_channel_that_ended_for_nonsense_can_begin_again() {
    if isolated("a_channel_that_ended_for_nonsense_can_begin_again") {
        return;
    }
    let agent = FakeAgent::silent();
    let mut tab = Tab::new(scripted(&agent), PROGRAM, true);
    let (_connection, events) = tab.open();
    wait("the agent", || agent.is_open());
    let mut titles = 0;
    let mut hears = |events: &Receiver<Event>| {
        titles += 1;
        let title = format!("title {titles}");
        agent.say(Event::Title(title.as_str().into()));
        let heard = events.recv_timeout(LIMIT).expect("the event");
        assert!(matches!(heard, Event::Title(it) if it.as_str() == title));
    };
    hears(&events);
    for _ in 0..3 {
        // The server finds it, and says so.
        let link = tab.begin_channel();
        let content = serde_json::json!({ "text": 9, "images": [] });
        link.send(&chat_link::ToHost::Action {
            generation: 1,
            number: 1,
            content: serde_json::from_value(content).unwrap(),
        });
        wait("the word of the server", || !tab.panel.is_connected());
        tab.begin_channel();
        hears(&events);

        // The desktop finds it, and says so.
        let link = tab.begin_channel();
        link.end();
        wait("the end", || !tab.panel.is_connected());
        tab.begin_channel();
        hears(&events);
    }
    assert_eq!(agent.opened().len(), 1);
    tab.close();
}
