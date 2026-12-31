//! The chat of a tab on a server over its real parts: the tab, the client, a
//! loopback connection and a supervisor with a real terminal. The agent of the
//! chat is scripted, and the one in the terminal is a shell script. Each test
//! runs in a process with a home of its own.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::{Duration, Instant};

use made_chat::fake::FakeAgent;
use made_chat::{
    Action, Activity, Answer, AnswerText, Capabilities, Choice, Effect, Event, Image, ImageSource,
    Item, ItemKind, ItemState, Lasts, Opened, Outcome, Permission, Prompt, Request, RequestKind,
    Subject,
};
use made_platform::ssh::SshEvent;
use made_platform::PlatformFamily;
use made_remote::chat_agents::{ChatAgent, Recorded};
use made_remote::kept::KeptSession;
use made_remote::protocol::{
    AuthorityId, ErrorCode, Identity, LaunchTarget, Operation, RemotePath, WireEnvelope,
};
use made_remote::sessions::SessionProgram;
use made_remote::supervisor::{capability_bytes, ChildLaunch, Endpoint, Supervisor};

use super::*;
use crate::chat_view::ChatIntent;
use crate::explorer_view::PreviewUiAction;
use crate::isolated_home::isolated;
use crate::remote_session::SshFailureClass;
use crate::ssh_servers::{ServerStorage, StorageError};
use crate::tab_mode::TabModes;
use crate::tui::{ResumeSession, TerminalTarget};
use crate::wake::AppWake;
use crate::workbench::chat::{Content, Reply};
use crate::workbench::{attempt_identity, OpenRetry, Origin, RemoteTab, PRODUCT};

/// Where these tests are, for the process of each.
const HERE: &str = "workbench::remote_chat::tests";

const LIMIT: Duration = Duration::from_secs(30);

/// Whether test `name` ran in a process of its own, or is not for this system:
/// the server of these tests needs a shell and pipes with names.
fn runs_elsewhere(name: &str) -> bool {
    PlatformFamily::current() == PlatformFamily::Windows || isolated(&format!("{HERE}::{name}"))
}

/// Stands in for the companion that starts the program of a terminal: it keeps
/// the plan and what the program is told, and then shows what the test writes
/// into `say`.
const COMPANION: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
echo "$*" >> arguments
{ tr -d '\n' < "$2"; echo; } >> plans
if [ "$3" = --told ]; then tr '\0' ' ' < "$4" | cut -d' ' -f2-; else echo; fi >> told
echo "The agent is here"
while :; do cat say; done
"#;
const WORKS: &str = "\x1b]7501;state=working:app=claude-code\x07";
const RESTS: &str = "\x1b]7501;state=clear:app=claude-code\x07";

struct Socket {
    stream: TcpStream,
    received: Receiver<SshEvent>,
}

impl made_remote::client::ClientStream for Socket {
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

/// A server with one session, and the tab here that has it.
struct Bench {
    tab: Workbench,
    ctx: eframe::egui::Context,
    agent: FakeAgent,
    temp: tempfile::TempDir,
    folder: PathBuf,
    session: Option<Session>,
}

/// A session on the server.
struct Session {
    /// The tab whose it is.
    tab: TabCapability,
    /// The Made that opened it, for which it listens.
    listener: AuthorityId,
    /// Where it listens.
    endpoint: Endpoint,
    runner: thread::JoinHandle<Result<(), ErrorCode>>,
}

fn remote_path(path: &Path) -> RemotePath {
    RemotePath::new(path.to_str().unwrap()).unwrap()
}

/// What the stored conversation on the server names.
fn found_there(open: &made_chat::Open) -> Option<made_chat::Found> {
    let id = open.conversation.as_ref()?.as_str();
    let text = format!("[the page]({}/page.html)", open.folder.display());
    let answer = ItemKind::Answer(AnswerText {
        text: text.into(),
        images: Vec::new(),
    });
    (id == "c1").then(|| made_chat::Found {
        items: [Item::new("i", answer, ItemState::Done)].into(),
        whole: true,
        runs: false,
    })
}

/// An agent like Claude Code on the server, whose chat is `agent`.
fn scripted(agent: &FakeAgent) -> ChatAgent {
    let (opens, watches) = (agent.clone(), agent.clone());
    ChatAgent {
        open: Arc::new(move |open, events, waker| opens.open(open, events, waker)),
        watch: Some(Arc::new(move |open, events, waker| {
            watches.open(open, events, waker)
        })),
        recorded: Some(Recorded {
            length: |_, id| (id != "nothing").then_some(7),
            nothing: |id| id == "nothing",
            since: |_, _, _| Some("plan".to_owned()),
            strictest: "default",
        }),
        look: Some(found_there),
        ..ChatAgent::of(LaunchTarget::Claude).unwrap()
    }
}

fn snapshot() -> crate::ssh_servers::ServerSnapshot {
    struct Memory;
    impl ServerStorage for Memory {
        fn read(&mut self, _: usize) -> Result<Option<Vec<u8>>, StorageError> {
            Ok(None)
        }
        fn replace(&mut self, _: &[u8]) -> Result<(), StorageError> {
            Ok(())
        }
    }
    let mut registry = crate::ssh_servers::ServerRegistry::load(Memory).unwrap();
    let server = registry.add(crate::ssh_servers::ServerMetadata {
        display_name: "workshop".to_owned(),
        host: "example".to_owned(),
        user: None,
        port: None,
        key_file: None,
        initial_directory: None,
    });
    registry.snapshot(server.unwrap()).unwrap()
}

impl Bench {
    /// A tab that opens in `mode`, on session `resume` when there is one.
    fn new(mode: TabMode, resume: Option<&str>) -> Self {
        Self::with(mode, resume, true)
    }

    /// Without `provisioned` the companion on the server may be any other one.
    fn with(mode: TabMode, resume: Option<&str>, provisioned: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let folder = std::fs::canonicalize(temp.path()).unwrap().join("work");
        std::fs::create_dir_all(&folder).unwrap();
        let companion = temp.path().join("companion");
        let mut script = std::fs::File::create(&companion).unwrap();
        made_platform::set_private_executable(&script).unwrap();
        script.write_all(COMPANION.as_bytes()).unwrap();
        drop(script);
        let made = std::process::Command::new("/usr/bin/mkfifo")
            .arg(temp.path().join("say"))
            .status();
        assert!(made.unwrap().success());
        let mut bench = Self {
            tab: Self::tab(&folder, mode, resume, None),
            ctx: Default::default(),
            agent: FakeAgent::silent(),
            temp,
            folder,
            session: None,
        };
        bench.connect_as(provisioned);
        bench
    }

    /// The tab of a Made that knows the server, before it is reached.
    fn tab(
        folder: &Path,
        mode: TabMode,
        resume: Option<&str>,
        kept: Option<KeptSession>,
    ) -> Workbench {
        let snapshot = snapshot();
        let authority = snapshot.server().id();
        let mut remote = RemoteTab::connecting(snapshot, remote_path(folder)).unwrap();
        remote.claude = true;
        if let Some(kept) = kept {
            remote.take_over(kept).unwrap();
        }
        let mut tab = Workbench::start_with(
            PRODUCT,
            None,
            None,
            PathBuf::new(),
            TerminalTarget::RemoteClaude { authority },
            Instant::now(),
            Origin {
                remote: Some(remote),
                wake: AppWake::new(),
                resume: resume.map(|id| ResumeSession {
                    program: SessionProgram::Claude,
                    id: id.to_owned(),
                    attach: None,
                }),
                modes: TabModes::always(TabMode::Terminal).on(Some(authority)),
                mode,
            },
        );
        let modes = tab.modes.shared.clone();
        tab.share_modes(&modes);
        tab
    }

