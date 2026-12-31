//! The two modes of an agent tab (CV-01, CV-02, CV-03, CV-11, and what CV-12,
//! CV-14, CV-15 and AIA-07 ask of the tab), against a scripted connection in
//! place of an integration's and a shell script in place of the agent's own
//! interface.
#![cfg(unix)]

#[allow(dead_code)] // shared by every app-level test binary; each uses a part
mod app_harness;
mod private_home;
mod support;

use std::any::Any;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use app_harness::{isolated, AppHarness};
use eframe::egui;
use made_app::app::{AppModel, AppOptions, WorkspaceId};
use made_app::chat_view::ChatIntent;
use made_app::integrations::{
    Background, ChatDecl, ChatProcess, Descriptor, EnvContribution, EnvPolicy, FollowKind,
    FollowPolicy, GoOn, Integration, IntegrationList, LaunchCtx, Mark, OnUnusable, PermissionScope,
    Presentation, PresentationCtx, Rank, RecordedPermission, TabInit, TabState, WhileOutranked,
};
use made_app::preferences::{PreferenceStore, CONVERSATIONS_FILE, PREFERENCES_FILE};
use made_app::session_map::SessionActivity;
use made_app::tab_mode::{TabMode, TabModes};
use made_app::tui::ResumeSession;
use made_app::ui::{file_prompt_action_id, workspace_tab_summaries};
use made_app::workbench::{tab_mode_action_id, LeftSurface, Reply};
use made_app::workspace::{LaunchPlan, WorkspaceLaunch, WorkspaceSource};
use made_app::{TerminalTarget, Workbench};
use made_chat::fake::FakeAgent;
use made_chat::{
    Action, Activity, AgentOption, Answer, AnswerText, Branch, BranchOf, Branching, Capabilities,
    ChatError, Choice, Connection, Effect, Event, Image, ImageSource, Item, ItemKind, ItemState,
    Lasts, Open, Opened, OptionKind, OptionValue, Outcome, Permission, Prompt, QueuedState, Reason,
    Request, RequestKind, Subject, Task, TaskKind, Unknown, UserMessage, Waker,
};
use made_remote::sessions::{
    ActiveList, ActiveSession, ActiveStatus, DirectoryState, SessionList, SessionProgram,
    SessionRecord,
};

// ---- The agent ----

/// The agent's side of the chat in this process.
static AGENT: Mutex<Option<FakeAgent>> = Mutex::new(None);
/// Connections that have not ended.
static LIVE: AtomicUsize = AtomicUsize::new(0);
/// How long a connection takes to end.
static CLOSE_TAKES: AtomicU64 = AtomicU64::new(0);
/// What the terminal's channels report: the conversation and its status.
static REPORTED: Mutex<Option<String>> = Mutex::new(None);
/// The permission mode in which the interface ended.
static RECORDED: Mutex<Option<String>> = Mutex::new(None);
/// The interface runs something in the background.
static RUNS_BESIDE: AtomicBool = AtomicBool::new(false);
/// How long it takes to look at the conversation of the terminal.
static LOOK_TAKES: AtomicU64 = AtomicU64::new(0);
/// The connection joined a service that was there.
static JOINS: AtomicBool = AtomicBool::new(false);
/// What the conversation of the terminal links to.
static FOUND: Mutex<Vec<&str>> = Mutex::new(Vec::new());
static DOT: Mutex<Option<SessionActivity>> = Mutex::new(None);
/// The dot stands for an error, not a question.
static BY_ERROR: AtomicBool = AtomicBool::new(false);

/// What went to the background of the agent.
static GONE_ON: Mutex<Vec<GoOn>> = Mutex::new(Vec::new());
/// The agent finishes its work without the connection.
static FINISHES_ALONE: AtomicBool = AtomicBool::new(false);
/// How many connections were left at work.
static LEFT: AtomicUsize = AtomicUsize::new(0);

/// Connections that ended while nobody read them.
static UNREAD: AtomicUsize = AtomicUsize::new(0);

struct Counted(Option<Box<dyn Connection>>, Sender<Event>);

impl Connection for Counted {
    fn send(&self, action: Action) -> Result<(), ChatError> {
        self.0.as_ref().unwrap().send(action)
    }

    fn outlives_tab(&self) -> bool {
        JOINS.load(Ordering::SeqCst)
    }

    fn can_leave(&self) -> bool {
        FINISHES_ALONE.load(Ordering::SeqCst)
    }

    fn leave_at_work(self: Box<Self>, limit: Duration) {
        LEFT.fetch_add(1, Ordering::SeqCst);
        self.close(limit);
    }

    fn close(mut self: Box<Self>, limit: Duration) {
        let takes = Duration::from_millis(CLOSE_TAKES.load(Ordering::SeqCst));
        std::thread::sleep(takes.min(limit));
        if self.1.send(Event::Title("Late".into())).is_err() {
            UNREAD.fetch_add(1, Ordering::SeqCst);
        }
        self.0.take().unwrap().close(limit);
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

fn open(open: Open, events: Sender<Event>, waker: Waker) -> Result<Box<dyn Connection>, ChatError> {
    let agent = AGENT.lock().unwrap().clone().unwrap();
    let inner = agent.open(open, events.clone(), waker)?;
    LIVE.fetch_add(1, Ordering::SeqCst);
    Ok(Box::new(Counted(Some(inner), events)))
}

fn look(open: &Open) -> Option<made_chat::Found> {
    assert!(open.conversation.is_some() && open.folder.is_dir());
    std::thread::sleep(Duration::from_millis(LOOK_TAKES.load(Ordering::SeqCst)));
    let answer = |name: &&str| {
        let text = made_chat::AnswerText {
            text: format!("[it]({name})").into(),
            images: Vec::new(),
        };
        let kind = made_chat::ItemKind::Answer(text);
        made_chat::Item::new(*name, kind, made_chat::ItemState::Done)
    };
    Some(made_chat::Found {
        items: FOUND.lock().unwrap().iter().map(answer).collect(),
        whole: true,
        runs: RUNS_BESIDE.load(Ordering::SeqCst),
    })
}

static DESCRIPTOR: Descriptor = Descriptor {
    key: "scripted",
    program: "made-scripted-agent",
    label: "Scripted",
    menu_item_id: "scripted",
    scope_id: "scripted",
    scope_name: "Scripted",
    root_source_id: Some("scripted"),
    mark: Mark::Image {
        uri: "bytes://scripted.svg",
        bytes: b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    },
    rank: Rank(10),
};

/// Like the first, but its process is a service that all windows share.
static SHARED_DESCRIPTOR: Descriptor = Descriptor {
    key: "service",
    label: "Service",
    menu_item_id: "service",
    scope_id: "service",
    scope_name: "Service",
    root_source_id: Some("service"),
    rank: Rank(20),
    ..DESCRIPTOR
};

struct Scripted {
    descriptor: &'static Descriptor,
    program: SessionProgram,
    process: ChatProcess,
    permission: PermissionScope,
    recorded: Option<RecordedPermission>,
    background: Option<fn(GoOn)>,
}

static OWN: Scripted = Scripted {
    descriptor: &DESCRIPTOR,
    program: SessionProgram::Claude,
    process: ChatProcess::OfTab,
    permission: PermissionScope::Process,
    recorded: None,
    background: None,
};

static SERVICE: Scripted = Scripted {
    descriptor: &SHARED_DESCRIPTOR,
    program: SessionProgram::OpenCode,
    process: ChatProcess::Shared,
    permission: PermissionScope::Conversation,
    recorded: None,
    background: None,
};

/// Like the first, but its interface writes its permission mode at its end.
static RECORDS: Scripted = Scripted {
    descriptor: &DESCRIPTOR,
    program: SessionProgram::Claude,
    process: ChatProcess::OfTab,
    permission: PermissionScope::Process,
    recorded: Some(RecordedPermission {
        length: |_, _| Some(7),
        nothing: |_| false,
        since: |_, id, from| {
            assert_eq!(id, "conversation-1");
            match from {
                0 => Some("as before".to_owned()),
                7 => RECORDED.lock().unwrap().clone(),
                _ => panic!("from {from}"),
            }
        },
        strictest: "ask",
    }),
    background: Some(|work| GONE_ON.lock().unwrap().push(work)),
};

/// Like the first, but it stores nothing of a branch before its first message.
static LATE: Scripted = Scripted {
    descriptor: &DESCRIPTOR,
    program: SessionProgram::Claude,
    process: ChatProcess::OfTab,
    permission: PermissionScope::Process,
    recorded: Some(RecordedPermission {
        length: |_, _| None,
        nothing: |id| id == "empty",
        since: |_, _, _| None,
        strictest: "ask",
    }),
    background: None,
};

const LIST: IntegrationList = &[&OWN, &SERVICE];
const LATE_LIST: IntegrationList = &[&LATE];

impl Integration for Scripted {
    fn descriptor(&self) -> &'static Descriptor {
        self.descriptor
    }

    fn session_program(&self) -> Option<SessionProgram> {
        Some(self.program)
    }

    fn follow(&self) -> FollowKind {
        FollowKind::Directory(FollowPolicy {
            on_unusable: OnUnusable::Ignore,
            under_session_channel: WhileOutranked::Ignore,
            under_higher_directory: WhileOutranked::Ignore,
        })
    }

    fn env_policy(&self) -> EnvPolicy {
        EnvPolicy {
            own_direct: true,
            ..EnvPolicy::NONE
        }
    }

    fn chat(&self) -> Option<ChatDecl> {
        Some(ChatDecl {
            open,
            watch: self.recorded.map(|_| open as _),
            look: Some(look),
            prompt: &["--prompt"],
            process: self.process,
            options: if self.permission == PermissionScope::Process {
                &[
                    (OptionKind::Model, "--model"),
                    (OptionKind::Permission, "--permission-mode"),
                ]
            } else {
                &[]
            },
            permission: self.permission,
            background: self.background.map(|go_on| Background {
                go_on,
                recorded: self.recorded,
            }),
            recorded: self.recorded,
        })
    }

    fn new_tab_state(&self, _: TerminalTarget, _: &TabInit<'_>) -> Option<Box<dyn TabState>> {
        Some(Box::new(ScriptedTab(self.program)))
    }
}

struct ScriptedTab(SessionProgram);

impl TabState for ScriptedTab {
    fn prepare_launch(
        &mut self,
        _: TerminalTarget,
        covered: bool,
        _: &mut LaunchCtx<'_>,
    ) -> EnvContribution {
        let set = covered.then(|| ("SCRIPTED_SPOOL".into(), "spool".into()));
        EnvContribution {
            set: set.into_iter().collect(),
            strip: Vec::new(),
        }
    }

    fn prepare_chat(&mut self, _: &mut LaunchCtx<'_>) -> EnvContribution {
        EnvContribution {
            set: vec![("SCRIPTED_PLUGIN".into(), "plugin".into())],
            strip: Vec::new(),
        }
    }

    fn stopped_by_error(&self) -> bool {
        BY_ERROR.load(Ordering::SeqCst)
    }

    fn reported_session(&self) -> Option<String> {
        REPORTED.lock().unwrap().clone()
    }