    /// Made ends, without a word when it crashes.
    fn made_ends(&mut self, crashes: bool) {
        if crashes {
            let remote = self.tab.remote.as_mut().unwrap();
            remote.client.take().unwrap().disconnect();
            return;
        }
        let left = self.tab.leave_remote_session().unwrap();
        self.tab.shutdown();
        let report = left.recv_timeout(LIMIT).unwrap();
        assert_eq!(report, crate::remote_session::CloseReport::Confirmed);
    }

    /// Another Made goes on with the session that the server kept.
    fn another_made(&mut self) {
        let root = self.temp.path().join("remote/runtime");
        let limit = Instant::now() + LIMIT;
        // The server answers a Made that attaches just before it writes that
        // down. What it wrote before then leads nowhere.
        let remote = self.tab.remote.as_ref().unwrap();
        let last = remote.attached_once.then_some(remote.client_epoch);
        let kept = loop {
            let kept = made_remote::kept::read_kept(&root).sessions.pop();
            if let Some(kept) = kept.filter(|kept| Some(kept.epoch) >= last) {
                break kept;
            }
            assert!(Instant::now() < limit, "the server kept nothing");
            thread::sleep(Duration::from_millis(5));
        };
        let mode = match kept.chat {
            Some(_) => TabMode::Chat,
            None => TabMode::Terminal,
        };
        let conversation = kept.conversation.clone();
        self.tab = Self::tab(&self.folder, mode, conversation.as_deref(), Some(kept));
        self.connect();
    }

    /// The attempt that is under way reaches the server.
    fn connect(&mut self) {
        self.connect_as(true);
    }

    fn connect_as(&mut self, provisioned: bool) {
        let remote = self.tab.remote.as_mut().unwrap();
        remote.probe = None;
        remote.companion_provisioned = provisioned;
        let (identity, root) = attempt_identity(remote);
        let chat = remote.opens_for_chat(self.tab.modes.mode());
        if self
            .session
            .as_ref()
            .is_none_or(|session| session.tab != identity.tab)
        {
            self.open_session(identity.clone(), chat);
        }
        let session = self.session.as_ref().unwrap();
        let mut stream = TcpStream::connect(session.endpoint.addr).unwrap();
        stream.set_nodelay(true).unwrap();
        stream
            .write_all(&capability_bytes(&identity).unwrap())
            .unwrap();
        stream.write_all(&session.listener.0).unwrap();
        stream.write_all(&identity.epoch.to_be_bytes()).unwrap();
        let mut reads = stream.try_clone().unwrap();
        let (sender, received) = mpsc::channel();
        thread::spawn(move || {
            let mut buffer = [0; 16 * 1024];
            while let Ok(count @ 1..) = reads.read(&mut buffer) {
                let data = SshEvent::Data(buffer[..count].to_vec());
                if sender.send(data).is_err() {
                    break;
                }
            }
        });
        let stream = Socket { stream, received };
        let client = made_remote::client::RemoteClient::new(stream, identity, root).unwrap();
        self.tab.arm_remote_client(client);
    }

    /// What `made-remote connect` does with the first frame of a tab.
    fn open_session(&mut self, identity: Identity, chat: bool) {
        let runtime = self.temp.path().join(format!(
            "remote/runtime/sha256-{:016x}",
            u64::from(self.session.is_some())
        ));
        made_platform::ensure_private_directory(&runtime).unwrap();
        let resumed = self.tab.resume.as_ref();
        let resumed = resumed.map(|session| vec!["--resume".into(), session.id.clone().into()]);
        let first = Operation::Open {
            resume: None,
            directory: remote_path(&self.folder),
            target: LaunchTarget::Claude,
            rows: 24,
            cols: 80,
            chat,
        };
        let program = PathBuf::from("/bin/agent");
        let (tab, listener) = (identity.tab.clone(), identity.authority);
        let supervisor = Supervisor::create(
            &WireEnvelope::new(identity, 1, first),
            runtime.clone(),
            self.temp.path(),
            &self.temp.path().join("companion"),
            ChildLaunch {
                program: program.clone(),
                args: resumed.unwrap_or_default(),
                cwd: self.folder.clone(),
                env: vec![
                    ("HOME".into(), self.temp.path().into()),
                    ("PATH".into(), "/usr/bin:/bin".into()),
                    ("TERM".into(), "xterm-256color".into()),
                ],
            },
            None,
        )
        .expect("a session");
        let home = Some(self.temp.path().to_path_buf());
        let supervisor = supervisor.with_chat(scripted(&self.agent), program, home);
        let runner = thread::spawn(move || supervisor.run());
        let limit = Instant::now() + LIMIT;
        let endpoint = loop {
            let bytes = std::fs::read(runtime.join("endpoint.json")).ok();
            let read = bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok());
            if let Some(endpoint) = read {
                break endpoint;
            }
            assert!(Instant::now() < limit, "the session does not listen");
            thread::sleep(Duration::from_millis(5));
        };
        self.session = Some(Session {
            tab,
            listener,
            endpoint,
            runner,
        });
    }

    /// The connection breaks, and the tab notices.
    fn lose_connection(&mut self) {
        let remote = self.tab.remote.as_ref().unwrap();
        remote.client.as_ref().unwrap().disconnect();
        self.until("the loss", |tab| !tab.chat_reaches_agent());
        // The silent attempt that follows waits for the test.
        self.until("an attempt", |tab| {
            tab.remote.as_ref().unwrap().probe.is_some()
        });
    }

    fn tick(&mut self) {
        self.tab.tick(&self.ctx);
    }