    fn presentation(&self, ctx: &PresentationCtx<'_>) -> Option<Presentation> {
        let own = matches!(
            ctx.target,
            TerminalTarget::Tui(tui) if tui.session_program() == Some(self.0)
        );
        let dot = (*DOT.lock().unwrap()).filter(|_| own && ctx.terminal_running)?;
        Some(Presentation {
            dots: vec![dot],
            title: None,
        })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

// ---- The fixture ----

struct Fixture {
    app: AppHarness,
    agent: FakeAgent,
    home: PathBuf,
}

impl Fixture {
    fn new(modes: TabModes) -> Self {
        Self::sized(modes, 1200.0, 800.0)
    }

    fn sized(modes: TabModes, width: f32, height: f32) -> Self {
        let tuis = AppOptions::new().with_compatible_tuis([&OWN as _, &SERVICE as _]);
        Self::with(modes, (width, height), tuis, LIST)
    }

    fn with(
        modes: TabModes,
        (width, height): (f32, f32),
        options: AppOptions,
        list: IntegrationList,
    ) -> Self {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let bin = home.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let program = bin.join(DESCRIPTOR.program);
        fs::write(
            &program,
            "#!/bin/sh\n\
             printf '%s\\n' \"$@\" > \"$HOME/run-arguments\"\n\
             pwd -P > \"$HOME/run-folder\"\n\
             echo run >> \"$HOME/runs\"\n\
             [ -e \"$HOME/broken\" ] && { echo cannot open; exit 3; }\n\
             echo ready\nexec cat\n",
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let paths = std::iter::once(bin).chain(std::env::split_paths(&path));
        std::env::set_var("PATH", std::env::join_paths(paths).unwrap());

        let agent = FakeAgent::silent();
        *AGENT.lock().unwrap() = Some(agent.clone());
        let model = AppModel::from_launch(WorkspaceLaunch::waiting_for_picker(), options)
            .with_integrations(list);
        let mut app = AppHarness::new(model, width, height);
        app.model.set_tab_modes(modes);
        Self { app, agent, home }
    }

    fn folder(&self, name: &str) -> PathBuf {
        let folder = self.home.join(name);
        fs::create_dir_all(&folder).unwrap();
        folder.canonicalize().unwrap()
    }

    fn launch(&mut self, entry: &'static Scripted, folder: &Path) {
        self.app
            .model
            .begin_tui_workspace_in(entry, folder)
            .unwrap();
    }

    /// A tab whose chat is trusted and idle.
    fn chat(&mut self, entry: &'static Scripted, folder: &Path) -> WorkspaceId {
        self.launch(entry, folder);
        self.app.model.ensure_workbench();
        let id = self.app.model.active_workspace_id().unwrap();
        if self.title(id).starts_with("Do you trust") {
            self.answer(id, Reply::Trust);
        }
        self.app.render();
        self.greet(None);
        self.app.render();
        assert_eq!(self.tab(id).mode(), TabMode::Chat);
        id
    }

    fn terminal(&mut self, entry: &'static Scripted, folder: &Path) -> WorkspaceId {
        self.launch(entry, folder);
        self.app.model.ensure_workbench();
        let id = self.app.model.active_workspace_id().unwrap();
        self.wait(|it| it.shows_terminal(id));
        id
    }

    /// The agent opens a conversation and is idle.
    fn greet(&self, conversation: Option<&str>) {
        self.agent.say(Event::Opened(Opened {
            conversation: conversation.map(Into::into),
            version: Some("9.9.9".into()),
            capabilities: Capabilities::default(),
        }));
        self.agent
            .say(Event::Activity(Activity::Idle(Outcome::None)));
    }

    fn mode_is(&self, mode: &str) {
        self.agent.say(Event::Options(vec![
            AgentOption::new(
                OptionKind::Model,
                Some("large".into()),
                vec![OptionValue::new("large", "Large")],
            ),
            AgentOption::new(
                OptionKind::Permission,
                Some(mode.into()),
                vec![OptionValue::new(mode, mode)],
            ),
        ]));
    }

    fn effort_is(&self, effort: &str) {
        self.agent.say(Event::Options(vec![AgentOption::new(
            OptionKind::Effort,
            Some(effort.into()),
            vec![OptionValue::new(effort, effort)],
        )]));
    }

    /// The user sends `text`, and the agent takes it and answers.
    fn talk(&mut self, id: WorkspaceId, text: &str, conversation: &str) {
        self.begin_answer(id, text, conversation);
        self.agent
            .say(Event::Activity(Activity::Idle(Outcome::Completed)));
        self.app.render();
    }

    fn begin_answer(&mut self, id: WorkspaceId, text: &str, conversation: &str) {
        self.send(id, text);
        let prompts = self.prompts();
        let Some(Action::Prompt { id: prompt, .. }) = prompts.last() else {
            panic!("no message reached the agent");
        };
        self.agent.say(Event::PromptAccepted(*prompt));
        self.agent.say(Event::Identity(conversation.into()));
        self.agent.say(Event::Item(Item::new(
            format!("answer-{}", prompts.len()),
            ItemKind::Answer(AnswerText {
                text: format!("answer to {text}").into(),
                images: Vec::new(),
            }),
            ItemState::Done,
        )));
        self.app.render();
    }

    fn send(&mut self, id: WorkspaceId, text: &str) {
        self.act(
            id,
            ChatIntent::Send(Prompt {
                text: text.into(),
                ..Prompt::default()
            }),
        );
    }

    fn act(&mut self, id: WorkspaceId, intent: ChatIntent) {
        self.app.model.workspace_mut(id).unwrap().carry_out(intent);
    }

    fn prompts(&self) -> Vec<Action> {
        let taken = self.agent.taken().into_iter();
        taken
            .filter(|action| matches!(action, Action::Prompt { .. }))
            .collect()
    }

    fn tab(&self, id: WorkspaceId) -> &Workbench {
        self.app.workbench(id)
    }

    fn title(&self, id: WorkspaceId) -> String {
        self.tab(id)
            .tab_card()
            .map(|card| card.title)
            .unwrap_or_default()
    }

    fn text(&self, id: WorkspaceId) -> String {
        let card = self.tab(id).tab_card().expect("a card");
        format!("{}\n{}", card.title, card.lines.join("\n"))
    }

    fn offers(&self, id: WorkspaceId) -> Vec<Reply> {
        let card = self.tab(id).tab_card().expect("a card");
        card.actions.into_iter().map(|(reply, _)| reply).collect()
    }

    fn answer(&mut self, id: WorkspaceId, reply: Reply) {
        assert!(self.offers(id).contains(&reply), "{:?}", self.offers(id));
        self.app.model.workspace_mut(id).unwrap().answer_card(reply);
    }

    fn toggle(&mut self, id: WorkspaceId) {
        self.app.model.workspace_mut(id).unwrap().request_switch();
    }

    fn shows_terminal(&self, id: WorkspaceId) -> bool {
        let tab = self.tab(id);
        tab.mode() == TabMode::Terminal
            && tab.mode_switch().is_none_or(|it| {
                it.hint
                    .is_none_or(|hint| hint != "The switch is under way.")
            })
            && tab.terminal().is_some_and(|it| it.output_bytes() > 0)
    }

    /// Run frames until `done`, and in each make sure that no tab runs both
    /// sides, for tests with one tab.
    #[track_caller]
    fn wait(&mut self, mut done: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.app.render();
            if self.app.model.workspace_count() == 1 {
                let id = self.app.model.active_workspace_id();
                let running = id.is_some_and(|id| {
                    self.tab(id)
                        .terminal()
                        .is_some_and(made_app::TerminalPane::is_running)
                });
                assert!(
                    !(running && LIVE.load(Ordering::SeqCst) > 0),
                    "the terminal and the chat run at once"
                );
            }
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Wait until the chat connected for the `count`th time.
    #[track_caller]
    fn wait_opened(&mut self, count: usize) {
        self.wait(|it| it.agent.opened().len() == count);
    }

    /// Press Enter in the terminal.
    fn submit(&mut self, id: WorkspaceId) {
        self.wait(|it| it.tab(id).terminal().unwrap().focus_id().is_some());
        let focus = self.tab(id).terminal().unwrap().focus_id().unwrap();
        self.app.ctx.memory_mut(|it| it.request_focus(focus));
        self.app.render();
        self.app.render_events(vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(self
            .tab(id)
            .terminal()
            .unwrap()
            .input_submitted_at()
            .is_some());
    }

    /// Show the Open workspace screen, on which `stored` sessions and those of
    /// `active` are listed, all in `folder`.
    fn list(
        &mut self,
        folder: &Path,
        stored: &[(SessionProgram, &str)],
        active: &[(SessionProgram, &str, &str)],
    ) {
        let directory = folder.to_str().unwrap().to_owned();
        let record = |(program, id): &(SessionProgram, &str)| SessionRecord {
            program: *program,
            id: (*id).to_owned(),
            title: None,
            directory: directory.clone(),
            directory_state: DirectoryState::Ready,
            branch: None,
            created_ms: None,
            updated_ms: 1,
        };
        let running = |(program, id, attach): &(SessionProgram, &str, &str)| ActiveSession {
            program: *program,
            id: (*id).to_owned(),
            attach: Some((*attach).to_owned()),
            background: true,
            title: None,
            directory: Some(directory.clone()),
            directory_state: Some(DirectoryState::Ready),
            status: ActiveStatus::Running,
            since_ms: None,
        };
        let model = &mut self.app.model;
        model.hold_local_sessions(SessionList {
            now_ms: 1,
            home: None,
            records: stored.iter().map(record).collect(),
            truncated: false,
            failures: Vec::new(),
        });
        model.hold_active_sessions(ActiveList {
            now_ms: 1,
            sessions: active.iter().map(running).collect(),
            failures: Vec::new(),
        });
        model.begin_new_workspace();
        self.app.render();
        self.app.render();
    }

    /// Activate the row of session `id`.
    #[track_caller]
    fn open(&mut self, id: &str) {
        let sessions = self.app.model.screen_sessions().expect("the screen");
        let row = (0..sessions.len()).find(|at| sessions.row(*at).unwrap().key.id == id);
        self.app.model.screen_open_session(row.expect("a row"));
    }

    /// The new tab of the session just opened.
    fn opened_tab(&mut self) -> WorkspaceId {
        self.app.model.ensure_workbench();
        let id = self.app.model.active_workspace_id().unwrap();
        if self.title(id).starts_with("Do you trust") {
            self.answer(id, Reply::Trust);
        }
        self.app.render();
        id
    }

    /// The conversations with which the chat connected.
    fn joined(&self) -> Vec<Option<String>> {
        let opened = self.agent.opened().into_iter();
        opened
            .map(|open| open.conversation.map(|id| id.as_str().to_owned()))
            .collect()
    }

    fn arguments(&self) -> Vec<String> {
        let text = fs::read_to_string(self.home.join("run-arguments")).unwrap_or_default();
        let lines = text.lines().filter(|line| !line.is_empty());
        lines.map(str::to_owned).collect()
    }

    fn runs(&self) -> usize {
        fs::read_to_string(self.home.join("runs")).map_or(0, |runs| runs.lines().count())
    }

    fn store(&self) -> PreferenceStore {
        PreferenceStore::new(self.home.join("preferences"))
    }
}

fn report(id: Option<&str>) {
    *REPORTED.lock().unwrap() = id.map(str::to_owned);
}

/// The texts of a frame.
fn drawn(output: &egui::FullOutput) -> Vec<String> {
    fn visit(shape: &egui::Shape, found: &mut Vec<String>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, found)),
            egui::Shape::Text(text) => found.push(text.galley.job.text.clone()),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut found);
    }
    found
}

fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

// ---- CV-01, AIA-07 ----

#[test]
fn only_one_interface_runs_and_both_show_the_same_conversation() {
    if isolated("only_one_interface_runs_and_both_show_the_same_conversation") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    assert!(it.tab(id).terminal().is_none());
    assert_eq!(it.runs(), 0);
    assert_eq!(LIVE.load(Ordering::SeqCst), 1);
    let opened = &it.agent.opened()[0];
    assert_eq!(opened.folder, folder);
    assert!(opened.conversation.is_none() && opened.options.is_empty());
    assert!(opened.program.is_absolute());

    it.mode_is("ask");
    it.talk(id, "hello", "conversation-1");
    it.toggle(id);
    it.wait(|it| it.shows_terminal(id));
    assert_eq!(LIVE.load(Ordering::SeqCst), 0);
    assert_eq!(it.runs(), 1);
    assert_eq!(
        it.arguments(),
        [
            "--resume",
            "conversation-1",
            "--model",
            "large",
            "--permission-mode",
            "ask"
        ]
    );
    let ran_in = fs::read_to_string(it.home.join("run-folder")).unwrap();
    assert_eq!(Path::new(ran_in.trim()), folder);

    // Back, on what the terminal has open.
    report(Some("conversation-1"));
    it.toggle(id);
    it.wait_opened(2);
    let opened = &it.agent.opened()[1];
    assert_eq!(
        opened.conversation.as_ref().map(|id| id.as_str()),
        Some("conversation-1")
    );
    assert!(it.tab(id).terminal().is_none());
}

#[test]
fn a_process_of_the_tab_gets_its_launch_environment_and_a_shared_service_gets_none() {
    if isolated("a_process_of_the_tab_gets_its_launch_environment_and_a_shared_service_gets_none") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    it.chat(&OWN, &folder);
    let names = |open: &Open| -> Vec<String> {
        let names = open.environment.iter();
        names
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect()
    };
    let own = names(&it.agent.opened()[0]);
    assert!(own.contains(&"SCRIPTED_PLUGIN".to_owned()), "{own:?}");
    assert!(!own.contains(&"SCRIPTED_SPOOL".to_owned()), "{own:?}");

    it.chat(&SERVICE, &folder);
    assert!(it.agent.opened()[1].environment.is_empty());
}

#[test]
fn a_shell_tab_has_no_chat_and_no_switch() {
    if isolated("a_shell_tab_has_no_chat_and_no_switch") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.app.open_workspace(&folder);
    it.app.wait_ready(id);
    it.app.settle();
    assert_eq!(it.tab(id).mode(), TabMode::Terminal);
    assert!(it.tab(id).mode_switch().is_none());
    let switch = tab_mode_action_id(it.tab(id).pane_id(), "switch");
    assert!(it.app.ctx.read_response(switch).is_none());
    assert!(it.agent.opened().is_empty());
}

// ---- CV-02 ----

#[test]
fn the_first_agent_asks_and_the_answer_and_the_switch_are_remembered() {
    if isolated("the_first_agent_asks_and_the_answer_and_the_switch_are_remembered") {
        return;
    }
    let mut it = Fixture::new(TabModes::default());
    let store = it.store();
    store.set_automatic_checks(false).unwrap();
    it.app
        .model
        .set_tab_modes(TabModes::stored(Some(store.clone())));
    let folder = it.folder("project");

    // Escape opens nothing, and the next launch asks again.
    it.launch(&OWN, &folder);
    it.app.settle();
    assert_eq!(it.app.model.mode_question(), Some("Scripted"));
    it.app.render_events(vec![key(egui::Key::Escape)]);
    it.app.settle();
    assert_eq!(it.app.model.mode_question(), None);
    assert_eq!(it.app.model.workspace_count(), 0);
    assert!(it.app.model.is_picker());
    assert_eq!((it.runs(), it.agent.opened().len()), (0, 0));

    it.launch(&OWN, &folder);
    assert!(it.app.model.mode_question().is_some());
    it.app.model.answer_mode_question(Some(TabMode::Chat));
    it.wait(|it| it.app.model.workspace_count() == 1);
    let first = it.app.model.active_workspace_id().unwrap();
    assert_eq!(it.tab(first).mode(), TabMode::Chat);
    it.answer(first, Reply::Trust);
    it.greet(None);
    it.app.render();

    // Any other agent opens the same way without a question.
    let second = it.chat(&SERVICE, &folder);
    assert_eq!(it.app.model.mode_question(), None);

    // The switch of a tab is the choice for the next; open tabs stay.
    it.toggle(second);
    it.wait(|it| it.shows_terminal(second));
    assert_eq!(it.tab(first).mode(), TabMode::Chat);
    let third = it.terminal(&OWN, &folder);
    assert_eq!(it.tab(third).mode(), TabMode::Terminal);

    // And it survives a restart, beside the update preference.
    assert_eq!(
        TabModes::stored(Some(store.clone())).next(),
        Some(TabMode::Terminal)
    );
    assert!(!store.load().automatic_checks);

    // A choice that cannot be read leads to the question.
    fs::write(it.home.join("preferences").join(PREFERENCES_FILE), "{").unwrap();
    assert_eq!(TabModes::stored(Some(store)).next(), None);
}

#[test]
fn a_session_that_only_the_interface_reaches_opens_in_the_terminal() {
    if isolated("a_session_that_only_the_interface_reaches_opens_in_the_terminal") {
        return;
    }
    let it = Fixture::new(TabModes::default());
    let folder = it.folder("project");
    let tab = Workbench::start_in_mode(
        LIST,
        LaunchPlan::open(&folder, WorkspaceSource::Picker).unwrap(),
        TerminalTarget::Tui(&OWN),
        Some(ResumeSession {
            program: SessionProgram::Claude,
            id: "outside".to_owned(),
            attach: Some("outside".to_owned()),
        }),
        TabModes::always(TabMode::Chat),
        TabMode::Chat,
        Instant::now(),
    );
    assert_eq!(tab.mode(), TabMode::Terminal);
    let switch = tab.mode_switch().unwrap();
    assert!(!switch.enabled);
    assert!(switch.hint.unwrap().contains("outside the tab"));
    assert!(it.agent.opened().is_empty());
}

// ---- The session list ----

#[test]
fn a_stored_session_opens_in_the_remembered_mode() {
    if isolated("a_stored_session_opens_in_the_remembered_mode") {
        return;
    }
    let mut it = Fixture::new(TabModes::default());
    it.app
        .model
        .set_tab_modes(TabModes::stored(Some(it.store())));
    let folder = it.folder("project");
    let stored = [
        (SessionProgram::Claude, "one"),
        (SessionProgram::OpenCode, "two"),
    ];

    // Without a choice the question comes first, and its answer opens the
    // session itself.
    it.list(&folder, &stored, &[]);
    it.open("one");
    assert_eq!(it.app.model.mode_question(), Some("Scripted"));
    it.app.model.answer_mode_question(None);
    it.app.render();
    assert_eq!((it.app.model.workspace_count(), it.runs()), (0, 0));
    it.open("one");
    it.app.model.answer_mode_question(Some(TabMode::Chat));
    let first = it.opened_tab();
    assert_eq!(it.tab(first).mode(), TabMode::Chat);
    assert_eq!(it.joined(), [Some("one".to_owned())]);
    let opened = it.agent.opened();
    assert_eq!(opened[0].folder, folder);
    assert_eq!(it.tab(first).explorer_root(), Some(&*folder));
    assert_eq!(it.runs(), 0, "no interface runs");
    // It began elsewhere, so nothing is kept of it.
    it.greet(Some("one"));
    it.app.render();
    it.talk(first, "go on", "one");
    assert_eq!(it.store().chat_conversations(), []);

    // The next one opens so too, and a double click opens one tab.
    it.list(&folder, &stored, &[]);
    it.open("two");
    it.app.model.screen_open_session(1);
    let second = it.opened_tab();
    assert_eq!(it.app.model.workspace_count(), 2);
    assert_eq!(it.tab(second).mode(), TabMode::Chat);

    // After a switch to the terminal the next one opens there.
    it.greet(Some("two"));
    it.app.render();
    it.toggle(second);
    it.wait(|it| it.shows_terminal(second));
    let more = [(SessionProgram::Claude, "three")];
    it.list(&folder, &more, &[]);
    it.open("three");
    let third = it.opened_tab();
    it.wait(|it| it.shows_terminal(third));
    assert_eq!(it.arguments(), ["--resume", "three"]);
    assert_eq!(it.tab(first).mode(), TabMode::Chat, "open tabs keep theirs");
}

#[test]
fn a_session_without_its_folder_opens_in_the_chat_from_the_home_folder() {
    if isolated("a_session_without_its_folder_opens_in_the_chat_from_the_home_folder") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("gone");
    it.list(&folder, &[(SessionProgram::Claude, "one")], &[]);
    fs::remove_dir(&folder).unwrap();
    it.open("one");
    let id = it.opened_tab();
    assert_eq!(it.joined(), [Some("one".to_owned())]);
    let started = it.agent.opened()[0].folder.canonicalize().unwrap();
    assert_eq!(started, it.home.canonicalize().unwrap());
    assert_eq!(it.tab(id).explorer_root(), Some(&*folder));
    assert!(!folder.exists());
}

#[test]
fn a_running_session_opens_in_the_chat_only_where_the_chat_can_join_it() {
    if isolated("a_running_session_opens_in_the_chat_only_where_the_chat_can_join_it") {
        return;
    }
    let mut it = Fixture::new(TabModes::default());
    it.app
        .model
        .set_tab_modes(TabModes::stored(Some(it.store())));
    let folder = it.folder("project");
    let active = [
        (SessionProgram::OpenCode, "served", "served"),
        (SessionProgram::Claude, "hosted", "1a2b3c4d"),
    ];
    // Only its interface reaches this one: no question, and none is answered.
    it.list(&folder, &[], &active);
    it.open("hosted");
    assert_eq!(it.app.model.mode_question(), None);
    let hosted = it.opened_tab();
    it.wait(|it| it.shows_terminal(hosted));
    assert_eq!(it.arguments(), ["attach", "1a2b3c4d"]);
    assert_eq!(it.store().tab_mode(), None);

    it.list(&folder, &[], &active);
    it.open("served");
    assert_eq!(it.app.model.mode_question(), Some("Service"));
    it.app.model.answer_mode_question(Some(TabMode::Chat));
    let served = it.opened_tab();
    assert_eq!(it.tab(served).mode(), TabMode::Chat);
    assert_eq!(it.joined(), [Some("served".to_owned())]);
    assert_eq!(it.runs(), 1, "no second process");

    // Closing its tab ends the connection and asks nothing of the agent.
    it.greet(Some("served"));
    it.app.render();
    assert!(it.app.model.close_workspace(served));
    // The terminal of the other conversation goes on meanwhile.
    let deadline = Instant::now() + Duration::from_secs(20);
    while LIVE.load(Ordering::SeqCst) > 0 {
        assert!(Instant::now() < deadline, "the connection did not end");
        it.app.render();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(it.agent.taken().is_empty());

    // With the chat as choice the other one still opens in the terminal.
    it.app.model.close_workspace(hosted);
    it.list(&folder, &[], &active);
    it.open("hosted");
    let hosted = it.opened_tab();
    assert_eq!(it.tab(hosted).mode(), TabMode::Terminal);
    assert_eq!(it.store().tab_mode(), Some(TabMode::Chat));
}

#[test]
fn a_joined_session_can_switch_from_the_terminal_to_the_chat() {
    if isolated("a_joined_session_can_switch_from_the_terminal_to_the_chat") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let active = [(SessionProgram::OpenCode, "served", "served")];
    it.list(&folder, &[], &active);
    it.open("served");
    let id = it.opened_tab();
    it.wait(|it| it.shows_terminal(id));
    assert_eq!(it.arguments(), ["--session", "served"]);
    it.toggle(id);
    it.answer(id, Reply::Trust);
    it.wait_opened(1);
    assert_eq!(it.tab(id).mode(), TabMode::Chat);
    assert_eq!(it.joined(), [Some("served".to_owned())]);
}

#[test]
fn a_session_that_a_tab_has_open_leads_to_that_tab_in_either_mode() {
    if isolated("a_session_that_a_tab_has_open_leads_to_that_tab_in_either_mode") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let begun = it.chat(&OWN, &folder);
    it.mode_is("ask");
    it.talk(begun, "hello", "conversation-1");
    let stored = [
        (SessionProgram::Claude, "conversation-1"),
        (SessionProgram::OpenCode, "two"),
    ];
    let count = |it: &Fixture| (it.app.model.workspace_count(), it.agent.opened().len());

    it.list(&folder, &stored, &[]);
    let sessions = it.app.model.screen_sessions().unwrap();
    assert_eq!(sessions.active_len(), 1, "the chat's own is active");
    it.open("two");
    let resumed = it.opened_tab();
    assert_eq!(count(&it), (2, 2));

    // Also while it opens, and when its service reports it.
    let served = [(SessionProgram::OpenCode, "two", "two")];
    it.list(&folder, &stored, &served);
    it.open("conversation-1");
    assert_eq!(it.app.model.active_workspace_id(), Some(begun));
    it.list(&folder, &stored, &served);
    it.open("two");
    assert_eq!(it.app.model.active_workspace_id(), Some(resumed));

    it.toggle(begun);
    it.app.model.switch_workspace(begun);
    it.wait(|it| it.shows_terminal(begun));
    it.app.model.switch_workspace(resumed);
    it.list(&folder, &stored, &served);
    it.open("conversation-1");
    assert_eq!(it.app.model.active_workspace_id(), Some(begun));
    assert_eq!(count(&it), (2, 2));
    assert_eq!(it.runs(), 1);
}

#[test]
fn a_session_whose_chat_is_still_ending_starts_no_second_process() {
    if isolated("a_session_whose_chat_is_still_ending_starts_no_second_process") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.mode_is("ask");
    it.talk(id, "hello", "conversation-1");
    // The user chooses the terminal and closes the tab before the chat ended.
    CLOSE_TAKES.store(1500, Ordering::SeqCst);
    it.toggle(id);
    assert!(it.app.model.close_workspace(id));
    let stored = [(SessionProgram::Claude, "conversation-1")];
    it.list(&folder, &stored, &[]);
    it.open("conversation-1");
    assert!(it.app.model.is_picker());
    let reason = it.app.model.screen_launch_error().unwrap();
    assert!(reason.contains("still ending"), "{reason}");
    assert_eq!(it.runs(), 0);

    it.wait(|_| LIVE.load(Ordering::SeqCst) == 0);
    it.app.render();
    it.open("conversation-1");
    let id = it.opened_tab();
    it.wait(|it| it.shows_terminal(id));
    assert_eq!(it.arguments(), ["--resume", "conversation-1"]);
}

#[test]
fn only_what_the_list_needs_is_kept_of_a_conversation_begun_in_the_chat() {
    if isolated("only_what_the_list_needs_is_kept_of_a_conversation_begun_in_the_chat") {
        return;
    }
    let mut it = Fixture::new(TabModes::default());
    let store = it.store();
    store.set_tab_mode(TabMode::Chat).unwrap();
    it.app
        .model
        .set_tab_modes(TabModes::stored(Some(store.clone())));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    assert_eq!(store.chat_conversations(), [], "nothing was sent");
    it.talk(id, "SECRET", "conversation-1");
    // A new conversation in the same chat is one more.
    it.agent.say(Event::Identity("conversation-2".into()));
    it.app.render();
    let begun = |id: &str| (SessionProgram::Claude, id.to_owned());
    let kept = [begun("conversation-1"), begun("conversation-2")];
    assert_eq!(store.chat_conversations(), kept);

    // The store of this agent does not mark its chats.
    let other = it.chat(&SERVICE, &folder);
    it.talk(other, "SECRET", "conversation-3");
    // And one begun in the terminal needs nothing.
    store.set_tab_mode(TabMode::Terminal).unwrap();
    it.app
        .model
        .set_tab_modes(TabModes::stored(Some(store.clone())));
    let terminal = it.terminal(&OWN, &folder);
    it.submit(terminal);
    report(Some("conversation-4"));
    it.app.settle();
    it.toggle(terminal);
    it.wait_opened(3);
    it.greet(Some("conversation-4"));
    it.talk(terminal, "SECRET", "conversation-4");
    assert_eq!(store.chat_conversations(), kept);
    let text = fs::read_to_string(it.home.join("preferences").join(CONVERSATIONS_FILE)).unwrap();
    assert!(!text.contains("SECRET"));
}

// ---- CV-03 ----

#[test]
fn an_idle_switch_keeps_the_place_the_name_and_the_folder_of_the_tab() {
    if isolated("an_idle_switch_keeps_the_place_the_name_and_the_folder_of_the_tab") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.mode_is("ask");
    it.talk(id, "hello", "conversation-1");
    it.agent.say(Event::Title("Fix the parser".into()));
    it.app.render();
    let before = workspace_tab_summaries(&it.app.model);
    assert_eq!(before[0].label, "Fix the parser");
    let root = it.tab(id).explorer_root().map(Path::to_path_buf);
    it.toggle(id);
    it.wait(|it| {
        let now = workspace_tab_summaries(&it.app.model);
        assert_eq!(now[0].label, "Fix the parser");
        assert_eq!(now[0].id, id);
        it.shows_terminal(id)
    });
    assert_eq!(it.tab(id).explorer_root().map(Path::to_path_buf), root);
}

#[test]
fn a_working_agent_goes_on_in_the_terminal_without_a_question() {
    if isolated("a_working_agent_goes_on_in_the_terminal_without_a_question") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.mode_is("ask");
    it.begin_answer(id, "hello", "conversation-1");
    it.toggle(id);
    assert!(it.tab(id).tab_card().is_none(), "nothing is asked");
    it.wait(|it| it.shows_terminal(id));
    assert!(it.agent.taken().contains(&Action::Stop));
    let arguments = it.arguments();
    let at = arguments.iter().position(|it| it == "--prompt").unwrap();
    assert!(arguments[at + 1].starts_with("Continue where you left off."));
}

#[test]
fn a_service_works_on_through_a_switch() {
    if isolated("a_service_works_on_through_a_switch") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&SERVICE, &folder);
    it.begin_answer(id, "hello", "conversation-1");
    it.toggle(id);
    it.wait(|it| it.shows_terminal(id));
    assert!(!it.agent.taken().contains(&Action::Stop));
    assert!(!it.arguments().contains(&"--prompt".to_owned()));

    // Back, while it still works: it is not told to go on.
    report(Some("conversation-1"));
    *DOT.lock().unwrap() = Some(SessionActivity::Busy);
    it.app.render();
    it.toggle(id);
    it.wait_opened(2);
    it.agent.say(Event::Opened(Opened {
        conversation: Some("conversation-1".into()),
        version: None,
        capabilities: Capabilities::default(),
    }));
    it.agent
        .say(Event::Activity(Activity::Idle(Outcome::Completed)));
    it.app.settle();
    assert_eq!(it.prompts().len(), 1);
}

#[test]
fn background_work_and_waiting_messages_go_with_the_switch() {
    if isolated("background_work_and_waiting_messages_go_with_the_switch") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.mode_is("ask");
    it.begin_answer(id, "hello", "conversation-1");
    it.send(id, "and then this");
    let mut task = Task::new("task-1", TaskKind::Command("npm run dev".into()), "server");
    task.can_stop = true;
    it.agent.say(Event::Task(task));
    it.app.render();
    it.toggle(id);
    it.wait(|it| it.shows_terminal(id));
    assert!(it
        .agent
        .taken()
        .contains(&Action::StopTask("task-1".into())));
    let told = it.arguments().join("\n");
    assert!(told.contains("npm run dev"), "{told}");
    assert!(told.contains("and then this"), "{told}");
    assert!(it.tab(id).conversation().unwrap().queue().is_empty());
}

#[test]
fn an_interface_that_works_is_told_to_go_on_in_the_chat() {
    if isolated("an_interface_that_works_is_told_to_go_on_in_the_chat") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let id = it.terminal(&OWN, &folder);
    it.submit(id);
    report(Some("conversation-1"));
    *DOT.lock().unwrap() = Some(SessionActivity::Busy);
    it.app.render();
    it.toggle(id);
    it.answer(id, Reply::Trust);
    it.wait_opened(1);
    it.greet(Some("conversation-1"));
    it.wait(|it| it.prompts().len() == 1);
    let Action::Prompt { prompt, .. } = &it.prompts()[0] else {
        unreachable!()
    };
    assert!(prompt.text.as_str().starts_with("Continue where"));
}

#[test]
fn the_chat_reads_along_until_the_interface_has_finished() {
    if isolated("the_chat_reads_along_until_the_interface_has_finished") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let id = it.terminal(&RECORDS, &folder);
    it.submit(id);
    report(Some("conversation-1"));
    *DOT.lock().unwrap() = Some(SessionActivity::Busy);
    it.app.render();
    it.toggle(id);
    it.answer(id, Reply::Trust);
    let running = |it: &Fixture| {
        let terminal = it.tab(id).terminal();
        terminal.is_some_and(made_app::TerminalPane::is_running)
    };
    let along = |it: &Fixture| {
        it.agent.say(Event::Opened(Opened {
            conversation: Some("conversation-1".into()),
            version: None,
            capabilities: Capabilities::default(),
        }));
        it.agent.say(Event::Activity(Activity::Working));
    };
    it.app.render();
    along(&it);
    it.app.settle();
    assert_eq!(it.tab(id).mode(), TabMode::Chat);
    assert!(running(&it), "its work goes on");
    assert!(it.tab(id).conversation().unwrap().is_working());

    // The same interface comes back at once.
    it.toggle(id);
    it.app.settle();
    assert_eq!(it.tab(id).mode(), TabMode::Terminal);
    assert!(running(&it));
    assert_eq!(it.runs(), 1);

    it.toggle(id);
    it.app.render();
    along(&it);
    it.app.settle();
    it.send(id, "next");
    assert!(it.prompts().is_empty(), "it waits");
    *DOT.lock().unwrap() = Some(SessionActivity::Attention);
    it.app.render();
    assert_eq!(it.offers(id), [Reply::AnswerThere]);

    // At rest, the chat gets the conversation and what the user wrote.
    *DOT.lock().unwrap() = Some(SessionActivity::Idle);
    let deadline = Instant::now() + Duration::from_secs(20);
    while it.agent.opened().len() < 3 {
        it.app.render();
        assert!(Instant::now() < deadline, "it takes over");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(it.tab(id).terminal().is_none());
    it.greet(Some("conversation-1"));
    it.wait(|it| it.prompts().len() == 1);
}

#[test]
fn a_fresh_terminal_opens_the_chat_on_a_new_conversation() {
    if isolated("a_fresh_terminal_opens_the_chat_on_a_new_conversation") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let id = it.terminal(&OWN, &folder);
    // Some programs name a conversation before anything was said in it.
    report(Some("empty"));
    it.toggle(id);
    assert!(it.title(id).starts_with("Do you trust"));
    it.answer(id, Reply::Trust);
    it.wait_opened(1);
    let opened = &it.agent.opened()[0];
    assert!(opened.conversation.is_none());
    assert_eq!(opened.folder, folder);
}

#[test]
fn a_terminal_whose_conversation_is_unknown_cannot_switch() {
    if isolated("a_terminal_whose_conversation_is_unknown_cannot_switch") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let id = it.terminal(&OWN, &folder);
    assert!(it.tab(id).mode_switch().unwrap().enabled);
    it.submit(id);
    let switch = it.tab(id).mode_switch().unwrap();
    assert!(!switch.enabled);
    assert!(switch.hint.unwrap().contains("does not know yet"));
    it.toggle(id);
    it.app.settle();
    assert_eq!(it.tab(id).mode(), TabMode::Terminal);
    assert!(it.agent.opened().is_empty());

    report(Some("conversation-1"));
    assert!(it.tab(id).mode_switch().unwrap().enabled);
}

#[test]
fn a_permission_mode_that_cannot_be_kept_is_told_and_not_asked() {
    if isolated("a_permission_mode_that_cannot_be_kept_is_told_and_not_asked") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.talk(id, "hello", "conversation-1");
    // The agent does not tell its mode.
    it.toggle(id);
    let told = it.tab(id).notice().unwrap_or_default().to_owned();
    assert!(
        told.contains("asks for permission as you configured"),
        "{told}"
    );
    it.wait(|it| it.shows_terminal(id));
    assert!(!it.arguments().contains(&"--permission-mode".to_owned()));
}

#[test]
fn the_chat_begins_in_the_permission_mode_in_which_the_terminal_ended() {
    if isolated("the_chat_begins_in_the_permission_mode_in_which_the_terminal_ended") {
        return;
    }
    for (recorded, begins) in [(Some("plan"), "plan"), (None, "ask")] {
        *RECORDED.lock().unwrap() = recorded.map(str::to_owned);
        let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
        let folder = it.folder("project");
        let id = it.terminal(&RECORDS, &folder);
        it.submit(id);
        report(Some("conversation-1"));
        it.app.render();
        it.toggle(id);
        if it.title(id).starts_with("Do you trust") {
            it.answer(id, Reply::Trust);
        }
        it.wait(|it| it.agent.opened().len() == 1);
        assert_eq!(
            it.agent.opened()[0].options,
            [(OptionKind::Permission, begins.into())]
        );
    }
}

#[test]
fn a_chat_that_does_not_open_leaves_the_terminal_on_screen_with_both_ways() {
    if isolated("a_chat_that_does_not_open_leaves_the_terminal_on_screen_with_both_ways") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let id = it.terminal(&OWN, &folder);
    it.submit(id);
    report(Some("conversation-1"));
    it.toggle(id);
    it.answer(id, Reply::Trust);
    it.wait_opened(1);
    it.agent
        .say(Event::Activity(Activity::Ended(ChatError::with_detail(
            Reason::NotFound,
            "no such thing",
        ))));
    it.wait(|it| it.tab(id).tab_card().is_some());
    let text = it.text(id);
    assert!(text.contains("no such thing"), "{text}");
    assert_eq!(it.offers(id), [Reply::TryAgain, Reply::UseTerminal]);

    it.answer(id, Reply::TryAgain);
    it.wait_opened(2);
    assert!(it.agent.opened()[1].conversation.is_some());
    it.agent
        .say(Event::Activity(Activity::Ended(Reason::NotFound.into())));
    it.wait(|it| it.tab(id).tab_card().is_some());
    it.answer(id, Reply::UseTerminal);
    it.wait(|it| it.shows_terminal(id));
    assert_eq!(it.arguments()[..2], ["--resume", "conversation-1"]);
}

#[test]
fn a_terminal_that_does_not_open_leaves_the_conversation_on_screen_with_both_ways() {
    if isolated("a_terminal_that_does_not_open_leaves_the_conversation_on_screen_with_both_ways") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.mode_is("ask");
    it.talk(id, "hello", "conversation-1");
    fs::write(it.home.join("broken"), "").unwrap();
    it.toggle(id);
    it.wait(|it| it.tab(id).tab_card().is_some());
    assert_eq!(
        it.offers(id),
        [Reply::TryAgain, Reply::UseChat, Reply::ShowTerminal]
    );
    assert_eq!(it.tab(id).conversation().unwrap().items(None).len(), 1);
    it.answer(id, Reply::UseChat);
    it.wait_opened(2);
    let opened = it.agent.opened();
    assert!(opened[1].conversation.is_some());
    let kept = &opened[1].options;
    assert!(
        kept.contains(&(OptionKind::Permission, "ask".into())),
        "nothing changed it"
    );
}

#[test]
fn one_conversation_never_runs_in_two_tabs() {
    if isolated("one_conversation_never_runs_in_two_tabs") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let first = it.terminal(&OWN, &folder);
    it.submit(first);
    report(Some("conversation-1"));
    it.app.settle();
    assert!(it.tab(first).mode_switch().unwrap().enabled);

    // A second tab whose terminal went to the same conversation.
    let second = it.terminal(&OWN, &folder);
    it.submit(second);
    it.app.settle();
    let switch = it.tab(second).mode_switch().unwrap();
    assert!(!switch.enabled);
    assert!(switch.hint.unwrap().contains("Another tab"));
}

#[test]
fn the_new_side_waits_for_the_end_of_the_old_one() {
    if isolated("the_new_side_waits_for_the_end_of_the_old_one") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.mode_is("ask");
    it.talk(id, "hello", "conversation-1");
    CLOSE_TAKES.store(400, Ordering::SeqCst);
    it.toggle(id);
    let began = Instant::now();
    while began.elapsed() < Duration::from_millis(300) {
        it.app.render();
        assert_eq!(it.runs(), 0);
        assert!(!it.tab(id).mode_switch().unwrap().enabled);
    }
    it.wait(|it| it.shows_terminal(id));
    assert!(began.elapsed() >= Duration::from_millis(400));
}

#[test]
fn a_connection_that_failed_ends_before_the_terminal_starts() {
    if isolated("a_connection_that_failed_ends_before_the_terminal_starts") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.mode_is("ask");
    it.talk(id, "hello", "conversation-1");
    CLOSE_TAKES.store(400, Ordering::SeqCst);
    it.agent
        .say(Event::Activity(Activity::Ended(Reason::Ended.into())));
    it.app.render();
    it.toggle(id);
    while LIVE.load(Ordering::SeqCst) > 0 {
        it.app.render();
        // It may have ended while this frame was drawn.
        assert!(it.runs() == 0 || LIVE.load(Ordering::SeqCst) == 0);
    }
    it.wait(|it| it.shows_terminal(id));
}

#[test]
fn a_terminal_in_which_nothing_was_said_opens_a_new_conversation() {
    if isolated("a_terminal_in_which_nothing_was_said_opens_a_new_conversation") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let id = it.terminal(&LATE, &folder);
    it.submit(id);
    report(Some("empty"));
    it.app.render();
    it.toggle(id);
    it.answer(id, Reply::Trust);
    it.wait_opened(1);
    let opened = &it.agent.opened()[0];
    assert!(opened.conversation.is_none() && opened.options.is_empty());
}

#[test]
fn an_effort_that_a_service_keeps_asks_nothing() {
    if isolated("an_effort_that_a_service_keeps_asks_nothing") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&SERVICE, &folder);
    it.effort_is("high");
    it.talk(id, "hello", "conversation-1");
    it.toggle(id);
    it.wait(|it| it.shows_terminal(id));
}

#[test]
fn a_conversation_that_cannot_be_read_is_not_given_up() {
    if isolated("a_conversation_that_cannot_be_read_is_not_given_up") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let id = it.terminal(&LATE, &folder);
    it.submit(id);
    // Its length is not known, and it is not known to be empty.
    report(Some("conversation-1"));
    it.app.render();
    it.toggle(id);
    it.answer(id, Reply::Trust);
    it.wait_opened(1);
    let opened = &it.agent.opened()[0];
    let known = opened.conversation.as_ref().map(|id| id.as_str());
    assert_eq!(known, Some("conversation-1"));
}

#[test]
fn a_terminal_that_was_only_looked_at_gives_back_what_the_chat_had() {
    if isolated("a_terminal_that_was_only_looked_at_gives_back_what_the_chat_had") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&RECORDS, &folder);
    it.mode_is("plan");
    it.talk(id, "hello", "conversation-1");
    it.toggle(id);
    it.wait(|it| it.shows_terminal(id));
    report(Some("conversation-1"));
    it.toggle(id);
    it.wait_opened(2);
    let had = [
        (OptionKind::Model, "large".into()),
        (OptionKind::Permission, "plan".into()),
    ];
    assert_eq!(it.agent.opened()[1].options, had);

    // The user may have chosen another model in the terminal.
    it.greet(Some("conversation-1"));
    it.mode_is("plan");
    it.app.render();
    it.toggle(id);
    it.wait(|it| it.shows_terminal(id));
    it.submit(id);
    it.toggle(id);
    it.wait_opened(3);
    let ended_in = [(OptionKind::Permission, "ask".into())];
    assert_eq!(it.agent.opened()[2].options, ended_in);
}

#[test]
fn a_session_is_deleted_only_when_the_process_of_its_chat_is_gone() {
    if isolated("a_session_is_deleted_only_when_the_process_of_its_chat_is_gone") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.talk(id, "hello", "conversation-1");
    it.list(&folder, &[(SessionProgram::Claude, "conversation-1")], &[]);
    CLOSE_TAKES.store(400, Ordering::SeqCst);
    assert!(it.app.model.screen_ask_delete_session(0));
    it.app.model.screen_answer_delete_session(true);
    let rows = |it: &Fixture| it.app.model.screen_sessions().unwrap().len();
    while LIVE.load(Ordering::SeqCst) > 0 {
        assert_eq!(rows(&it), 1);
        it.app.render();
    }
    it.wait(|it| rows(it) == 0);
}

// ---- What the user does in the chat ----

#[test]
fn the_tab_carries_out_what_the_user_does_in_the_chat() {
    if isolated("the_tab_carries_out_what_the_user_does_in_the_chat") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    fs::write(folder.join("notes.txt"), "one\ntwo\nthree\n").unwrap();
    let id = it.chat(&OWN, &folder);
    it.agent.say(Event::Options(vec![AgentOption::new(
        OptionKind::Model,
        Some("large".into()),
        vec![
            OptionValue::new("large", "Large"),
            OptionValue::new("small", "Small"),
        ],
    )]));
    it.begin_answer(id, "hello", "conversation-1");

    // Two messages wait; one is taken back and one goes now.
    it.send(id, "second");
    it.send(id, "third");
    let queue: Vec<_> = it.tab(id).conversation().unwrap().queue().to_vec();
    assert_eq!((queue.len(), it.prompts().len()), (2, 1));
    it.act(id, ChatIntent::RemoveQueued(queue[0].id()));
    it.act(id, ChatIntent::Stop);
    it.agent
        .say(Event::Activity(Activity::Idle(Outcome::Stopped)));
    it.app.settle();
    assert_eq!(it.prompts().len(), 1, "stopping holds the queue");
    it.act(id, ChatIntent::SendQueued(queue[1].id()));
    let prompts = it.prompts();
    let Action::Prompt { prompt, .. } = &prompts[1] else {
        unreachable!()
    };
    assert_eq!(&*prompt.text, "third");

    it.agent.say(Event::History {
        parent: None,
        items: Vec::new(),
        more: true,
    });
    let mut task = Task::new("task-1", TaskKind::Command("npm run dev".into()), "server");
    task.can_stop = true;
    it.agent.say(Event::Task(task));
    it.agent.say(Event::Request(Request::new(
        "request-1",
        RequestKind::Unknown {
            name: "something".into(),
            choices: vec![Choice::new("no", Effect::Refuse, Lasts::Once)],
        },
    )));
    it.app.render();
    let ticket = it.tab(id).conversation().unwrap().requests()[0].ticket();
    let answer = Answer::Choice {
        choice: "no".into(),
        reason: None,
    };
    it.act(
        id,
        ChatIntent::Answer {
            ticket,
            answer: answer.clone(),
        },
    );
    it.act(
        id,
        ChatIntent::SetOption {
            option: OptionKind::Model,
            value: "small".into(),
        },
    );
    it.act(
        id,
        ChatIntent::FollowTask {
            task: "task-1".into(),
            open: true,
        },
    );
    it.act(id, ChatIntent::StopTask("task-1".into()));
    it.act(id, ChatIntent::LoadOlder { parent: None });
    let taken = it.agent.taken();
    for expected in [
        Action::Stop,
        Action::Answer {
            request: "request-1".into(),
            answer,
        },
        Action::SetOption {
            option: OptionKind::Model,
            value: "small".into(),
        },
        Action::Follow {
            task: "task-1".into(),
            open: true,
        },
        Action::StopTask("task-1".into()),
        Action::LoadOlder { parent: None },
    ] {
        assert!(taken.contains(&expected), "{expected:?} is missing");
    }

    it.act(
        id,
        ChatIntent::OpenFile {
            path: "notes.txt".into(),
            line: Some(3),
        },
    );
    it.wait(|it| {
        it.app.explorer(id).preview_path() == Some(folder.join("notes.txt").as_path())
            && it.app.explorer(id).preview_document().is_some()
    });
    it.act(id, ChatIntent::OpenLink("https://example.com/".to_owned()));
    assert!(it.tab(id).url_card().is_some());
    // An image that is no file opens over the chat too.
    let bitmap = {
        let mut file = b"BM".to_vec();
        file.extend(58_u32.to_le_bytes());
        file.extend([0; 4]);
        file.extend(54_u32.to_le_bytes());
        file.extend(40_u32.to_le_bytes());
        file.extend([1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 24, 0]);
        file.resize(58, 0);
        file
    };
    it.act(
        id,
        ChatIntent::OpenImage(Image {
            source: ImageSource::Data {
                media_type: "image/bmp".into(),
                bytes: bitmap.into(),
            },
            name: Some("screen.bmp".into()),
        }),
    );
    it.wait(|it| {
        it.app
            .explorer(id)
            .media()
            .is_some_and(|it| !it.is_loading())
    });
    assert_eq!(it.tab(id).left_surface(), LeftSurface::Preview);
}

// ---- CV-11 ----

#[test]
fn nothing_runs_in_a_new_folder_before_the_user_trusts_it() {
    if isolated("nothing_runs_in_a_new_folder_before_the_user_trusts_it") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let store = it.store();
    store.set_tab_mode(TabMode::Chat).unwrap();
    it.app
        .model
        .set_tab_modes(TabModes::stored(Some(store.clone())));
    let folder = it.folder("plain");
    it.launch(&OWN, &folder);
    it.app.model.ensure_workbench();
    let id = it.app.model.active_workspace_id().unwrap();
    it.app.settle();
    assert_eq!(it.title(id), "Do you trust this folder?");
    assert!(it.text(id).contains(&*folder.to_string_lossy()));
    assert_eq!((it.runs(), it.agent.opened().len()), (0, 0));

    // Refusing leaves the terminal, and does not change how agents open.
    it.answer(id, Reply::UseTerminal);
    it.wait(|it| it.shows_terminal(id));
    assert!(it.agent.opened().is_empty());
    assert_eq!(store.tab_mode(), Some(TabMode::Chat));

    // Trust lasts, for every agent and folder below, but not for a clone there.
    let below = it.folder("plain/below");
    it.chat(&OWN, &folder);
    it.launch(&SERVICE, &below);
    it.app.model.ensure_workbench();
    let id = it.app.model.active_workspace_id().unwrap();
    assert_eq!(it.title(id), "");
    let clone = it.folder("plain/clone");
    fs::create_dir(clone.join(".git")).unwrap();
    it.app
        .model
        .set_tab_modes(TabModes::stored(Some(store.clone())));
    it.launch(&OWN, &clone);
    it.app.model.ensure_workbench();
    let id = it.app.model.active_workspace_id().unwrap();
    assert_eq!(it.title(id), "Do you trust this repository?");
}

#[test]
fn trust_in_the_home_folder_covers_it_alone_and_ends_with_made() {
    if isolated("trust_in_the_home_folder_covers_it_alone_and_ends_with_made") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let store = it.store();
    store.set_tab_mode(TabMode::Chat).unwrap();
    it.app
        .model
        .set_tab_modes(TabModes::stored(Some(store.clone())));
    let home = it.home.clone();
    let asks = |it: &mut Fixture, folder: &Path| {
        it.launch(&OWN, folder);
        it.app.model.ensure_workbench();
        let id = it.app.model.active_workspace_id().unwrap();
        let asks = it.title(id) == "Do you trust this folder?";
        (id, asks)
    };
    let (id, asked) = asks(&mut it, &home);
    assert!(asked);
    it.answer(id, Reply::Trust);
    assert!(!asks(&mut it, &home).1);
    let below = it.folder("below");
    assert!(asks(&mut it, &below).1);
    it.app.model.set_tab_modes(TabModes::stored(Some(store)));
    assert!(asks(&mut it, &home).1, "after a restart");
}

#[test]
fn a_conversation_that_moves_to_another_folder_asks_before_the_next_message() {
    if isolated("a_conversation_that_moves_to_another_folder_asks_before_the_next_message") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let other = it.folder("other");
    let id = it.chat(&OWN, &folder);
    it.talk(id, "hello", "conversation-1");
    it.agent.say(Event::Directory(other.clone().into()));
    it.app.settle();
    assert_eq!(it.title(id), "");
    it.send(id, "next");
    assert!(it.text(id).contains(&*other.to_string_lossy()));
    assert_eq!(it.prompts().len(), 1);
    it.answer(id, Reply::NotNow);
    it.app.settle();
    assert_eq!((it.prompts().len(), it.title(id).as_str()), (1, ""));
    it.send(id, "again");
    it.answer(id, Reply::Trust);
    assert_eq!(it.prompts().len(), 2);
}

// ---- CV-12 ----

#[test]
fn an_old_version_and_a_missing_sign_in_lead_to_the_terminal() {
    if isolated("an_old_version_and_a_missing_sign_in_lead_to_the_terminal") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    it.launch(&OWN, &folder);
    it.app.model.ensure_workbench();
    let id = it.app.model.active_workspace_id().unwrap();
    let before = it.tab(id).diagnostics_snapshot().to_text();
    assert!(before.contains("scripted chat: not opened yet"), "{before}");
    it.answer(id, Reply::Trust);
    it.agent
        .say(Event::Activity(Activity::Ended(Reason::SignedOut.into())));
    it.app.settle();
    assert_eq!(it.title(id), "Scripted is not signed in");
    assert_eq!(it.offers(id)[0], Reply::UseTerminal);

    it.answer(id, Reply::TryAgain);
    it.wait_opened(2);
    it.agent.say(Event::Activity(Activity::Ended(
        Reason::TooOld {
            needed: "2.0",
            installed: "1.0".into(),
        }
        .into(),
    )));
    it.app.settle();
    let text = it.text(id);
    assert!(text.contains("2.0") && text.contains("1.0"), "{text}");
    let report = it.tab(id).diagnostics_snapshot().to_text();
    assert!(
        report.contains("scripted chat: unavailable: the installed agent is too old for the chat"),
        "{report}"
    );
    it.answer(id, Reply::UseTerminal);
    it.wait(|it| it.shows_terminal(id));
    assert!(it.arguments().is_empty());
}

// ---- CV-14 ----

#[test]
fn no_content_of_a_conversation_reaches_a_file_or_a_report() {
    if isolated("no_content_of_a_conversation_reaches_a_file_or_a_report") {
        return;
    }
    const MARKER: &str = "MARKER-51c7";
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.mode_is("ask");
    it.agent.say(Event::Title(MARKER.into()));
    it.talk(id, MARKER, "conversation-1");
    // A call, a question of the agent, and a message that waits.
    it.begin_answer(id, MARKER, "conversation-1");
    it.agent.say(Event::Activity(Activity::Working));
    it.agent.say(Event::Item(Item::new(
        MARKER,
        ItemKind::Unknown(Unknown {
            name: MARKER.into(),
        }),
        ItemState::Running,
    )));
    let refuse = Choice::new(MARKER, Effect::Refuse, Lasts::Once);
    it.agent.say(Event::Request(Request::new(
        MARKER,
        RequestKind::Permission(Permission {
            subjects: vec![Subject::Command {
                command: MARKER.into(),
                directory: None,
            }],
            reason: Some(MARKER.into()),
            incomplete: None,
            choices: vec![refuse],
        }),
    )));
    it.app.render();
    it.send(id, MARKER);
    it.app.settle();
    let report = it.tab(id).sanitized_diagnostics_text();
    assert!(report.contains("available (9.9.9)"), "{report}");
    assert!(!report.contains(MARKER), "{report}");
    // A program that is killed now leaves these files and writes no more.
    no_file_holds(&it.home, MARKER);
    it.agent
        .say(Event::Activity(Activity::Ended(ChatError::with_detail(
            Reason::Ended,
            MARKER,
        ))));
    it.app.settle();
    let tab = it.tab(id);
    for report in [
        tab.sanitized_diagnostics_text(),
        tab.smoke_summary(),
        format!("{tab:?}"),
    ] {
        assert!(!report.contains(MARKER), "{report}");
    }
    it.app.model.shutdown();
    no_file_holds(&it.home, MARKER);
}

#[track_caller]
fn no_file_holds(home: &Path, marker: &str) {
    let mut folders = vec![home.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let kind = fs::symlink_metadata(&path).unwrap();
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() {
                let content = fs::read(&path).unwrap();
                let content = String::from_utf8_lossy(&content);
                assert!(!content.contains(marker), "{}", path.display());
            }
        }
    }
}

// ---- CV-15 ----

#[test]
fn status_name_and_explorer_follow_the_connection() {
    if isolated("status_name_and_explorer_follow_the_connection") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let other = it.folder("worktree");
    let id = it.chat(&OWN, &folder);
    let summary = |it: &Fixture| workspace_tab_summaries(&it.app.model).remove(0);
    assert_eq!(summary(&it).label, "Scripted");
    assert_eq!(summary(&it).dot, Some(SessionActivity::Idle));
    it.begin_answer(id, "hello", "conversation-1");
    assert_eq!(summary(&it).dot, Some(SessionActivity::Busy));
    it.agent.say(Event::Request(Request::new(
        "request-1",
        RequestKind::Unknown {
            name: "something".into(),
            choices: Vec::new(),
        },
    )));
    it.agent.say(Event::Title("Parser".into()));
    it.agent.say(Event::Directory(other.clone().into()));
    it.app.render();
    assert_eq!(summary(&it).dot, Some(SessionActivity::Attention));
    assert_eq!(summary(&it).label, "Parser");
    it.wait(|it| it.tab(id).explorer_root() == Some(other.as_path()));
}

#[test]
fn a_hidden_tab_receives_without_drawing() {
    if isolated("a_hidden_tab_receives_without_drawing") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.begin_answer(id, "hello", "conversation-1");
    let shell = it.app.open_workspace(&folder);
    it.app.wait_ready(shell);
    let painted = it.tab(id).paint_count();
    it.agent
        .say(Event::Activity(Activity::Idle(Outcome::Completed)));
    it.app.settle();
    assert!(!it.tab(id).conversation().unwrap().is_working());
    assert_eq!(it.tab(id).paint_count(), painted);
}

#[test]
fn quitting_ends_what_works_in_the_background_and_does_not_wait_long() {
    if isolated("quitting_ends_what_works_in_the_background_and_does_not_wait_long") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.begin_answer(id, "hello", "conversation-1");
    CLOSE_TAKES.store(2500, Ordering::SeqCst);
    assert!(it.app.model.close_workspace(id));
    it.app.render();
    assert_eq!(LIVE.load(Ordering::SeqCst), 1, "it works on");
    let began = Instant::now();
    it.app.model.shutdown();
    assert_eq!(LIVE.load(Ordering::SeqCst), 0);
    assert_eq!(UNREAD.load(Ordering::SeqCst), 0);
    assert!(began.elapsed() < Duration::from_secs(5));
}

/// An agent asks for permission.
fn asks(it: &Fixture) {
    it.agent.say(Event::Request(Request::new(
        "request-1",
        RequestKind::Unknown {
            name: "something".into(),
            choices: Vec::new(),
        },
    )));
}

#[test]
fn quitting_leaves_an_answer_to_an_agent_that_finishes_alone() {
    if isolated("quitting_leaves_an_answer_to_an_agent_that_finishes_alone") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&RECORDS, &folder);
    it.agent.say(Event::Opened(Opened {
        conversation: None,
        version: Some("9.9.9".into()),
        capabilities: Capabilities {
            prompt_during_answer: true,
            ..Capabilities::default()
        },
    }));
    it.begin_answer(id, "hello", "conversation-1");
    it.agent.say(Event::Activity(Activity::Working));
    it.app.render();
    it.send(id, "and then this");
    assert_eq!(it.prompts().len(), 1, "it waits for the end of the answer");
    FINISHES_ALONE.store(true, Ordering::SeqCst);
    CLOSE_TAKES.store(200, Ordering::SeqCst);
    it.app.model.shutdown();
    assert_eq!(LEFT.load(Ordering::SeqCst), 1);
    assert_eq!(UNREAD.load(Ordering::SeqCst), 0, "it was left, not lost");
    assert_eq!(LIVE.load(Ordering::SeqCst), 0);
    assert_eq!(it.prompts().len(), 2, "what waited went to the agent");
    assert!(!it.agent.taken().contains(&Action::Stop));
    assert!(GONE_ON.lock().unwrap().is_empty());
}

/// A chat at work in a folder that the user has not trusted, with a message
/// that waits.
fn works_elsewhere(it: &mut Fixture) -> WorkspaceId {
    let folder = it.folder("project");
    let other = it.folder("other");
    let id = it.chat(&RECORDS, &folder);
    it.begin_answer(id, "hello", "conversation-1");
    it.agent.say(Event::Activity(Activity::Working));
    it.app.render();
    it.send(id, "and then this");
    it.agent.say(Event::Directory(other.into()));
    it.app.settle();
    assert_eq!(it.prompts().len(), 1);
    FINISHES_ALONE.store(true, Ordering::SeqCst);
    id
}

#[test]
fn quitting_sends_no_message_to_a_folder_that_is_not_trusted() {
    if isolated("quitting_sends_no_message_to_a_folder_that_is_not_trusted") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    works_elsewhere(&mut it);
    it.app.model.shutdown();
    assert_eq!(LEFT.load(Ordering::SeqCst), 1, "the answer goes on");
    assert_eq!(it.prompts().len(), 1);
}

#[test]
fn quitting_starts_nothing_in_a_folder_that_is_not_trusted() {
    if isolated("quitting_starts_nothing_in_a_folder_that_is_not_trusted") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    works_elsewhere(&mut it);
    asks(&it);
    it.app.render();
    it.app.model.shutdown();
    assert_eq!(LEFT.load(Ordering::SeqCst), 0);
    assert_eq!(it.prompts().len(), 1);
    assert!(GONE_ON.lock().unwrap().is_empty());
}