    fn until(&mut self, what: &str, done: impl Fn(&Workbench) -> bool) {
        let limit = Instant::now() + LIMIT;
        loop {
            self.tick();
            if done(&self.tab) {
                return;
            }
            assert!(
                Instant::now() < limit,
                "still waiting for {what}: {:?}, card {:?}, switch {:?}, notice {:?}",
                self.tab.mode(),
                self.tab.tab_card(),
                self.tab.mode_switch(),
                self.tab.notice(),
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn settle(&mut self) {
        let end = Instant::now() + Duration::from_millis(300);
        while Instant::now() < end {
            self.tick();
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The agent says that it opened conversation `id`.
    fn agent_opens(&mut self, times: usize, id: &str) {
        let agent = self.agent.clone();
        self.until("the agent", |_| agent.opened().len() == times);
        self.agent.say(Event::Opened(Opened {
            conversation: Some(id.into()),
            version: Some("1".into()),
            capabilities: Capabilities::default(),
        }));
        self.agent
            .say(Event::Activity(Activity::Idle(Outcome::None)));
        self.until("the conversation", |tab| {
            // Behind the chat the interface tells what is done.
            let open = matches!(activity(tab), Activity::Idle(_) | Activity::Working);
            open && tab.modes.is_settled()
        });
    }

    fn trust(&mut self) {
        self.until("the question", |tab| tab.tab_card().is_some());
        let card = self.tab.tab_card().unwrap();
        assert!(card.lines[0].ends_with(" on workshop"), "{:?}", card.lines);
        self.tab.answer_card(Reply::Trust);
    }

    /// A tab in chat mode whose conversation is open and that is trusted.
    fn chatting() -> Self {
        let mut bench = Self::new(TabMode::Chat, None);
        bench.trust();
        bench.agent_opens(1, "c1");
        bench
    }

    fn send(&mut self, text: &str) {
        self.tab.carry_out(ChatIntent::Send(Prompt {
            text: text.into(),
            ..Prompt::default()
        }));
    }

    fn agent_takes_message(&mut self) {
        let agent = self.agent.clone();
        self.until("the message", |_| !agent.taken().is_empty());
        let Some(Action::Prompt { id, .. }) = agent.taken().pop() else {
            panic!("something else was sent");
        };
        agent.say(Event::PromptAccepted(id));
    }

    /// The messages that reached the agent.
    fn messages(&self) -> Vec<String> {
        let taken = self.agent.taken().into_iter();
        taken
            .filter_map(|action| match action {
                Action::Prompt { prompt, .. } => Some(prompt.text.as_str().to_owned()),
                _ => None,
            })
            .collect()
    }

    fn lines(&self, file: &str) -> Vec<String> {
        let text = std::fs::read_to_string(self.temp.path().join(file)).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    /// The arguments of each start of the program in the terminal, and what
    /// it was told with them.
    fn started(&self) -> Vec<String> {
        // Every user of the server can read the arguments of the companion.
        for line in self.lines("arguments") {
            let words: Vec<_> = line.split(' ').collect();
            let private = matches!(words[..], ["--child", _] | ["--child", _, "--told", _]);
            assert!(private, "{line}");
        }
        let plans = self.lines("plans").into_iter().zip(self.lines("told"));
        plans
            .map(|(plan, told)| {
                let plan: ChildLaunch = serde_json::from_str(&plan).unwrap();
                let arguments: Vec<_> = plan.args.iter().map(|it| it.to_string_lossy()).collect();
                format!("{} {told}", arguments.join(" ")).trim().to_owned()
            })
            .collect()
    }

    /// The program in the terminal writes `text`.
    fn program_says(&self, text: &str) {
        std::fs::write(self.temp.path().join("say"), text).unwrap();
    }

    fn until_shown(&mut self, text: &str) {
        self.until(text, |tab| {
            let terminal = tab.terminal.as_ref();
            terminal.is_some_and(|terminal| terminal.screen_text().contains(text))
        });
    }

    /// Close the tab as the window does.
    fn close(mut self) -> Duration {
        let since = Instant::now();
        let closing = self.tab.take_remote_close();
        self.tab.shutdown();
        if let Some(closing) = closing {
            let _ = closing.recv_timeout(LIMIT);
        }
        if let Some(session) = self.session.take() {
            session.runner.join().unwrap().unwrap();
        }
        since.elapsed()
    }
}

fn activity(tab: &Workbench) -> Activity {
    let conversation = tab.conversation();
    conversation.map_or(Activity::Connecting, |it| it.activity().clone())
}

fn answer(id: &str) -> Event {
    let kind = ItemKind::Answer(AnswerText::default());
    Event::Item(Item::new(id, kind, ItemState::Running))
}

fn append(id: &str, text: &str) -> Event {
    Event::Append {
        id: id.into(),
        text: text.into(),
    }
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

/// CV-20, `Conversation on a server` and `Trust per server`.
#[test]
fn a_tab_on_a_server_opens_in_the_chat_once_its_folder_is_trusted() {
    if runs_elsewhere("a_tab_on_a_server_opens_in_the_chat_once_its_folder_is_trusted") {
        return;
    }
    let mut bench = Bench::new(TabMode::Chat, None);
    bench.until("the question", |tab| tab.tab_card().is_some());
    bench.settle();
    assert!(bench.agent.opened().is_empty() && bench.started().is_empty());
    bench.trust();
    bench.agent_opens(1, "c1");
    assert_eq!(bench.agent.opened()[0].folder, bench.folder);
    bench.send("Build it");
    let agent = bench.agent.clone();
    bench.until("the message", |_| !agent.taken().is_empty());
    assert_eq!(bench.messages(), ["Build it"]);
    bench.agent.say(Event::Activity(Activity::Working));
    bench.agent.say(permission());
    bench.until("the request", |tab| {
        !tab.conversation().unwrap().requests().is_empty()
    });
    let ticket = bench.tab.conversation().unwrap().requests()[0].ticket();
    bench.tab.carry_out(ChatIntent::Answer {
        ticket,
        answer: Answer::Choice {
            choice: "yes".into(),
            reason: None,
        },
    });
    bench.until("the answer", |_| agent.taken().len() == 2);
    assert!(bench.started().is_empty(), "no terminal for a chat");
    assert_eq!(bench.tab.content(), Content::Chat { live: true });
    bench.close();
}

/// A message that waits for the user's trust is no work to go on with.
#[test]
fn a_chat_that_is_not_trusted_yet_is_not_at_work() {
    if runs_elsewhere("a_chat_that_is_not_trusted_yet_is_not_at_work") {
        return;
    }
    let mut bench = Bench::new(TabMode::Chat, None);
    bench.send("Build it");
    assert!(bench.tab.works(), "it goes out once the chat is open");
    bench.until("the question", |tab| tab.tab_card().is_some());
    assert!(!bench.tab.works());
    bench.trust();
    assert!(bench.tab.works());
    bench.agent_opens(1, "c1");
    bench.agent_takes_message();
    bench.close();
}

/// CV-20, `Switch on a server`: the work of the chat goes to the terminal.
#[test]
fn a_switch_takes_the_conversation_to_the_terminal_and_back() {
    if runs_elsewhere("a_switch_takes_the_conversation_to_the_terminal_and_back") {
        return;
    }
    let mut bench = Bench::chatting();
    bench.send("Build it");
    bench.agent_takes_message();
    bench.agent.say(Event::Activity(Activity::Working));
    bench.until("the work", |tab| {
        activity(tab) == Activity::Working && tab.resume.is_some()
    });
    bench.tab.request_switch();
    bench.until("the terminal", |tab| tab.content() == Content::Terminal);
    assert_eq!(bench.tab.mode(), TabMode::Terminal);
    let started = bench.started();
    assert_eq!(started.len(), 1);
    let told = "--resume c1 Continue where you left off.";
    assert!(started[0].starts_with(told), "{started:?}");
    bench.until_shown("The agent is here");
    assert!(bench.tab.tab_card().is_none());

    // And back, without a question.
    bench.until("the switch", |tab| {
        tab.mode_switch().is_some_and(|switch| switch.enabled)
    });
    bench.tab.request_switch();
    bench.agent_opens(2, "c1");
    let opened = &bench.agent.opened()[1];
    assert_eq!(opened.conversation.as_ref().unwrap().as_str(), "c1");
    assert!(opened
        .options
        .contains(&(OptionKind::Permission, "plan".into())));
    assert!(bench.tab.terminal.is_none() && bench.tab.modes.still.is_none());
    assert_eq!(bench.started().len(), 1);
    bench.close();
}

/// CV-20, `Switch on a server`: the work of the terminal goes on behind the
/// chat, which has the conversation when it is done.
#[test]
fn the_terminal_works_on_behind_the_chat() {
    if runs_elsewhere("the_terminal_works_on_behind_the_chat") {
        return;
    }
    let mut bench = Bench::new(TabMode::Terminal, Some("c1"));
    bench.until_shown("The agent is here");
    assert_eq!(bench.started(), ["--resume c1"]);
    bench.program_says(WORKS);
    bench.until("the work", |tab| tab.agent_works());
    bench.until("the switch", |tab| {
        tab.mode_switch().is_some_and(|switch| switch.enabled)
    });
    bench.tab.request_switch();
    // Trust is asked of this server, whatever is trusted here.
    bench.trust();
    bench.agent_opens(1, "c1");
    assert!(bench.tab.modes.is_behind());
    assert!(bench.tab.terminal.as_ref().unwrap().is_running());
    bench.send("And then test it");

    // A lost connection is no end of its work.
    bench.lose_connection();
    bench.settle();
    bench.connect();
    bench.until("the connection", Workbench::chat_reaches_agent);
    bench.program_says(WORKS);
    bench.settle();
    assert!(bench.tab.modes.is_behind());

    bench.program_says(RESTS);
    bench.agent_opens(2, "c1");
    assert!(!bench.tab.modes.is_behind() && bench.tab.terminal.is_none());
    let agent = bench.agent.clone();
    bench.until("the message", |_| !agent.taken().is_empty());
    assert_eq!(bench.messages(), ["And then test it"]);
    assert_eq!(bench.started().len(), 1);
    bench.close();
}

/// CV-20, `Connection lost during an answer` and `Permission asked while
/// disconnected`.
#[test]
fn a_lost_connection_leaves_the_conversation_and_its_agent() {
    if runs_elsewhere("a_lost_connection_leaves_the_conversation_and_its_agent") {
        return;
    }
    let mut bench = Bench::chatting();
    bench.agent.say(Event::Activity(Activity::Working));
    bench.agent.say(answer("a"));
    bench.agent.say(append("a", "one "));
    let text = |tab: &Workbench| {
        let items = tab.conversation().unwrap().items(None);
        let texts = items.iter().filter_map(|item| match &item.kind {
            ItemKind::Answer(answer) => Some(answer.text.as_str().to_owned()),
            _ => None,
        });
        texts.collect::<Vec<_>>()
    };
    bench.until("the answer", |tab| text(tab) == ["one "]);
    bench.lose_connection();
    assert!(bench.tab.chat_away().unwrap().contains("workshop"));
    assert_eq!(text(&bench.tab), ["one "]);
    assert_eq!(bench.tab.content(), Content::Chat { live: true });
    let switch = bench.tab.mode_switch().unwrap();
    assert!(!switch.enabled && switch.hint.unwrap().contains("not connected"));
    // What needs the agent is refused, and what the user writes waits.
    bench.tab.carry_out(ChatIntent::Stop);
    bench.send("Then test it");
    bench.agent.say(append("a", "two"));
    bench.agent.say(permission());
    bench.settle();
    assert!(bench.agent.taken().is_empty());

    bench.connect();
    bench.until("the rest", |tab| {
        text(tab) == ["one two"] && !tab.conversation().unwrap().requests().is_empty()
    });
    assert_eq!(bench.tab.chat_away(), None);
    assert!(bench.agent.taken().is_empty(), "a refused stop stays one");
    let ticket = bench.tab.conversation().unwrap().requests()[0].ticket();
    bench.tab.carry_out(ChatIntent::Answer {
        ticket,
        answer: Answer::Choice {
            choice: "yes".into(),
            reason: None,
        },
    });
    let agent = bench.agent.clone();
    bench.until("the answer of the user", |_| agent.taken().len() == 1);
    bench
        .agent
        .say(Event::Activity(Activity::Idle(Outcome::Completed)));
    bench.until("the message", |_| agent.taken().len() == 2);
    bench.settle();
    assert_eq!(bench.messages(), ["Then test it"]);
    assert_eq!(bench.agent.opened().len(), 1);
    bench.close();
}

/// CV-10: also an image that was pasted, or that the agent sent as data.
#[test]
fn an_image_without_a_file_opens_large_from_its_bytes() {
    if runs_elsewhere("an_image_without_a_file_opens_large_from_its_bytes") {
        return;
    }
    let mut bench = Bench::chatting();
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(4, 4)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let image = |bytes: Vec<u8>| Image {
        source: ImageSource::Data {
            media_type: "image/png".into(),
            bytes: bytes.into(),
        },
        name: Some("shot.png".into()),
    };
    bench
        .tab
        .carry_out(ChatIntent::OpenImage(image(b"nonsense".to_vec())));
    assert!(bench.tab.notice().unwrap().contains("cannot be read"));
    assert!(!bench.tab.remote_has_preview());

    bench
        .tab
        .carry_out(ChatIntent::OpenImage(image(png.into_inner())));
    assert_eq!(bench.tab.left_surface, LeftSurface::Preview);
    let draw = |bench: &mut Bench| {
        let ctx = bench.ctx.clone();
        let layout = crate::theme::Layout::for_window(900.0, 600.0);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let action = bench.tab.remote_preview_ui(ui, &layout);
            assert_eq!(action, PreviewUiAction::None, "it stays open");
        });
        output.textures_delta.clear();
    };
    let limit = Instant::now() + LIMIT;
    loop {
        draw(&mut bench);
        let (_, media) = bench.tab.remote_file.as_mut().unwrap().parts();
        let media = media.expect("a picture");
        assert!(media.failure().is_none() && Instant::now() < limit);
        if !media.is_loading() {
            break;
        }
        bench.tick();
    }
    let summary = bench.tab.file_tab_member().unwrap();
    assert_eq!((summary.label.as_str(), summary.dirty), ("shot.png", false));
    // It needs nothing of the server.
    bench.lose_connection();
    draw(&mut bench);
    bench.connect();
    bench.until("the connection", Workbench::chat_reaches_agent);
    draw(&mut bench);
    assert_eq!(std::fs::read_dir(&bench.folder).unwrap().count(), 0);
    bench.tab.request_close_file_view();
    assert!(!bench.tab.remote_has_preview());
    bench.close();
}

/// CV-17: also the artifacts of a server are gone through one by one.
#[test]
fn the_artifacts_of_a_server_are_gone_through() {
    use eframe::egui;
    if runs_elsewhere("the_artifacts_of_a_server_are_gone_through") {
        return;
    }
    let mut bench = Bench::chatting();
    bench.until("the folder", |tab| {
        let workspace = &tab.remote.as_ref().unwrap().workspace;
        workspace.connection() == crate::remote_workspace::ConnectionState::Connected
    });
    let folder = std::fs::canonicalize(&bench.folder).unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(4, 4)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let mut tool = made_chat::Tool::new(made_chat::ToolUse::Other("draw".into()));
    let file = |name: &str| Image {
        source: ImageSource::File(folder.join(name).into()),
        name: None,
    };
    std::fs::write(folder.join("a.png"), &png).unwrap();
    std::fs::write(folder.join("c.png"), &png).unwrap();
    let pasted = Image {
        source: ImageSource::Data {
            media_type: "image/png".into(),
            bytes: png.into(),
        },
        name: Some("b".into()),
    };
    tool.images = vec![file("a.png"), pasted, file("c.png")];
    bench.agent.say(Event::Item(made_chat::Item::new(
        "shots",
        made_chat::ItemKind::Tool(Box::new(tool)),
        made_chat::ItemState::Done,
    )));
    bench.settle();
    bench.tab.carry_out(ChatIntent::OpenFile {
        path: folder.join("a.png"),
        line: None,
    });
    let draw = |bench: &mut Bench, events| {
        let size = egui::vec2(1000.0, 600.0);
        let frame = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let mut updates = crate::updates::UpdatePanel::default();
        let ctx = bench.ctx.clone();
        let mut output = ctx.run_ui(frame, |ui| {
            bench.tab.ui(ui, &mut false, &mut updates, false);
        });
        output.textures_delta.clear();
    };
    let shown = |bench: &mut Bench, name: &str| {
        let started = Instant::now();
        loop {
            bench.tick();
            draw(bench, Vec::new());
            let file = bench.tab.remote_file.as_ref();
            let is_shown = file.is_some_and(|file| file.display_path().ends_with(name));
            let bar = egui::Id::unique(("made-artifact-bar", bench.tab.pane_id()));
            if is_shown && bench.ctx.read_response(bar).is_some() {
                return;
            }
            assert!(started.elapsed() < LIMIT, "{name}");
            thread::sleep(Duration::from_millis(5));
        }
    };
    let press = |bench: &mut Bench, key| {
        let event = egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        draw(bench, vec![event]);
    };
    shown(&mut bench, "a.png");
    press(&mut bench, egui::Key::ArrowRight);
    shown(&mut bench, "b");
    press(&mut bench, egui::Key::ArrowRight);
    shown(&mut bench, "c.png");
    press(&mut bench, egui::Key::ArrowLeft);
    shown(&mut bench, "b");
    press(&mut bench, egui::Key::ArrowRight);
    shown(&mut bench, "c.png");

    // The server is asked for a page first. One that is gone is passed over.
    let temp = tempfile::tempdir().unwrap();
    let places = crate::browser::Places {
        tools: Some(crate::browser::BrowserTools {
            cli: temp.path().join("agent-browser"),
        }),
        run: temp.path().join("run"),
        former_run: temp.path().join("former"),
        notes: temp.path().join("notes"),
        home: temp.path().join("home"),
    };
    let pool = crate::browser::Pool::new(places, bench.tab.wake.clone());
    bench.tab.browser_mut().join_pool(pool);
    std::fs::write(folder.join("report.html"), "<p>").unwrap();
    let mut tool = made_chat::Tool::new(made_chat::ToolUse::Edit(Vec::new()));
    let made = |name: &str| made_chat::FileChange {
        path: folder.join(name).into(),
        kind: made_chat::FileChangeKind::Added,
        diff: made_chat::Diff::Unknown,
    };
    tool.changes = vec![made("gone.html"), made("report.html")];
    bench.agent.say(Event::Item(made_chat::Item::new(
        "pages",
        made_chat::ItemKind::Tool(Box::new(tool)),
        made_chat::ItemState::Done,
    )));
    bench.settle();
    draw(&mut bench, Vec::new());
    draw(&mut bench, Vec::new());
    press(&mut bench, egui::Key::ArrowRight);
    bench.until("the word about the page", |tab| {
        let notice = tab.notice();
        notice.is_some_and(|notice| notice.starts_with("gone.html: "))
    });
    shown(&mut bench, "c.png");
    press(&mut bench, egui::Key::ArrowRight);
    bench.until("the page", |tab| {
        tab.browser().layout() == crate::browser::BrowserLayout::Split
    });
    assert_eq!(bench.tab.left_surface, LeftSurface::Terminal);
    bench.close();
}

/// The connection of the tab goes on, and so does the chat.
#[test]
fn a_chat_whose_channel_ended_begins_another_one() {
    if runs_elsewhere("a_chat_whose_channel_ended_begins_another_one") {
        return;
    }
    let mut bench = Bench::chatting();
    let end_channel = |bench: &Bench| {
        let remote = bench.tab.remote.as_ref().unwrap();
        // Another one takes its place, which nobody has.
        remote.client.as_ref().unwrap().chat_link().unwrap();
    };
    for turn in 1..4 {
        end_channel(&bench);
        bench.until("the loss", |tab| {
            !tab.chat_reaches_agent() || tab.remote.as_ref().unwrap().chat.channels > turn
        });
        bench.until("another channel", Workbench::chat_reaches_agent);
        assert_eq!(bench.tab.chat_away(), None);
        bench.agent.say(answer(&format!("a{turn}")));
        bench.until("the answer", |tab| {
            tab.conversation().unwrap().items(None).len() == usize::from(turn)
        });
    }
    // Not for ever, and the user learns it.
    end_channel(&bench);
    bench.until("the word about it", |tab| {
        let away = tab.chat_away();
        away.is_some_and(|away| away.contains("chat to workshop failed"))
    });
    bench.settle();
    assert!(!bench.tab.chat_reaches_agent());
    assert!(!bench.tab.mode_switch().unwrap().enabled);
    let card = bench.tab.tab_card().expect("a way back");
    assert_eq!(
        card.actions,
        [(super::super::Reply::Reconnect, "Reconnect")]
    );
    bench.tab.answer_card(super::super::Reply::Reconnect);
    bench.until("the channel", Workbench::chat_reaches_agent);
    assert_eq!(bench.tab.chat_away(), None);
    bench.close();
}

/// CV-20: the agent goes on, also when the conversation has to be read again.
#[test]
fn a_conversation_with_a_gap_is_read_again_when_its_agent_rests() {
    if runs_elsewhere("a_conversation_with_a_gap_is_read_again_when_its_agent_rests") {
        return;
    }
    let mut bench = Bench::chatting();
    bench.agent.say(Event::Activity(Activity::Working));
    bench.until("the work", |tab| activity(tab) == Activity::Working);
    bench.lose_connection();
    for index in 0..4 {
        let kind = ItemKind::Answer(AnswerText {
            text: "x".repeat(15 << 20).into(),
            images: Vec::new(),
        });
        let item = Item::new(format!("long{index}"), kind, ItemState::Done);
        bench.agent.say(Event::Item(item));
    }
    bench.settle();
    bench.connect();
    bench.until("the word about it", |tab| {
        let mut items = tab.conversation().unwrap().items(None).iter();
        items.any(|item| matches!(item.kind, ItemKind::Notice(_)))
    });
    bench.settle();
    assert_eq!(activity(&bench.tab), Activity::Working);
    assert_eq!(bench.agent.opened().len(), 1);
    bench
        .agent
        .say(Event::Activity(Activity::Idle(Outcome::Completed)));
    bench.agent_opens(2, "c1");
    bench.settle();
    assert_eq!(bench.agent.opened().len(), 2, "once is enough");
    bench.close();
}

/// CV-20: the session on the server is gone.
#[test]
fn a_chat_whose_session_is_gone_opens_again_in_another_one() {
    if runs_elsewhere("a_chat_whose_session_is_gone_opens_again_in_another_one") {
        return;
    }
    let mut bench = Bench::chatting();
    bench.send("Build it");
    bench.agent_takes_message();
    bench.until("the conversation", |tab| tab.resume.is_some());
    bench.lose_connection();
    let error = crate::ssh_servers::AttemptError {
        class: SshFailureClass::SessionUnavailable,
        detail: "The remote session is gone.".to_owned(),
        fingerprint: None,
    };
    bench.tab.apply_attempt_error(error, OpenRetry::Companion);
    bench.settle();
    let Activity::Ended(error) = activity(&bench.tab) else {
        panic!("the chat does not say that it ended");
    };
    assert!(error.detail().unwrap().contains("workshop"));
    assert_eq!(bench.tab.chat_away(), None);

    bench.tab.carry_out(ChatIntent::Reopen);
    bench.until("another attempt", |tab| {
        tab.remote.as_ref().unwrap().probe.is_some()
    });
    bench.connect();
    bench.agent_opens(2, "c1");
    let opened = &bench.agent.opened()[1];
    assert_eq!(opened.conversation.as_ref().unwrap().as_str(), "c1");
    assert!(bench.started().is_empty());
    bench.close();
}

fn answers(tab: &Workbench) -> Vec<String> {
    let items = tab.conversation().unwrap().items(None).iter();
    items
        .filter_map(|item| match &item.kind {
            ItemKind::Answer(answer) => Some(answer.text.as_str().to_owned()),
            _ => None,
        })
        .collect()
}

/// SSH-20, `Quit while the agent works` and `Take a session over`.
#[test]
fn a_chat_that_works_goes_on_without_made_and_another_one_takes_it_over() {
    if runs_elsewhere("a_chat_that_works_goes_on_without_made_and_another_one_takes_it_over") {
        return;
    }
    let mut bench = Bench::chatting();
    bench.send("Build it");
    bench.agent_takes_message();
    bench.agent.say(Event::Activity(Activity::Working));
    bench.agent.say(answer("a"));
    bench.agent.say(append("a", "Half "));
    bench.until("the answer", |tab| answers(tab) == ["Half "]);
    bench.made_ends(false);
    bench.agent.say(append("a", "and the rest"));
    bench.agent.say(permission());

    bench.another_made();
    bench.until("the conversation", |tab| {
        !tab.conversation().unwrap().requests().is_empty()
    });
    assert_eq!(answers(&bench.tab), ["Half and the rest"]);
    assert_eq!(bench.tab.tab_card(), None, "nothing is asked again");
    assert!(bench.tab.has_session(SessionProgram::Claude, "c1"));
    assert_eq!(bench.agent.opened().len(), 1, "it is the same agent");
    let ticket = bench.tab.conversation().unwrap().requests()[0].ticket();
    bench.tab.carry_out(ChatIntent::Answer {
        ticket,
        answer: Answer::Choice {
            choice: "yes".into(),
            reason: None,
        },
    });
    let agent = bench.agent.clone();
    bench.until("the answer", |_| agent.taken().len() == 2);
    // It is this tab's now, also after a lost connection.
    bench.lose_connection();
    bench.connect();
    bench.until("the connection", |tab| tab.chat_reaches_agent());
    assert_eq!(bench.agent.opened().len(), 1);
    bench.close();
}

/// SSH-20, `Quit at rest`: closing waits for the session to end.
#[test]
fn a_chat_at_rest_ends_with_made() {
    if runs_elsewhere("a_chat_at_rest_ends_with_made") {
        return;
    }
    let mut bench = Bench::chatting();
    bench.made_ends(false);
    let session = bench.session.take().unwrap();
    session.runner.join().unwrap().unwrap();
}

/// SSH-20, `Made crashes`: the terminal comes back with its screen.
#[test]
fn a_terminal_is_there_for_another_made_after_a_crash() {
    if runs_elsewhere("a_terminal_is_there_for_another_made_after_a_crash") {
        return;
    }
    let mut bench = Bench::new(TabMode::Terminal, Some("c1"));
    bench.until_shown("The agent is here");
    bench.made_ends(true);
    bench.program_says("and goes on");
    bench.another_made();
    bench.until_shown("and goes on");
    bench.until_shown("The agent is here");
    assert_eq!(bench.started().len(), 1, "it is the same program");
    bench.close();
}

/// A tab that closes before it reached the session leaves it as it was.
#[test]
fn a_session_that_is_only_being_taken_over_does_not_end_with_the_tab() {
    if runs_elsewhere("a_session_that_is_only_being_taken_over_does_not_end_with_the_tab") {
        return;
    }
    let mut bench = Bench::new(TabMode::Terminal, Some("c1"));
    bench.until_shown("The agent is here");
    bench.made_ends(true);
    bench.another_made();
    assert!(bench.tab.take_remote_close().is_none());
    bench.tab.shutdown();
    bench.another_made();
    bench.until_shown("The agent is here");
    assert_eq!(bench.started().len(), 1);
    bench.close();
}

/// The same while the conversation is still on its way, whatever the agent does.
#[test]
fn a_chat_that_closes_before_it_is_shown_leaves_the_agent_as_it_was() {
    if runs_elsewhere("a_chat_that_closes_before_it_is_shown_leaves_the_agent_as_it_was") {
        return;
    }
    for works in [true, false] {
        let mut bench = Bench::chatting();
        bench.agent.say(Event::Activity(Activity::Working));
        bench.agent.say(answer("a"));
        let long = "x".repeat(8 << 20);
        bench.agent.say(append("a", &long));
        if !works {
            let rests = Activity::Idle(Outcome::Completed);
            bench.agent.say(Event::Activity(rests));
        }
        bench.until("the answer", |tab| {
            answers(tab).iter().any(|text| text.len() == long.len())
                && (activity(tab) == Activity::Working) == works
        });
        bench.made_ends(!works);
        bench.another_made();
        bench.until("the attachment", |tab| {
            let remote = tab.remote.as_ref().unwrap();
            remote.attached_once && !remote.holding_input
        });
        assert_eq!(activity(&bench.tab), Activity::Connecting);
        assert!(bench.tab.take_remote_close().is_none());
        bench.tab.shutdown();
        assert!(bench.agent.is_open());

        bench.another_made();
        bench.until("the conversation", |tab| {
            (activity(tab) == Activity::Working) == works && !answers(tab).is_empty()
        });
        assert_eq!(bench.agent.opened().len(), 1);
        bench.close();
    }
}

/// CV-20, `Older companion`.
#[test]
fn a_companion_without_a_chat_leaves_the_terminal() {
    if runs_elsewhere("a_companion_without_a_chat_leaves_the_terminal") {
        return;
    }
    let mut bench = Bench::with(TabMode::Chat, Some("c1"), false);
    bench.until_shown("The agent is here");
    assert_eq!(bench.tab.mode(), TabMode::Terminal);
    bench.until("its abilities", |tab| {
        tab.remote.as_ref().unwrap().chat.able.is_some()
    });
    bench.tab.remote.as_mut().unwrap().chat.able = Some(false);
    let switch = bench.tab.mode_switch().unwrap();
    let hint = switch.hint.unwrap();
    assert!(!switch.enabled && hint.contains("workshop") && hint.contains("no chat"));
    bench.tab.request_switch();
    bench.settle();
    assert_eq!(bench.tab.content(), Content::Terminal);
    assert_eq!(bench.tab.modes.shared.next(), Some(TabMode::Terminal));
    bench.close();
}

/// Shell tabs have no switch.
#[test]
fn a_shell_on_a_server_has_no_switch() {
    if runs_elsewhere("a_shell_on_a_server_has_no_switch") {
        return;
    }
    let mut bench = Bench::new(TabMode::Terminal, None);
    let authority = bench.tab.remote_authority().unwrap();
    assert!(bench.tab.mode_switch().is_some());
    bench.tab.terminal_target = TerminalTarget::RemoteShell { authority };
    assert_eq!(bench.tab.mode_switch(), None);
    bench.close();
}

/// CV-20, `Conversation on a server`: the files are the server's, and are read
/// only below the folder that Made shows there.
#[test]
fn the_files_of_the_chat_are_those_of_the_server() {
    if runs_elsewhere("the_files_of_the_chat_are_those_of_the_server") {
        return;
    }
    let mut bench = Bench::chatting();
    let notes = bench.folder.join("notes.md");
    std::fs::write(&notes, "# One\n\nthree\n").unwrap();
    let long: Vec<u8> = (0..chat_link::PIECE + 5).map(|at| at as u8).collect();
    std::fs::write(bench.folder.join("long.png"), &long).unwrap();
    let outside = bench.temp.path().join("told");
    std::fs::write(&outside, "secret").unwrap();
    bench.until("the folder", |tab| {
        let workspace = &tab.remote.as_ref().unwrap().workspace;
        workspace.connection() == crate::remote_workspace::ConnectionState::Connected
    });

    // What the view asks for, on a thread of its own.
    let files = bench.tab.server_files().unwrap();
    let folder = bench.folder.clone();
    let paths = [
        notes.clone(),
        folder.join("nothing"),
        std::fs::canonicalize(&outside).unwrap(),
        folder.join("../told"),
    ];
    let asks = thread::spawn(move || {
        let looks = files.look(&paths).unwrap();
        let read = files.read(&folder.join("long.png"));
        (looks, read, files.read(&paths[2]))
    });
    bench.until("the files", |_| asks.is_finished());
    let (looks, read, refused) = asks.join().unwrap();
    assert!(matches!(looks[0], FileLook::Here(13, Some(_))));
    assert_eq!(
        looks[1..],
        [FileLook::Gone, FileLook::Refused, FileLook::Refused]
    );
    assert!(read.is_some_and(|read| read == long));
    assert_eq!(refused, None);

    let open = |path: &str, line| ChatIntent::OpenFile {
        path: path.into(),
        line,
    };
    bench.tab.carry_out(open("notes.md", Some(3)));
    bench.until("the file", |tab| {
        let file = tab.remote_file.as_ref();
        file.is_some_and(|file| file.is_editing())
    });
    let file = bench.tab.remote_file.as_ref().unwrap();
    assert_eq!(file.path(), &remote_path(&notes));
    assert_eq!(file.doc_mode(), Some(DocMode::Source));
    assert_eq!(bench.tab.left_surface, LeftSurface::Preview);
    bench.tab.carry_out(open("../told", None));
    assert!(
        bench.tab.outside_prompt_view().is_some(),
        "an outside folder asks before reading"
    );
    bench.tab.answer_outside_prompt(false);
    let file = bench.tab.remote_file.as_ref().unwrap();
    assert_eq!(file.path(), &remote_path(&notes));
    bench.tab.carry_out(open("../told", None));
    assert!(bench.tab.notice().unwrap().contains("declined"));

    // Allowing a folder asks once, opens read-only and remembers subfolders.
    let allowed_temp = tempfile::tempdir().unwrap();
    let allowed = std::fs::canonicalize(allowed_temp.path()).unwrap();
    std::fs::create_dir_all(allowed.join("nested")).unwrap();
    let guide = allowed.join("guide.md");
    let second = allowed.join("nested/second.md");
    std::fs::write(&guide, "# Guide\n\nbody\n").unwrap();
    std::fs::write(&second, "second\n").unwrap();
    bench.tab.carry_out(open(guide.to_str().unwrap(), None));
    let prompt = bench
        .tab
        .outside_prompt_view()
        .expect("asks about the server folder");
    assert_eq!(prompt.server.as_deref(), Some("workshop"));
    bench.tab.answer_outside_prompt(true);
    bench.until("the allowed file", |tab| {
        tab.remote_file.as_ref().is_some_and(|file| {
            file.path() == &remote_path(&guide) && !file.is_editing() && file.read_only_text()
        })
    });
    // A link of the document to a folder without an answer asks too.
    let link = |tab: &mut Workbench, target: &str| {
        let target = made_remote::protocol::LinkBytes::new(target.as_bytes()).unwrap();
        let outside = made_remote::protocol::LinkAnswer::OutsideRoot;
        tab.apply_remote_link(&remote_path(&guide), &target, outside, None);
    };
    link(&mut bench.tab, "../elsewhere/linked.md");
    let prompt = bench.tab.outside_prompt_view().expect("asks about a link");
    assert!(prompt.path.ends_with("/elsewhere/linked.md"));
    bench.tab.answer_outside_prompt(false);
    link(&mut bench.tab, "nested/escapes.md");
    assert!(bench.tab.outside_prompt_view().is_none());
    assert!(bench
        .tab
        .notice()
        .unwrap()
        .contains("outside the workspace"));
    bench.tab.carry_out(open(second.to_str().unwrap(), None));
    assert!(bench.tab.outside_prompt_view().is_none());
    bench.until("the subfolder file", |tab| {
        tab.remote_file.as_ref().is_some_and(|file| {
            file.path() == &remote_path(&second) && !file.is_editing() && file.read_only_text()
        })
    });

    // The conversation's own files can read the allowed folder too.
    let files = bench.tab.server_files().unwrap();
    let allowed_file = guide.clone();
    let asked = thread::spawn(move || {
        let look = files.look(std::slice::from_ref(&allowed_file)).unwrap();
        let read = files.read(&allowed_file);
        (look, read)
    });
    bench.until("the allowed files", |_| asked.is_finished());
    let (look, read) = asked.join().unwrap();
    assert!(matches!(look[0], FileLook::Here(14, _)));
    assert_eq!(read.as_deref(), Some(b"# Guide\n\nbody\n".as_slice()));

    // The files after an `@`.
    bench
        .tab
        .carry_out(ChatIntent::FindFiles("notes".to_owned()));
    bench.until("the search", |tab| {
        let chat = tab.modes.chat.as_ref().unwrap();
        chat.found_files() == ("notes", &[PathBuf::from("notes.md")][..])
    });

    // A file of this computer is no file of the agent's.
    bench
        .tab
        .carry_out(ChatIntent::AttachFiles(vec![notes.clone()]));
    assert!(bench.tab.notice().unwrap().contains("workshop"));

    // A page is looked for in the folder of the agent.
    for (page, why) in [
        ("notes.md", "The browser does not show files of this kind"),
        ("nothing.html", "The page is missing or cannot be read"),
        ("../told", "The page is outside the agent's folder"),
    ] {
        bench.tab.carry_out(ChatIntent::OpenPage(page.into()));
        bench.until("the page", |tab| {
            let chat = tab.modes.chat.as_ref().unwrap();
            chat.page_failure(Path::new(page)) == Some(why)
        });
    }
    bench.close();
}

/// Folders with answers of their own beside each other and below each other, by
/// name, by a link and for the images of the chat.
#[test]
fn links_and_images_of_the_server_follow_the_answers_of_the_user() {
    if runs_elsewhere("links_and_images_of_the_server_follow_the_answers_of_the_user") {
        return;
    }
    let mut bench = Bench::chatting();
    bench.until("the folder", |tab| {
        let workspace = &tab.remote.as_ref().unwrap().workspace;
        workspace.connection() == crate::remote_workspace::ConnectionState::Connected
            && workspace.outside_read()
    });
    let temp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(temp.path()).unwrap();
    std::fs::create_dir_all(base.join("n/private")).unwrap();
    std::fs::create_dir_all(base.join("m")).unwrap();
    std::fs::write(base.join("secret.md"), "secret\n").unwrap();
    let mut link = std::process::Command::new("ln");
    link.arg("-s")
        .args([base.join("secret.md"), base.join("n/escape.md")]);
    assert!(link.status().unwrap().success());
    let [guide, private, other] = ["n/guide.md", "n/private/c.png", "m/other.md"].map(|name| {
        let file = base.join(name);
        std::fs::write(&file, "# Text\n").unwrap();
        file
    });
    let open = |bench: &mut Bench, path: &Path| {
        bench.tab.carry_out(ChatIntent::OpenFile {
            path: path.to_path_buf(),
            line: None,
        });
    };
    let shows = |bench: &mut Bench, path: &Path| {
        let path = remote_path(path);
        bench.until("the file", |tab| {
            let file = tab.remote_file.as_ref();
            file.is_some_and(|file| file.path() == &path && file.read_only_text())
        });
    };
    let follow = |bench: &mut Bench, raw: &str| {
        bench.tab.pending_notice = None;
        let link = crate::rendered_view::LinkActivation::Notice(String::new());
        bench.tab.follow_remote_link(link, Some(raw));
        bench.until("the answer", |tab| {
            !tab.remote.as_ref().unwrap().workspace.link_pending()
        });
    };

    open(&mut bench, &private);
    bench.tab.answer_outside_prompt(false);
    open(&mut bench, &guide);
    bench.tab.answer_outside_prompt(true);
    shows(&mut bench, &guide);

    // A refused folder below the allowed one.
    follow(&mut bench, "private/c.png");
    assert!(bench.tab.notice().unwrap().contains("declined"));
    assert!(bench.tab.outside_prompt_view().is_none());
    shows(&mut bench, &guide);
    let files = bench.tab.server_files().unwrap();
    let paths = [guide.clone(), private.clone()];
    let asks = thread::spawn(move || (files.look(&paths).unwrap(), files.read(&paths[1])));
    bench.until("the files", |_| asks.is_finished());
    let (looks, read) = asks.join().unwrap();
    assert!(matches!(looks[0], FileLook::Here(..)));
    assert_eq!((looks[1], read), (FileLook::Refused, None));

    // Another folder is asked about once, and then its files open.
    follow(&mut bench, "../m/other.md");
    assert!(bench.tab.outside_prompt_view().is_some());
    bench.tab.answer_outside_prompt(true);
    shows(&mut bench, &other);
    open(&mut bench, &guide);
    shows(&mut bench, &guide);
    follow(&mut bench, "../m/other.md");
    assert_eq!(bench.tab.notice(), None);
    assert!(bench.tab.outside_prompt_view().is_none());
    shows(&mut bench, &other);

    // A symlink out of an allowed folder is no question.
    open(&mut bench, &guide);
    shows(&mut bench, &guide);
    follow(&mut bench, "escape.md");
    assert!(bench
        .tab
        .notice()
        .unwrap()
        .contains("outside the workspace"));
    assert!(bench.tab.outside_prompt_view().is_none());
    shows(&mut bench, &guide);
    bench.close();
}

/// CV-20 and CV-17: what the conversation in the terminal made is that of the
/// server, and finding it opens no chat.
#[test]
fn the_terminal_of_a_server_shows_what_its_conversation_made() {
    if runs_elsewhere("the_terminal_of_a_server_shows_what_its_conversation_made") {
        return;
    }
    let mut bench = Bench::new(TabMode::Terminal, Some("c1"));
    bench.tab.visible = true;
    bench.until("the page", |tab| {
        let beside = tab.modes.beside.as_ref();
        beside.is_some_and(|beside| {
            let earlier = beside.conversation().earlier();
            matches!(earlier, made_chat::Earlier::Found { items, .. } if items.len() == 1)
        })
    });
    assert!(bench.agent.opened().is_empty());
    bench.close();
}

/// CV-20: the conversation stays when the connection does not come back by
/// itself, and the user can have it back from there.
#[test]
fn a_chat_that_lost_its_server_offers_to_connect_again() {
    if runs_elsewhere("a_chat_that_lost_its_server_offers_to_connect_again") {
        return;
    }
    let mut bench = Bench::chatting();
    bench.agent.say(answer("a"));
    bench.agent.say(append("a", "one"));
    bench.until("the answer", |tab| {
        !tab.conversation().unwrap().items(None).is_empty()
    });
    bench.lose_connection();
    let remote = bench.tab.remote.as_mut().unwrap();
    remote.probe = None;
    remote.phase = RemotePhase::Failed;
    assert_eq!(bench.tab.content(), Content::Chat { live: true });
    assert!(!bench.tab.server_card_shows());
    let card = bench.tab.tab_card().unwrap();
    assert!(card.title.contains("workshop"), "{:?}", card.title);
    bench.tab.answer_card(Reply::Reconnect);
    assert!(bench.tab.tab_card().is_none());
    bench.until("an attempt", |tab| {
        tab.remote.as_ref().unwrap().probe.is_some()
    });
    bench.connect();
    bench.until("the connection", Workbench::chat_reaches_agent);
    assert_eq!(bench.agent.opened().len(), 1);
    bench.close();
}

/// What the server knows of each agent is what its integration declares here.
#[test]
fn both_sides_know_the_same_of_each_agent() {
    use crate::integrations::ChatProcess;
    let targets = [
        LaunchTarget::Antigravity,
        LaunchTarget::Claude,
        LaunchTarget::Codex,
        LaunchTarget::Grok,
        LaunchTarget::OpenCode,
    ];
    let agents = targets.map(|target| ChatAgent::of(target).unwrap());
    for tui in PRODUCT {
        let (program, decl) = (tui.session_program().unwrap(), tui.chat().unwrap());
        let label = tui.descriptor().label;
        let agent = agents.iter().find(|agent| agent.program == program);
        let agent = agent.unwrap_or_else(|| panic!("{label} has no chat on a server"));
        assert_eq!(agent.options, decl.options, "{label}");
        assert_eq!(agent.prompt, decl.prompt, "{label}");
        assert_eq!(agent.watch.is_some(), decl.watch.is_some(), "{label}");
        let shared = decl.process == ChatProcess::Shared;
        assert_eq!(agent.shared, shared, "{label}");
        let strictest = agent.recorded.as_ref().map(|it| it.strictest);
        assert_eq!(strictest, decl.recorded.map(|it| it.strictest), "{label}");
    }
}

/// CV-20, `Closing`: a tab that keeps running keeps its connection, and one
/// that is closed ends its agent.
#[test]
fn a_tab_that_keeps_running_stays_connected_until_it_is_closed() {
    if runs_elsewhere("a_tab_that_keeps_running_stays_connected_until_it_is_closed") {
        return;
    }
    let mut bench = Bench::chatting();
    bench.agent.say(Event::Activity(Activity::Working));
    bench.until("the work", Workbench::works);
    bench.tab.set_visible(false);
    bench.settle();
    assert!(bench.tab.chat_reaches_agent() && bench.tab.works());
    bench
        .agent
        .say(Event::Activity(Activity::Idle(Outcome::Completed)));
    bench.until("the end of the work", |tab| !tab.works());
    let agent = bench.agent.clone();
    assert!(agent.is_open());
    assert!(bench.close() < Duration::from_secs(5));
    assert!(!agent.is_open());
}