#[test]
fn quitting_takes_what_a_switch_brings_to_the_background() {
    if isolated("quitting_takes_what_a_switch_brings_to_the_background") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&RECORDS, &folder);
    it.begin_answer(id, "hello", "conversation-1");
    it.agent.say(Event::Activity(Activity::Working));
    it.app.render();
    it.toggle(id);
    it.wait(|it| it.shows_terminal(id));
    // The terminal has not said yet that it works.
    it.app.model.shutdown();
    let gone_on = GONE_ON.lock().unwrap();
    let [work] = gone_on.as_slice() else {
        panic!("{} went on", gone_on.len());
    };
    assert_eq!(work.conversation, "conversation-1");
    assert!(work.message.starts_with("Continue where you left off."));
}

#[test]
fn quitting_ends_a_chat_at_rest() {
    if isolated("quitting_ends_a_chat_at_rest") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&RECORDS, &folder);
    it.talk(id, "hello", "conversation-1");
    FINISHES_ALONE.store(true, Ordering::SeqCst);
    it.app.model.shutdown();
    assert_eq!(LEFT.load(Ordering::SeqCst), 0);
    assert_eq!(LIVE.load(Ordering::SeqCst), 0);
    assert!(GONE_ON.lock().unwrap().is_empty());
}

#[test]
fn quitting_takes_a_chat_that_waits_for_the_user_to_the_background() {
    if isolated("quitting_takes_a_chat_that_waits_for_the_user_to_the_background") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&RECORDS, &folder);
    it.mode_is("ask");
    it.begin_answer(id, "hello", "conversation-1");
    it.send(id, "and then this");
    asks(&it);
    it.app.render();
    FINISHES_ALONE.store(true, Ordering::SeqCst);
    it.app.model.shutdown();
    assert_eq!(
        LEFT.load(Ordering::SeqCst),
        0,
        "it would have nobody to ask"
    );
    assert_eq!(LIVE.load(Ordering::SeqCst), 0);
    let gone_on = GONE_ON.lock().unwrap();
    let [work] = gone_on.as_slice() else {
        panic!("{} went on", gone_on.len());
    };
    assert_eq!(work.conversation, "conversation-1");
    assert_eq!(work.folder, folder);
    assert!(work
        .options
        .contains(&(OptionKind::Permission, "ask".into())));
    let told = &work.message;
    assert!(told.contains("Closing Made interrupted you"), "{told}");
    assert!(told.ends_with("and then this"), "{told}");
}

#[test]
fn quitting_takes_a_working_interface_to_the_background_in_its_permission_mode() {
    if isolated("quitting_takes_a_working_interface_to_the_background_in_its_permission_mode") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let id = it.terminal(&RECORDS, &folder);
    it.submit(id);
    report(Some("conversation-1"));
    dot(SessionActivity::Busy);
    *RECORDED.lock().unwrap() = Some("edits".into());
    it.app.render();
    it.app.model.shutdown();
    let gone_on = GONE_ON.lock().unwrap();
    let [work] = gone_on.as_slice() else {
        panic!("{} went on", gone_on.len());
    };
    assert_eq!(work.conversation, "conversation-1");
    assert_eq!(work.options, [(OptionKind::Permission, "edits".into())]);
    let began = work.began.as_ref().unwrap();
    assert!(began.at <= std::time::SystemTime::now());
    assert!(work.message.starts_with("Continue where you left off."));
}

#[test]
fn quitting_takes_the_interface_behind_a_chat_to_the_background() {
    if isolated("quitting_takes_the_interface_behind_a_chat_to_the_background") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let id = behind(&mut it);
    it.send(id, "next");
    it.app.model.shutdown();
    let gone_on = GONE_ON.lock().unwrap();
    let [work] = gone_on.as_slice() else {
        panic!("{} went on", gone_on.len());
    };
    assert_eq!(work.conversation, "conversation-1");
    // It ended by itself and wrote down no change.
    assert_eq!(work.options, [(OptionKind::Permission, "as before".into())]);
    let told = &work.message;
    assert!(told.contains("interrupted you"), "{told}");
    assert!(told.ends_with("next"), "{told}");
}

#[test]
fn quitting_ends_an_interface_at_rest() {
    if isolated("quitting_ends_an_interface_at_rest") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let id = it.terminal(&RECORDS, &folder);
    it.submit(id);
    report(Some("conversation-1"));
    dot(SessionActivity::Idle);
    it.app.render();
    it.app.model.shutdown();
    assert!(GONE_ON.lock().unwrap().is_empty());
}

#[test]
fn a_closed_tab_works_on_and_comes_back_with_its_conversation() {
    if isolated("a_closed_tab_works_on_and_comes_back_with_its_conversation") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.begin_answer(id, "hello", "conversation-1");
    assert!(it.app.model.close_workspace(id));
    it.app.render();
    assert!(it.app.model.tab_slots().is_empty());
    assert_eq!(LIVE.load(Ordering::SeqCst), 1, "it works on");
    assert!(!it.agent.taken().contains(&Action::Stop));

    it.list(&folder, &[(SessionProgram::Claude, "conversation-1")], &[]);
    it.open("conversation-1");
    it.app.render();
    assert_eq!(it.app.model.active_workspace_id(), Some(id));
    assert_eq!(it.app.model.tab_slots().len(), 1);
    assert_eq!(it.agent.opened().len(), 1, "the same connection");

    // One that has finished ends by itself.
    assert!(it.app.model.close_workspace(id));
    it.app.render();
    it.agent
        .say(Event::Activity(Activity::Idle(Outcome::Completed)));
    it.wait(|it| it.app.model.workspace_count() == 0);
}

#[test]
fn a_working_tab_with_unsaved_edits_asks_about_them_and_then_works_on() {
    if isolated("a_working_tab_with_unsaved_edits_asks_about_them_and_then_works_on") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    fs::write(folder.join("a.txt"), "alpha\n").unwrap();
    let id = it.chat(&OWN, &folder);
    it.begin_answer(id, "hello", "conversation-1");
    it.app.pump_until(|app| app.explorer(id).is_root_ready());
    let row = it.app.explorer(id).row_widget_id(0);
    it.app.click(row);
    it.app
        .pump_until(|app| app.explorer(id).preview_document().is_some());
    let editor = it.app.explorer(id).editor_id();
    it.app.ctx.memory_mut(|memory| memory.request_focus(editor));
    it.app.settle();
    it.app
        .render_events(vec![egui::Event::Text("one".to_owned())]);
    it.app.settle();
    assert!(it.tab(id).has_unsaved_edits());

    let pane = it.tab(id).pane_id().to_owned();
    for (answer, tabs) in [("cancel", 1), ("dont-save", 0)] {
        assert!(!it.app.model.close_workspace(id));
        it.app.settle();
        it.app.click(file_prompt_action_id(&pane, answer));
        it.app.settle();
        assert_eq!(it.app.model.tab_slots().len(), tabs, "{answer}");
        assert_eq!(it.app.model.workspace_count(), 1, "{answer}");
    }
    assert!(it.tab(id).works());
    assert_eq!(fs::read(folder.join("a.txt")).unwrap(), b"alpha\n");
}

#[test]
fn a_tab_in_the_background_comes_back_before_its_conversation_has_a_name() {
    if isolated("a_tab_in_the_background_comes_back_before_its_conversation_has_a_name") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let id = it.terminal(&OWN, &folder);
    report(None);
    dot(SessionActivity::Attention);
    it.app.render();
    assert!(it.app.model.close_workspace(id));
    it.app.render();
    assert!(it.app.model.tab_slots().is_empty());

    it.list(&folder, &[], &[]);
    it.app.settle();
    let sessions = it.app.model.screen_sessions().expect("the screen");
    assert_eq!(sessions.len(), 1);
    let row = sessions.row(0).unwrap();
    assert_eq!(row.status_word(), Some("Needs attention"));
    assert!(row.in_background());
    assert!(!row.can_delete(), "it has no name to delete it by");
    it.app.model.screen_open_session(0);
    it.app.render();
    assert_eq!(it.app.model.active_workspace_id(), Some(id));
    assert_eq!(it.app.model.tab_slots().len(), 1);
}

#[test]
fn a_failed_terminal_that_is_shown_is_not_at_work() {
    if isolated("a_failed_terminal_that_is_shown_is_not_at_work") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.begin_answer(id, "hello", "conversation-1");
    fs::write(it.home.join("broken"), "").unwrap();
    it.toggle(id);
    it.wait(|it| it.title(id).contains("did not open"));
    it.answer(id, Reply::ShowTerminal);
    it.app.settle();
    assert!(!it.tab(id).works());
}

// ---- CV-16 ----

/// *Branch*, and *The origin of a branch is kept*.
#[test]
fn a_branch_opens_as_a_chat_in_a_tab_of_its_own_and_keeps_its_origin() {
    if isolated("a_branch_opens_as_a_chat_in_a_tab_of_its_own_and_keeps_its_origin") {
        return;
    }
    let options = || AppOptions::new().with_compatible_tuis([&LATE as _]);
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let store = || Some(PreferenceStore::new(home.join("preferences")));
    let modes = TabModes::stored(store());
    let mut it = Fixture::with(modes, (1200.0, 800.0), options(), LATE_LIST);
    it.store().set_tab_mode(TabMode::Terminal).unwrap();
    it.app.model.set_tab_modes(TabModes::stored(store()));
    let folder = it.folder("project");
    let first = it.terminal(&LATE, &folder);
    it.toggle(first);
    it.answer(first, Reply::Trust);
    it.wait_opened(1);
    it.agent.say(Event::Opened(Opened {
        conversation: None,
        version: Some("9.9.9".into()),
        capabilities: Capabilities {
            own: made_chat::OwnFunctions {
                branch: Some(Branching {
                    before_message: false,
                }),
                ..Default::default()
            },
            ..Capabilities::default()
        },
    }));
    it.agent.say(Event::Activity(Activity::Idle(Outcome::None)));
    it.app.render();
    it.talk(first, "hello", "conversation-1");
    it.mode_is("ask");
    it.app.render();

    let branch = ChatIntent::Branch {
        before: None,
        name: Some("Other way".into()),
    };
    it.act(first, branch);
    let of = BranchOf {
        conversation: "conversation-1".into(),
        until: Some("entry-7".into()),
        name: Some("Other way".into()),
    };
    it.agent.say(Event::Branched(Ok(Branch {
        conversation: "conversation-2".into(),
        of: Some(of.clone()),
        message: Some(UserMessage {
            text: "hello once more".into(),
            ..UserMessage::default()
        }),
    })));
    it.wait(|it| it.app.model.workspace_count() == 2);
    it.wait_opened(2);
    let second = it.app.model.active_workspace_id().unwrap();
    assert_ne!(first, second);
    // A chat, though agents open in the terminal; the first tab stays.
    assert_eq!(it.tab(second).mode(), TabMode::Chat);
    assert_eq!(it.tab(first).mode(), TabMode::Chat);
    let opened = it.agent.opened().pop().unwrap();
    let named = opened.conversation.as_ref().map(|id| id.as_str());
    assert_eq!(named, Some("conversation-2"));
    assert_eq!(opened.branch.as_ref(), Some(&of));
    assert_eq!(opened.folder, folder);
    assert!(opened
        .options
        .contains(&(OptionKind::Permission, "ask".into())));
    it.greet(None);
    let shapes = drawn(&it.app.settle());
    assert!(
        shapes.iter().any(|text| text.contains("hello once more")),
        "{shapes:?}"
    );

    // The interface could not open it before its first message.
    let switch = it.tab(second).mode_switch().unwrap();
    assert!(!switch.enabled);
    let hint = switch.hint.unwrap();
    assert!(hint.contains("first message"), "{hint}");

    // Made begins again, and the branch opens from the list.
    for id in [first, second] {
        it.app.model.close_workspace(id);
    }
    drop(it);
    let kept = fs::read_to_string(home.join("preferences").join(CONVERSATIONS_FILE)).unwrap();
    assert!(kept.contains("entry-7") && !kept.contains("hello"));
    assert!(!kept.contains("Other way"), "the user wrote it");
    let mut it = Fixture::with(
        TabModes::stored(store()),
        (1200.0, 800.0),
        options(),
        LATE_LIST,
    );
    it.store().set_tab_mode(TabMode::Chat).unwrap();
    it.app.model.set_tab_modes(TabModes::stored(store()));
    let program = SessionProgram::Claude;
    it.list(&folder, &[(program, "conversation-2")], &[]);
    it.open("conversation-2");
    it.opened_tab();
    it.wait_opened(1);
    let opened = it.agent.opened().pop().unwrap();
    assert_eq!(opened.branch, Some(BranchOf { name: None, ..of }));
}

// ---- CV-17 ----

#[test]
fn the_artifacts_stand_left_of_the_switch_and_a_full_panel_takes_the_corner() {
    if isolated("the_artifacts_stand_left_of_the_switch_and_a_full_panel_takes_the_corner") {
        return;
    }
    for (width, height) in [(1280.0, 800.0), (720.0, 480.0)] {
        let mut it = Fixture::sized(TabModes::always(TabMode::Chat), width, height);
        let folder = it.folder("project");
        fs::write(folder.join("report.pdf"), "x").unwrap();
        let id = it.chat(&OWN, &folder);
        it.begin_answer(id, "[report](report.pdf)", "conversation-1");
        it.agent
            .say(Event::Activity(Activity::Idle(Outcome::Completed)));
        it.app.settle();
        let pane = it.tab(id).pane_id().to_owned();
        let artifacts = tab_mode_action_id(&pane, "artifacts");
        let switch = tab_mode_action_id(&pane, "switch");
        let rect = it.app.response(artifacts).rect;
        let beside = it.app.response(switch).rect;
        assert!(rect.right() <= beside.left() && beside.left() - rect.right() < 8.0);
        assert_eq!(rect.y_range(), beside.y_range());

        it.app.ctx.memory_mut(|it| it.request_focus(artifacts));
        it.app.render();
        it.app.render_events(vec![key(egui::Key::Enter)]);
        let texts = drawn(&it.app.settle());
        assert!(
            texts.iter().any(|text| text == "Pages and files"),
            "{texts:?}"
        );
        let covered = it.app.ctx.read_response(switch).is_none();
        assert_eq!(covered, height < 500.0);
        it.app.render_events(vec![key(egui::Key::Escape)]);
        let texts = drawn(&it.app.settle());
        assert!(!texts.iter().any(|text| text == "Pages and files"));
        assert!(it.app.ctx.read_response(switch).is_some());
    }
}

/// *Artifacts beside the terminal*, *New artifact in the terminal*.
#[test]
fn the_terminal_has_the_artifacts_of_its_conversation() {
    if isolated("the_terminal_has_the_artifacts_of_its_conversation") {
        return;
    }
    for (width, height) in [(1280.0, 800.0), (720.0, 480.0)] {
        let mut it = Fixture::sized(TabModes::always(TabMode::Terminal), width, height);
        let folder = it.folder("project");
        fs::write(folder.join("report.pdf"), "x").unwrap();
        fs::write(folder.join("other.pdf"), "x").unwrap();
        *FOUND.lock().unwrap() = Vec::new();
        *DOT.lock().unwrap() = None;
        report(None);
        let id = it.terminal(&OWN, &folder);
        it.submit(id);
        let pane = it.tab(id).pane_id().to_owned();
        let artifacts = tab_mode_action_id(&pane, "artifacts");
        report(Some("conversation-1"));
        it.app.settle();
        assert!(it.app.ctx.read_response(artifacts).is_none());

        // After each answer it looks again.
        let answer = |it: &mut Fixture, found: Vec<&'static str>| {
            *DOT.lock().unwrap() = Some(SessionActivity::Busy);
            it.app.settle();
            *FOUND.lock().unwrap() = found;
            *DOT.lock().unwrap() = Some(SessionActivity::Idle);
            let count = FOUND.lock().unwrap().len().to_string();
            let started = Instant::now();
            loop {
                let shown = drawn(&it.app.render());
                if it.app.ctx.read_response(artifacts).is_some() && shown.contains(&count) {
                    break;
                }
                assert!(started.elapsed() < Duration::from_secs(10), "{shown:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        answer(&mut it, vec!["report.pdf"]);
        answer(&mut it, vec!["report.pdf", "other.pdf"]);
        assert!(it.shows_terminal(id));

        it.app.ctx.memory_mut(|it| it.request_focus(artifacts));
        it.app.render();
        it.app.render_events(vec![key(egui::Key::Enter)]);
        let texts = drawn(&it.app.settle());
        assert!(
            texts.iter().any(|text| text == "Pages and files"),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text == "report.pdf"), "{texts:?}");
        it.app.render_events(vec![key(egui::Key::Escape)]);
        let texts = drawn(&it.app.settle());
        assert!(!texts.iter().any(|text| text == "Pages and files"));
        // The terminal echoes the keys that the program gets.
        std::thread::sleep(Duration::from_millis(100));
        it.app.settle();
        let screen = it.tab(id).terminal().unwrap().painted_text();
        assert!(screen.contains("ready"), "{screen}");
        assert!(!screen.contains("^["), "the program got no key: {screen}");
        let terminal = it.tab(id).terminal().and_then(|it| it.focus_id());
        assert!(terminal.is_some());
        assert_eq!(it.app.ctx.memory(egui::Memory::focused), terminal);

        // The chat has its own.
        report(Some("conversation-1"));
        it.toggle(id);
        it.answer(id, Reply::Trust);
        it.wait_opened(1);
        it.app.settle();
        assert!(it.app.ctx.read_response(artifacts).is_none());
    }
}

// ---- Drawing ----

#[test]
fn the_switch_stands_left_of_the_globe_and_works_with_the_keyboard() {
    if isolated("the_switch_stands_left_of_the_globe_and_works_with_the_keyboard") {
        return;
    }
    for (width, height) in [(1280.0, 800.0), (720.0, 480.0)] {
        let mut it = Fixture::sized(TabModes::always(TabMode::Chat), width, height);
        let folder = it.folder("project");
        let id = it.chat(&OWN, &folder);
        it.begin_answer(id, "hello", "conversation-1");
        it.app.settle();
        let pane = it.tab(id).pane_id().to_owned();
        let switch = tab_mode_action_id(&pane, "switch");
        let rect = it.app.response(switch).rect;
        assert!(it.app.ctx.content_rect().contains_rect(rect));
        let globe = egui::Id::unique(("made-browser", pane.as_str(), "open".to_owned()));
        if let Some(globe) = it.app.ctx.read_response(globe) {
            assert!(rect.right() <= globe.rect.left());
            assert!(globe.rect.left() - rect.right() < 8.0);
        }

        it.app.ctx.memory_mut(|it| it.request_focus(switch));
        it.app.render();
        it.app.render_events(vec![key(egui::Key::Enter)]);
        it.app.settle();
        it.wait(|it| it.shows_terminal(id));

        // The only question has the keyboard, and all of its answers fit.
        let mut it = Fixture::sized(TabModes::always(TabMode::Terminal), width, height);
        let folder = it.folder("project");
        let id = it.terminal(&OWN, &folder);
        it.submit(id);
        report(Some("conversation-1"));
        it.app.render();
        let pane = it.tab(id).pane_id().to_owned();
        it.toggle(id);
        it.app.settle();
        assert!(it.title(id).starts_with("Do you trust"));
        let actions = ["trust", "stay"];
        for action in actions {
            let answer = it.app.response(tab_mode_action_id(&pane, action));
            assert!(it.app.ctx.content_rect().contains_rect(answer.rect));
        }
        let first = tab_mode_action_id(&pane, actions[0]);
        assert_eq!(it.app.ctx.memory(|it| it.focused()), Some(first));
        it.app.render_events(vec![key(egui::Key::Escape)]);
        it.app.settle();
        assert_eq!(it.title(id), "");
        assert_eq!(it.tab(id).mode(), TabMode::Terminal);
    }
}

// ---- A switch in the middle of work ----

fn dot(activity: SessionActivity) {
    *DOT.lock().unwrap() = Some(activity);
}

/// What the connection reports that reads along.
fn along(it: &Fixture) {
    it.agent.say(Event::Opened(Opened {
        conversation: Some("conversation-1".into()),
        version: None,
        capabilities: Capabilities::default(),
    }));
    it.agent.say(Event::Activity(Activity::Working));
}

/// A chat with its interface at work behind it.
fn behind(it: &mut Fixture) -> WorkspaceId {
    let folder = it.folder("project");
    let id = it.terminal(&RECORDS, &folder);
    it.submit(id);
    report(Some("conversation-1"));
    dot(SessionActivity::Busy);
    it.app.render();
    it.toggle(id);
    it.answer(id, Reply::Trust);
    it.app.render();
    along(it);
    it.app.settle();
    assert_eq!(it.tab(id).mode(), TabMode::Chat);
    id
}

fn states(it: &Fixture, id: WorkspaceId) -> Vec<QueuedState> {
    let queue = it.tab(id).conversation().unwrap().queue().iter();
    queue.map(|queued| queued.state().clone()).collect()
}

fn pump(it: &mut Fixture, millis: u64) {
    let end = Instant::now() + Duration::from_millis(millis);
    while Instant::now() < end {
        it.app.render();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// `wait`, for a chat that reads along beside its interface.
fn await_that(it: &mut Fixture, done: impl Fn(&Fixture) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(it) {
        it.app.render();
        assert!(Instant::now() < deadline, "it did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn first_prompt(it: &Fixture) -> String {
    let Action::Prompt { prompt, .. } = &it.prompts()[0] else {
        unreachable!()
    };
    prompt.text.as_str().to_owned()
}

#[test]
fn work_that_a_switch_takes_along_goes_on_without_the_tab() {
    if isolated("work_that_a_switch_takes_along_goes_on_without_the_tab") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.begin_answer(id, "hello", "conversation-1");
    it.send(id, "queued");
    CLOSE_TAKES.store(500, Ordering::SeqCst);
    it.toggle(id);
    it.app.render();
    assert!(it.app.model.close_workspace(id));
    assert_eq!(it.app.model.background_workspaces().count(), 1);
    it.wait(|it| it.shows_terminal(id));
    // Its interface has not reported yet.
    assert!(it.tab(id).works());
    report(Some("conversation-1"));
    dot(SessionActivity::Busy);
    it.app.render();
    dot(SessionActivity::Idle);
    it.app.render();
    assert!(!it.tab(id).works());
}

#[test]
fn a_tab_at_rest_ends_when_it_closes_during_a_switch() {
    if isolated("a_tab_at_rest_ends_when_it_closes_during_a_switch") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.talk(id, "hello", "conversation-1");
    CLOSE_TAKES.store(200, Ordering::SeqCst);
    it.toggle(id);
    it.app.render();
    assert!(it.app.model.close_workspace(id));
    assert_eq!(it.app.model.workspace_count(), 0);
}

#[test]
fn a_background_tab_waits_for_a_slow_hand_over() {
    if isolated("a_background_tab_waits_for_a_slow_hand_over") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let id = behind(&mut it);
    it.send(id, "next");
    assert!(it.app.model.close_workspace(id));
    it.app.render();
    dot(SessionActivity::Idle);
    pump(&mut it, 7_500);
    assert_eq!(it.app.model.workspace_count(), 1);
    it.greet(Some("conversation-1"));
    it.wait(|it| it.prompts().len() == 1);
}

#[test]
fn a_message_goes_after_the_user_answered_in_the_terminal() {
    if isolated("a_message_goes_after_the_user_answered_in_the_terminal") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let id = behind(&mut it);
    it.send(id, "next");
    dot(SessionActivity::Attention);
    it.app.render();
    it.answer(id, Reply::AnswerThere);
    it.app.settle();
    let told = it.tab(id).notice().unwrap_or_default();
    assert!(told.contains("1 message"), "{told}");
    dot(SessionActivity::Busy);
    it.app.render();
    it.toggle(id);
    it.app.render();
    along(&it);
    it.app.settle();
    assert_eq!(states(&it, id), [QueuedState::Waiting]);
    dot(SessionActivity::Idle);
    await_that(&mut it, |it| it.agent.opened().len() == 3);
    it.greet(Some("conversation-1"));
    it.wait(|it| it.prompts().len() == 1);
}

#[test]
fn a_terminal_that_does_not_open_loses_no_message() {
    if isolated("a_terminal_that_does_not_open_loses_no_message") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.begin_answer(id, "hello", "conversation-1");
    it.send(id, "my long message");
    fs::write(it.home.join("broken"), "").unwrap();
    it.toggle(id);
    it.wait(|it| it.title(id).contains("did not open"));
    assert!(!it.tab(id).works());
    it.answer(id, Reply::UseChat);
    it.wait_opened(2);
    it.greet(Some("conversation-1"));
    it.wait(|it| it.prompts().len() == 2);
    let Some(Action::Prompt { prompt, .. }) = it.prompts().pop() else {
        unreachable!()
    };
    let text = prompt.text.as_str();
    assert!(text.starts_with("Continue where"), "{text}");
    assert!(text.contains("my long message"), "{text}");
}

#[test]
fn trying_the_terminal_again_tells_it_to_go_on() {
    if isolated("trying_the_terminal_again_tells_it_to_go_on") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.begin_answer(id, "hello", "conversation-1");
    it.send(id, "my long message");
    fs::write(it.home.join("broken"), "").unwrap();
    it.toggle(id);
    it.wait(|it| it.title(id).contains("did not open"));
    fs::remove_file(it.home.join("broken")).unwrap();
    it.answer(id, Reply::TryAgain);
    it.wait(|it| it.shows_terminal(id));
    let told = it.arguments().join("\n");
    assert!(told.contains("my long message"), "{told}");
}

#[test]
fn a_chat_that_does_not_open_leaves_the_work_to_the_terminal() {
    if isolated("a_chat_that_does_not_open_leaves_the_work_to_the_terminal") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let id = it.terminal(&OWN, &folder);
    it.submit(id);
    report(Some("conversation-1"));
    dot(SessionActivity::Busy);
    it.app.render();
    it.toggle(id);
    it.answer(id, Reply::Trust);
    it.wait_opened(1);
    it.agent
        .say(Event::Activity(Activity::Ended(ChatError::with_detail(
            Reason::NotStarted,
            "too bad",
        ))));
    it.app.settle();
    it.answer(id, Reply::UseTerminal);
    it.wait(|it| it.shows_terminal(id));
    let told = it.arguments().join("\n");
    assert!(told.contains("Continue where"), "{told}");
}

#[test]
fn background_work_of_the_interface_lives_until_the_next_message() {
    if isolated("background_work_of_the_interface_lives_until_the_next_message") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let id = behind(&mut it);
    let command = TaskKind::Command("npm run dev".into());
    it.agent
        .say(Event::Task(Task::new("task-1", command, "server")));
    it.app.render();
    dot(SessionActivity::Idle);
    pump(&mut it, 1_800);
    assert!(it.tab(id).terminal().is_some(), "it is not ended");
    assert!(!it.tab(id).conversation().unwrap().is_working());
    assert!(it.tab(id).works(), "closing asks");
    it.send(id, "next");
    await_that(&mut it, |it| it.agent.opened().len() == 2);
    it.greet(Some("conversation-1"));
    it.wait(|it| it.prompts().len() == 1);
    let text = first_prompt(&it);
    assert!(text.starts_with("Changing the interface ended"), "{text}");
    assert!(
        text.contains("npm run dev") && text.contains("next"),
        "{text}"
    );
}

#[test]
fn a_question_behind_the_chat_shows_on_the_tab() {
    if isolated("a_question_behind_the_chat_shows_on_the_tab") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let id = behind(&mut it);
    dot(SessionActivity::Attention);
    it.app.render();
    let summaries = format!("{:?}", workspace_tab_summaries(&it.app.model));
    assert!(summaries.contains("Attention"), "{summaries}");
    assert_eq!(it.offers(id), [Reply::AnswerThere]);
}

#[test]
fn an_error_behind_the_chat_is_no_question_and_ends_the_work() {
    if isolated("an_error_behind_the_chat_is_no_question_and_ends_the_work") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let id = behind(&mut it);
    it.send(id, "next");
    BY_ERROR.store(true, Ordering::SeqCst);
    dot(SessionActivity::Attention);
    it.app.render();
    assert!(it.tab(id).tab_card().is_none());
    await_that(&mut it, |it| it.agent.opened().len() == 2);
    it.greet(Some("conversation-1"));
    it.wait(|it| it.prompts().len() == 1);
}

#[test]
fn stop_behind_the_chat_holds_the_messages() {
    if isolated("stop_behind_the_chat_holds_the_messages") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let id = behind(&mut it);
    it.send(id, "next");
    it.act(id, ChatIntent::Stop);
    assert_eq!(states(&it, id), [QueuedState::Held]);
    dot(SessionActivity::Idle);
    await_that(&mut it, |it| it.agent.opened().len() == 2);
    it.greet(Some("conversation-1"));
    pump(&mut it, 300);
    assert!(it.prompts().is_empty());
}

#[test]
fn a_message_that_was_held_is_told_at_the_switch() {
    if isolated("a_message_that_was_held_is_told_at_the_switch") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&SERVICE, &folder);
    it.begin_answer(id, "hello", "conversation-1");
    it.send(id, "later");
    it.act(id, ChatIntent::Stop);
    it.agent
        .say(Event::Activity(Activity::Idle(Outcome::Stopped)));
    it.app.render();
    it.toggle(id);
    let told = it.tab(id).notice().unwrap_or_default();
    assert!(told.contains("1 message"), "{told}");
}

#[test]
fn an_idle_interface_with_background_work_is_not_ended() {
    if isolated("an_idle_interface_with_background_work_is_not_ended") {
        return;
    }
    RUNS_BESIDE.store(true, Ordering::SeqCst);
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let id = it.terminal(&RECORDS, &folder);
    it.submit(id);
    report(Some("conversation-1"));
    // At once after an answer, what it began is not known yet.
    dot(SessionActivity::Busy);
    it.app.render();
    dot(SessionActivity::Idle);
    it.app.render();
    it.toggle(id);
    it.answer(id, Reply::Trust);
    it.app.render();
    along(&it);
    it.app.settle();
    assert_eq!(it.tab(id).mode(), TabMode::Chat);
    let command = TaskKind::Command("npm run dev".into());
    let server = Event::Task(Task::new("task-1", command, "server"));
    it.agent.say(server.clone());
    pump(&mut it, 1_800);
    assert!(it.tab(id).terminal().is_some(), "it goes on");
    assert!(it.tab(id).works());

    // To the terminal and back before anything was looked at.
    LOOK_TAKES.store(3_000, Ordering::SeqCst);
    it.toggle(id);
    it.app.settle();
    assert_eq!(it.tab(id).mode(), TabMode::Terminal);
    it.toggle(id);
    it.app.render();
    along(&it);
    it.agent.say(server);
    it.app.settle();
    assert!(it.tab(id).terminal().is_some(), "it still goes on");

    // And once more, before the chat has the conversation either.
    it.toggle(id);
    it.app.settle();
    it.toggle(id);
    it.app.render();
    it.toggle(id);
    it.app.settle();
    it.toggle(id);
    it.app.settle();
    assert_eq!(it.tab(id).mode(), TabMode::Chat);
    assert!(it.tab(id).terminal().is_some(), "and goes on");
}

#[test]
fn background_work_in_a_service_goes_on_without_the_tab() {
    if isolated("background_work_in_a_service_goes_on_without_the_tab") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&SERVICE, &folder);
    it.talk(id, "hello", "conversation-1");
    assert!(!it.tab(id).works());
    let mut task = Task::new("task-1", TaskKind::Command("npm run dev".into()), "server");
    task.can_stop = true;
    it.agent.say(Event::Task(task.clone()));
    it.app.render();
    assert!(it.app.model.close_workspace(id));
    it.app.render();
    let taken = it.agent.taken();
    assert!(!taken.contains(&Action::StopTask("task-1".into())));
    assert_eq!(it.app.model.workspace_count(), 1);
    task.state = made_chat::TaskState::Stopped;
    it.agent.say(Event::Task(task));
    it.wait(|it| it.app.model.workspace_count() == 0);
}

#[test]
fn a_service_that_did_not_work_in_the_terminal_is_told_to_go_on() {
    if isolated("a_service_that_did_not_work_in_the_terminal_is_told_to_go_on") {
        return;
    }
    JOINS.store(true, Ordering::SeqCst);
    let mut it = Fixture::new(TabModes::always(TabMode::Terminal));
    let folder = it.folder("project");
    let id = it.terminal(&OWN, &folder);
    it.submit(id);
    report(Some("conversation-1"));
    dot(SessionActivity::Busy);
    it.app.render();
    it.toggle(id);
    it.answer(id, Reply::Trust);
    it.wait_opened(1);
    it.agent.say(Event::Opened(Opened {
        conversation: Some("conversation-1".into()),
        version: None,
        capabilities: Capabilities::default(),
    }));
    let part = AnswerText {
        text: "I run the tests now.".into(),
        images: Vec::new(),
    };
    it.agent.say(Event::Item(Item::new(
        "a",
        ItemKind::Answer(part),
        ItemState::Done,
    )));
    it.agent
        .say(Event::Activity(Activity::Idle(Outcome::Stopped)));
    it.wait(|it| it.prompts().len() == 1);
    assert!(first_prompt(&it).starts_with("Continue where"));
}

#[test]
fn a_message_too_long_for_an_argument_stays_in_the_chat() {
    if isolated("a_message_too_long_for_an_argument_stays_in_the_chat") {
        return;
    }
    let mut it = Fixture::new(TabModes::always(TabMode::Chat));
    let folder = it.folder("project");
    let id = it.chat(&OWN, &folder);
    it.begin_answer(id, "hello", "conversation-1");
    it.send(id, "short one");
    it.send(id, &"long ".repeat(30_000));
    it.toggle(id);
    it.wait(|it| it.shows_terminal(id));
    let told = it.arguments().join("\n");
    assert!(told.contains("short one") && !told.contains("long long"));
    let notice = it.tab(id).notice().unwrap_or_default();
    assert!(notice.contains("1 message"), "{notice}");
}
