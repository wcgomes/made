use std::ffi::OsStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use made_platform::browser_endpoint::Tool;

use super::*;
use crate::browser::{Known, Pool};

/// What the system says in a test, and how often it was asked.
#[derive(Default)]
pub(crate) struct Says {
    pub(crate) access: Mutex<Option<Access>>,
    pub(crate) asked: AtomicUsize,
    pub(crate) opened: AtomicUsize,
    /// It does not answer while this is set.
    pub(crate) hangs: AtomicBool,
}

impl Says {
    pub(crate) fn new(access: Access) -> Arc<Self> {
        Arc::new(Self {
            access: Mutex::new(Some(access)),
            ..Self::default()
        })
    }

    pub(crate) fn set(&self, access: Access) {
        *self.access.lock().unwrap() = Some(access);
    }

    /// How often the settings were opened.
    pub(crate) fn opened(&self) -> usize {
        self.opened.load(Ordering::SeqCst)
    }

    pub(crate) fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

/// Switches whose tool is never started. `every` as in [`System`].
pub(crate) fn desktops(
    temp: &Path,
    says: &Arc<Says>,
    every: Option<Duration>,
    wake: &AppWake,
) -> Desktops {
    let (says, settings) = (Arc::clone(says), Arc::clone(says));
    let places = Places {
        cli: Some("/made/agent-desktop".into()),
        folder: Folder::new(temp.join("state")),
        data_dir: temp.join("data"),
    };
    let ask = move |_: &Path, _: &Path| {
        says.asked.fetch_add(1, Ordering::SeqCst);
        while says.hangs.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        says.access.lock().unwrap().clone().unwrap()
    };
    let system = System {
        ask: Box::new(ask),
        open_settings: Box::new(move || {
            settings.opened.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
        every,
    };
    Desktops::with(places, wake.clone(), system)
}

pub(crate) fn pool(temp: &Path, desktops: Desktops, wake: &AppWake) -> Arc<Pool> {
    let places = crate::browser::Places {
        tools: None,
        run: temp.join("run"),
        former_run: temp.join("former"),
        notes: temp.join("notes"),
        home: temp.join("home"),
    };
    Pool::with_desktops(places, Some(desktops), wake.clone())
}

pub(crate) fn until(what: &str, done: impl Fn() -> bool) {
    until_in(Duration::from_secs(10), what, done);
}

fn until_in(limit: Duration, what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + limit;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn talk(id: &str) -> Conversation {
    Conversation {
        agent: "test",
        id: id.to_owned(),
    }
}

fn made(says: &Arc<Says>) -> (tempfile::TempDir, Arc<Pool>) {
    let temp = tempfile::tempdir().unwrap();
    let wake = AppWake::new();
    let desktops = desktops(temp.path(), says, None, &wake);
    let pool = pool(temp.path(), desktops, &wake);
    (temp, pool)
}

/// What a command of the conversation `id` gets, from a process in none of
/// Made's terminals.
fn command(pool: &Pool, id: &str) -> Answer {
    let desktops = pool.desktops_for_command(&talk(id), &[]);
    desktops.map_or(Answer::Unknown, |desktops| {
        desktops.answer(&talk(id), Some("TextEdit".to_owned()))
    })
}

fn runs(answer: &Answer) -> bool {
    matches!(answer, Answer::Run { .. })
}

fn session(answer: &Answer) -> String {
    let Answer::Run { env, .. } = answer else {
        panic!("{answer:?}");
    };
    let of = |name: &str| {
        let mut all = env.iter().filter(|(key, _)| key == OsStr::new(name));
        all.next().unwrap().1.to_str().unwrap().to_owned()
    };
    assert_eq!(env.len(), 2);
    assert!(of("AGENT_DESKTOP_HOME").ends_with("state"));
    of("AGENT_DESKTOP_SESSION")
}

fn status(pool: &Pool, tab: TabId) -> Status {
    pool.desktops().unwrap().status(tab, || None)
}

#[test]
fn only_the_switch_of_a_conversation_lets_its_commands_run() {
    let says = Says::new(Access::Ready);
    let (_temp, pool) = made(&says);
    let desktops = pool.desktops().unwrap();
    let (one, two) = (pool.open_tab(), pool.open_tab());
    pool.show(one, talk("a"));
    pool.show(two, talk("b"));
    assert_eq!(command(&pool, "a"), Answer::NotReady(OFF.to_owned()));
    assert_eq!(command(&pool, "nobody's"), Answer::Unknown);
    assert_eq!(status(&pool, one), Status::Off);
    assert_eq!(says.asked(), 0, "nothing is asked while all are off");

    desktops.switch(one, true);
    let first = command(&pool, "a");
    assert!(first == command(&pool, "a") && runs(&first), "one session");
    let own = format!("made-{}-", std::process::id());
    assert!(session(&first).starts_with(&own));
    assert!(!runs(&command(&pool, "b")) && status(&pool, two) == Status::Off);
    let known = |id: &str| pool.known(Tool::Desktop, &talk(id), &[], Instant::now());
    assert_eq!(known("a"), Known::InUse);
    assert_eq!(known("b"), Known::Shown(Duration::ZERO));
    desktops.switch(two, true);
    assert_ne!(session(&command(&pool, "b")), session(&first));

    desktops.switch(one, false);
    assert!(!runs(&command(&pool, "a")) && runs(&command(&pool, "b")));
}

#[test]
fn the_switch_follows_the_conversation_and_not_the_tab() {
    let says = Says::new(Access::Ready);
    let (_temp, pool) = made(&says);
    let desktops = pool.desktops().unwrap();
    let (one, two) = (pool.open_tab(), pool.open_tab());
    pool.show(one, talk("a"));
    desktops.switch(one, true);
    pool.show(one, talk("b"));
    assert_eq!(status(&pool, one), Status::Off);
    assert!(runs(&command(&pool, "a")), "in the background");
    pool.show(one, talk("a"));
    assert_ne!(status(&pool, one), Status::Off);
    // Two tabs that show it share it.
    pool.show(two, talk("a"));
    assert_ne!(status(&pool, two), Status::Off);
    pool.close_tab(one);
    assert!(runs(&command(&pool, "a")));
    pool.close_tab(two);
    // Resumed in a new tab.
    let three = pool.open_tab();
    pool.show(three, talk("a"));
    assert_eq!(status(&pool, three), Status::Off);
    assert!(!runs(&command(&pool, "a")));
}

#[test]
fn a_switch_turned_on_early_passes_to_the_first_conversation() {
    let says = Says::new(Access::Ready);
    let (_temp, pool) = made(&says);
    let desktops = pool.desktops().unwrap();
    let (one, two) = (pool.open_tab(), pool.open_tab());
    desktops.switch(one, true);
    assert_eq!(status(&pool, one), Status::On);
    pool.show(one, talk("a"));
    assert!(runs(&command(&pool, "a")));
    pool.show(one, talk("b"));
    assert!(!runs(&command(&pool, "b")), "only to the first");

    // Its first command can come before the tab reports it.
    desktops.switch(two, true);
    pool.set_root(two, Some(20));
    let found = pool.desktops_for_command(&talk("c"), &[5, 20]).unwrap();
    assert!(runs(&found.answer(&talk("c"), None)));
    // Turned off again before.
    let three = pool.open_tab();
    desktops.switch(three, true);
    desktops.switch(three, false);
    pool.show(three, talk("d"));
    assert!(!runs(&command(&pool, "d")));
}

#[test]
fn what_prevents_the_use_is_told_and_followed() {
    let says = Says::new(Access::NeedsPermission);
    let temp = tempfile::tempdir().unwrap();
    let wake = AppWake::new();
    let every = Some(Duration::from_millis(5));
    let desktops = desktops(temp.path(), &says, every, &wake);
    let pool = pool(temp.path(), desktops, &wake);
    let desktops = pool.desktops().unwrap();
    let tab = pool.open_tab();
    pool.show(tab, talk("a"));
    desktops.switch(tab, true);
    let becomes = |status: Status| {
        until(&format!("{status:?}"), || {
            desktops.status(tab, || None) == status
        });
    };
    becomes(Status::NeedsPermission);
    let refused = Answer::NotReady(NEEDS_PERMISSION.to_owned());
    assert_eq!(command(&pool, "a"), refused);
    // Given, withdrawn and impossible, each without a restart or a click.
    says.set(Access::Ready);
    becomes(Status::On);
    says.set(Access::NeedsPermission);
    becomes(Status::NeedsPermission);
    says.set(Access::Unavailable("No service.".to_owned()));
    becomes(Status::Unavailable("No service.".to_owned()));
    let refused = Answer::Refused("No service.".to_owned());
    assert_eq!(command(&pool, "a"), refused);

    // The last switch ends the questions.
    desktops.switch(tab, false);
    until("the thread ends", || !lock(&desktops.0.state).watching);
    let asked = says.asked();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(says.asked(), asked);
}

#[test]
fn asking_again_wakes_the_window_only_for_news() {
    let says = Says::new(Access::NeedsPermission);
    let temp = tempfile::tempdir().unwrap();
    let ctx = eframe::egui::Context::default();
    let frames = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&frames);
    ctx.set_request_repaint_callback(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
    });
    let wake = AppWake::new();
    wake.bind(&ctx);
    let every = Some(Duration::from_millis(5));
    let desktops = desktops(temp.path(), &says, every, &wake);
    let tab = crate::browser::Pool::new(
        crate::browser::Places {
            tools: None,
            run: "run".into(),
            former_run: "former".into(),
            notes: "notes".into(),
            home: "home".into(),
        },
        AppWake::new(),
    )
    .open_tab();
    desktops.switch(tab, true);
    until("asked", || says.asked() > 2);
    assert!(frames.load(Ordering::SeqCst) > 0);
    // Only after its frames does egui pass on the next request, and it wants
    // more than one at first.
    for _ in 0..3 {
        let mut output = ctx.run_ui(Default::default(), |_| {});
        output.textures_delta.clear();
    }
    let before = frames.load(Ordering::SeqCst);
    let asked = says.asked();
    until("asked again", || says.asked() > asked + 5);
    assert_eq!(frames.load(Ordering::SeqCst), before);
    says.set(Access::Ready);
    until("woken", || frames.load(Ordering::SeqCst) > before);
}

#[test]
fn closing_and_quitting_leave_nothing_and_wait_for_nothing() {
    let says = Says::new(Access::Ready);
    let (temp, pool) = made(&says);
    let desktops = pool.desktops().unwrap();
    let (one, two) = (pool.open_tab(), pool.open_tab());
    let state = temp.path().join("state");
    let mut folders = Vec::new();
    for (tab, id) in [(one, "a"), (two, "b")] {
        pool.show(tab, talk(id));
        desktops.switch(tab, true);
        let folder = state.join("sessions").join(session(&command(&pool, id)));
        std::fs::create_dir_all(folder.join("refs")).unwrap();
        folders.push(folder);
    }
    says.hangs.store(true, Ordering::SeqCst);
    std::thread::scope(|scope| {
        let asked = says.asked();
        let late = scope.spawn(|| command(&pool, "b"));
        until("it hangs", || says.asked() > asked);
        let began = Instant::now();
        pool.close_tab(one);
        until("its state is gone", || !folders[0].exists());
        // A command that still ran writes it again.
        std::fs::create_dir_all(&folders[0]).unwrap();
        until("it is gone again", || !folders[0].exists());
        assert!(folders[1].exists());
        pool.end_all();
        assert!(began.elapsed() < Duration::from_secs(5));
        assert!(!state.exists());
        // As the tool does while it answers.
        std::fs::create_dir(&state).unwrap();
        says.hangs.store(false, Ordering::SeqCst);
        assert!(!runs(&late.join().unwrap()));
    });
    assert!(!state.exists(), "a late command makes nothing");
    desktops.switch(two, true);
    assert!(!runs(&command(&pool, "b")));
}

#[test]
fn only_the_conversation_that_uses_it_shows_the_use() {
    let says = Says::new(Access::Ready);
    let (_temp, pool) = made(&says);
    let desktops = pool.desktops().unwrap();
    let (one, two) = (pool.open_tab(), pool.open_tab());
    for (tab, id) in [(one, "a"), (two, "b")] {
        pool.show(tab, talk(id));
        desktops.switch(tab, true);
    }
    assert!(runs(&command(&pool, "a")));
    assert!(matches!(status(&pool, one), Status::InUse { .. }));
    assert_eq!(status(&pool, two), Status::On);
    // Turned on early, for a conversation that was off.
    desktops.switch(two, false);
    let three = pool.open_tab();
    desktops.switch(three, true);
    pool.show(three, talk("b"));
    assert_eq!(status(&pool, two), Status::On);
}

#[test]
fn use_lasts_as_long_as_that_of_the_browser() {
    let says = Says::new(Access::Ready);
    let (_temp, pool) = made(&says);
    let desktops = pool.desktops().unwrap();
    let tab = pool.open_tab();
    pool.show(tab, talk("a"));
    desktops.switch(tab, true);
    assert_eq!(status(&pool, tab), Status::On);
    assert!(runs(&command(&pool, "a")));
    let in_use = Status::InUse {
        application: Some("TextEdit".to_owned()),
    };
    assert_eq!(status(&pool, tab), in_use);
    let used = |seconds| {
        let at = Instant::now().checked_sub(Duration::from_secs(seconds));
        let mut state = lock(&desktops.0.state);
        state.switches.get_mut(&talk("a")).unwrap().used = at;
    };
    used(9);
    assert_eq!(desktops.status(tab, || Some(true)), in_use);
    assert_eq!(desktops.status(tab, || Some(false)), Status::On);
    assert_eq!(
        desktops.status(tab, || Some(true)),
        Status::On,
        "a later answer"
    );
    used(61);
    assert_eq!(desktops.status(tab, || Some(true)), Status::On);
}

#[test]
fn each_tool_is_there_without_the_other() {
    let says = Says::new(Access::Ready);
    let (temp, pool) = made(&says);
    let data = temp.path().join("data");
    assert!(pool.serve(&data)[0].contains("agent-browser is not beside Made"));
    assert!(data.join("desktop").is_dir() && !data.join("browser").exists());
    let mut pane = crate::browser::PaneBrowser::default();
    pane.join_pool(Arc::clone(&pool));
    assert!(pane.desktop().is_some() && !pane.is_available());
    pool.end_all();

    let places = crate::browser::Places {
        tools: Some(crate::browser::BrowserTools {
            cli: temp.path().join("agent-browser"),
        }),
        run: temp.path().join("run"),
        former_run: temp.path().join("former"),
        notes: temp.path().join("notes"),
        home: temp.path().join("home"),
    };
    let pool = Pool::new(places, AppWake::new());
    let mut pane = crate::browser::PaneBrowser::default();
    pane.join_pool(pool);
    assert!(pane.desktop().is_none() && pane.is_available());
}

/// The program beside the build of this test, which `scripts/stage-browser.sh`
/// put there.
fn staged(program: &str) -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let program = format!("{program}{}", std::env::consts::EXE_SUFFIX);
    let mut all = exe.ancestors().skip(1).map(|folder| folder.join(&program));
    let found = all.find(|path| path.is_file());
    found.expect("run scripts/stage-browser.sh")
}

fn output(program: &str, args: &[&OsStr]) -> String {
    let output = std::process::Command::new(program).args(args).output();
    String::from_utf8(output.unwrap().stdout).unwrap()
}

fn claude(id: &str) -> Conversation {
    Conversation {
        agent: "claude-code",
        id: id.to_owned(),
    }
}

/// A Made with the staged tool, in folders of its own, and the helper that the
/// staged plugin gives Claude Code.
struct Live {
    temp: tempfile::TempDir,
    home: PathBuf,
    state: PathBuf,
    pool: Arc<Pool>,
    helper: PathBuf,
}

impl Live {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let mut inputs = made_platform::PathsInputs::from_env(PlatformFamily::current());
        inputs.home = Some(home.clone());
        inputs.xdg_data_home = Some(home.clone());
        inputs.app_data = Some(home.clone());
        let data_dir = AppPaths::resolve(&inputs).unwrap().data_dir;
        let state = temp.path().join("state");
        let places = Places {
            cli: Some(staged("desktop/agent-desktop")),
            folder: Folder::new(state.clone()),
            data_dir: data_dir.clone(),
        };
        let wake = AppWake::new();
        let pool = pool(temp.path(), Desktops::new(places, wake.clone()), &wake);
        pool.serve(&data_dir);
        let helper = staged("plugins/claude-code-made/skills/made-desktop/bin/made-desktop");
        Self {
            temp,
            home,
            state,
            pool,
            helper,
        }
    }

    /// What a command of the conversation `id` prints, and its exit code.
    fn ask(&self, id: &str, args: &[&str]) -> (i32, String) {
        let output = std::process::Command::new(&self.helper)
            .args(args)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("XDG_DATA_HOME", &self.home)
            .env("APPDATA", &self.home)
            .env("CLAUDE_CODE_SESSION_ID", id)
            .env("AGENT_DESKTOP_SESSION", "foreign")
            .output()
            .unwrap();
        let text = [output.stdout, output.stderr].concat();
        (
            output.status.code().unwrap(),
            String::from_utf8(text).unwrap(),
        )
    }

    fn json(&self, id: &str, args: &[&str]) -> serde_json::Value {
        let (code, text) = self.ask(id, args);
        assert_eq!(code, 0, "{args:?}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    /// Open a tab that shows the conversation `id`, turn its switch on, and
    /// wait until the system was asked.
    fn switch_on(&self, id: &str) -> TabId {
        let tab = self.pool.open_tab();
        self.pool.show(tab, claude(id));
        let desktops = self.pool.desktops().unwrap();
        desktops.switch(tab, true);
        until_in(Duration::from_secs(30), "the system answers", || {
            desktops.is_checked()
        });
        tab
    }

    /// Quit, which leaves nothing of the tool.
    fn quit(&self) {
        self.pool.end_all();
        assert!(!self.state.exists() && !self.home.join(".agent-desktop").exists());
    }
}

/// Two conversations write in two documents of TextEdit, which stays behind
/// the user's application.
#[test]
#[ignore = "needs macOS, its Accessibility permission, the staged tool and no open TextEdit"]
fn live_desktop_two_conversations_write_apart() {
    assert_eq!(PlatformFamily::current(), PlatformFamily::MacOs);
    let running = || !output("pgrep", &["-x".as_ref(), "TextEdit".as_ref()]).is_empty();
    assert!(!running(), "close TextEdit first");
    let front = || output("lsappinfo", &["front".as_ref()]);
    let before = front();

    let live = Live::new();
    let (temp, home, state, pool) = (&live.temp, &live.home, &live.state, &live.pool);
    let desktops = pool.desktops().unwrap();
    let ask = |id: &str, args: &[&str]| live.ask(id, args);
    let json = |id: &str, args: &[&str]| live.json(id, args);
    let (one, two) = (pool.open_tab(), pool.open_tab());
    pool.show(one, claude("one"));
    pool.show(two, claude("two"));
    let list = ["list-windows", "--app", "TextEdit"];
    let (code, text) = ask("one", &list);
    assert!(code == 75 && text.contains("Agent Desktop"), "{text}");
    assert_eq!(ask("one", &["skills", "get", "platform"]).0, 0);
    desktops.switch(one, true);
    desktops.switch(two, true);
    until("the permission", || desktops.is_checked());
    assert_eq!(desktops.status(one, || None), Status::On);

    // TextEdit names both windows alike, so the new one is each one's own.
    let mut windows: Vec<String> = Vec::new();
    let mut refs = Vec::new();
    for id in ["one", "two"] {
        let file = temp.path().join(format!("{id}.txt"));
        std::fs::write(&file, "").unwrap();
        output(
            "open",
            &[
                "-g".as_ref(),
                "-a".as_ref(),
                "TextEdit".as_ref(),
                file.as_ref(),
            ],
        );
        let find = || {
            let (code, text) = ask(id, &list);
            let all: serde_json::Value = serde_json::from_str(&text).ok()?;
            let ids = all["data"].as_array().filter(|_| code == 0)?.iter();
            let mut ids = ids.filter_map(|window| window["id"].as_str());
            Some(
                ids.find(|it| !windows.iter().any(|old| old == it))?
                    .to_owned(),
            )
        };
        until("the window", || find().is_some());
        let window = find().unwrap();
        let shot = json(id, &["snapshot", "-i", "--window-id", &window]).to_string();
        // The first element is the text itself.
        let start = shot.find("\"@s").expect("a reference") + 1;
        let field = shot[start..].split('"').next().unwrap().to_owned();
        windows.push(window);
        refs.push(field);
    }
    let texts = ["written by one", "written by two"];
    for ((id, field), text) in ["one", "two"].iter().zip(&refs).zip(texts) {
        json(id, &["set-value", field, text]);
    }
    for ((id, field), text) in ["one", "two"].iter().zip(&refs).zip(texts) {
        let value = json(id, &["get", field, "--property", "value"]).to_string();
        assert!(value.contains(text), "{value}");
    }
    // The other's reference says nothing here, and changes nothing.
    assert_ne!(ask("two", &["set-value", &refs[0], "mixed"]).0, 0);
    let value = json("one", &["get", &refs[0], "--property", "value"]).to_string();
    assert!(value.contains(texts[0]), "{value}");
    assert_eq!(front(), before, "the user's application stays in front");

    json("one", &["close-app", "TextEdit"]);
    until("TextEdit ends", || !running());
    let in_use = Status::InUse {
        application: Some("TextEdit".to_owned()),
    };
    assert_eq!(desktops.status(one, || None), in_use);
    desktops.switch(one, false);
    assert_eq!(ask("one", &list).0, 75);
    let sessions = || std::fs::read_dir(state.join("sessions")).map_or(0, Iterator::count);
    assert_eq!(sessions(), 2);
    pool.close_tab(one);
    until("its state is gone", || sessions() == 1);
    pool.end_all();
    assert!(!state.exists() && !home.join(".agent-desktop").exists());
}

/// The reference of the text field below `node` whose text has `text`.
fn field_with<'a>(node: &'a serde_json::Value, text: &str) -> Option<&'a str> {
    let value = node["value"].as_str().unwrap_or_default();
    if node["role"] == "textfield" && value.contains(text) {
        return node["ref_id"].as_str();
    }
    let mut children = node["children"].as_array()?.iter();
    children.find_map(|child| field_with(child, text))
}

/// A conversation opens a document of its own in a new editor, writes, reads
/// it back and closes that editor.
#[test]
#[ignore = "needs a Windows or Linux desktop, the staged tool, and Notepad or Mousepad"]
fn live_desktop_editor_is_written_and_closed() {
    let editor = match PlatformFamily::current() {
        PlatformFamily::Windows => "notepad",
        PlatformFamily::Linux => "mousepad",
        PlatformFamily::MacOs => panic!("macOS has a test of its own"),
    };
    let live = Live::new();
    let desktops = live.pool.desktops().unwrap();
    let list = ["list-windows"];
    let tab = live.pool.open_tab();
    live.pool.show(tab, claude("one"));
    let (code, text) = live.ask("one", &list);
    assert!(code == 75 && text.contains("Agent Desktop"), "{text}");
    assert_eq!(live.ask("one", &["skills", "get", "platform"]).0, 0);
    assert!(!live.state.exists(), "nothing ran for this conversation");
    live.pool.close_tab(tab);

    let tab = live.switch_on("one");
    assert_eq!(desktops.status(tab, || None), Status::On);
    // It takes the folder as Made made it, and says what `desktop_access` reads.
    let said = live.json("one", &["status"]);
    let said = &said["data"];
    assert_eq!(said["state_root"].as_str(), live.state.to_str(), "{said}");
    assert_eq!(said["state_root_privacy"]["ok"], true, "{said}");
    let accessibility = &said["permissions"]["accessibility"];
    assert_eq!(accessibility["state"], "granted", "{said}");

    let file = live.temp.path().join("made-live.txt");
    std::fs::write(&file, "before").unwrap();
    let file = file.to_str().unwrap();
    // It fails, and touches nothing, when the editor already runs.
    // Notepad ends without a window in the empty home of this test.
    let own: Vec<String> = ["USERPROFILE", "APPDATA"]
        .iter()
        .filter_map(|name| Some(format!("{name}={}", std::env::var(name).ok()?)))
        .collect();
    let mut launch = vec!["launch", editor, "--no-attach", "--arg", file];
    launch.extend(own.iter().flat_map(|variable| ["--env", variable.as_str()]));
    let opened = live.json("one", &launch);
    let process = &opened["data"]["pid"];
    // The program that starts can hand the document to another process.
    let window = || {
        let all = live.json("one", &list);
        let mut all = all["data"].as_array().unwrap().iter();
        let own = all.find(|window| {
            let title = window["title"].as_str().unwrap_or_default();
            &window["pid"] == process || title.contains("made-live")
        })?;
        let text = |key: &str| own[key].as_str().unwrap().to_owned();
        Some((text("id"), text("app_name")))
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    while window().is_none() {
        let all = live.json("one", &list);
        assert!(Instant::now() < deadline, "no window: {opened} {all}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let (window_id, name) = window().unwrap();
    let snapshot = ["snapshot", "-i", "--max-depth", "30", "--window-id"];
    let snapshot = [&snapshot[..], &[&window_id]].concat();
    let field = || {
        let (code, text) = live.ask("one", &snapshot);
        let shot: serde_json::Value = serde_json::from_str(&text).ok()?;
        let tree = (code == 0).then_some(&shot["data"]["tree"])?;
        field_with(tree, "before").map(str::to_owned)
    };
    let found = Mutex::new(None);
    until_in(Duration::from_secs(30), "the text of the document", || {
        *found.lock().unwrap() = field();
        found.lock().unwrap().is_some()
    });
    let field = found.into_inner().unwrap().unwrap();
    live.json("one", &["set-value", &field, "written by made"]);
    let value = live.json("one", &["get", &field, "--property", "value"]);
    assert_eq!(value["data"]["value"], "written by made", "{value}");

    // The document is not saved, and without this the editor would ask.
    live.json(
        "one",
        &["close-app", &name, "--window-id", &window_id, "--force"],
    );
    let in_use = Status::InUse {
        application: Some(name.clone()),
    };
    assert_eq!(desktops.status(tab, || None), in_use);
    until("the editor ends", || window().is_none());
    desktops.switch(tab, false);
    assert_eq!(live.ask("one", &list).0, 75);
    let sessions = || std::fs::read_dir(live.state.join("sessions")).map_or(0, Iterator::count);
    assert_eq!(sessions(), 1);
    live.pool.close_tab(tab);
    until("its state is gone", || sessions() == 0);
    live.quit();
}

/// Without the accessibility service, the control and the command name the
/// package. The tool says it with the words that `desktop_access` looks for.
#[test]
#[ignore = "needs a Linux session bus that knows no accessibility service, a display and the staged tool"]
fn live_desktop_missing_service_is_named() {
    assert_eq!(PlatformFamily::current(), PlatformFamily::Linux);
    let live = Live::new();
    let tab = live.switch_on("one");
    let status = live.pool.desktops().unwrap().status(tab, || None);
    let Status::Unavailable(reason) = status else {
        panic!("{status:?}");
    };
    assert!(reason.contains("at-spi2-core"), "{reason}");
    let (code, text) = live.ask("one", &["list-windows"]);
    assert_eq!((code, text.trim_end()), (77, reason.as_str()));
    live.quit();

    let accessibility = |bus: Option<&str>| {
        let mut tool = std::process::Command::new(staged("desktop/agent-desktop"));
        tool.arg("status").env("AGENT_DESKTOP_HOME", &live.state);
        if let Some(bus) = bus {
            tool.env("DBUS_SESSION_BUS_ADDRESS", bus);
        }
        let said: serde_json::Value =
            serde_json::from_slice(&tool.output().unwrap().stdout).unwrap();
        let said = &said["data"]["permissions"]["accessibility"];
        assert_eq!(said["state"], "denied", "{said}");
        said["suggestion"].as_str().unwrap().to_owned()
    };
    let missing = "AT-SPI is not installed or not visible to this process. Install the \
        at-spi2-core package, then retry.";
    let said = accessibility(None);
    assert!(said.starts_with(missing), "{said}");
    let nowhere = format!("unix:path={}", live.temp.path().join("no-bus").display());
    let said = accessibility(Some(&nowhere));
    assert!(
        said.starts_with("No D-Bus session bus is reachable."),
        "{said}"
    );
}

/// As `asking_again_wakes_the_window_only_for_news`, with the real tool and at
/// Made's own pace.
#[test]
#[ignore = "needs a Linux desktop with its accessibility service and the staged tool; takes over a minute"]
fn live_desktop_switch_on_stays_idle() {
    assert_eq!(PlatformFamily::current(), PlatformFamily::Linux);
    let temp = tempfile::tempdir().unwrap();
    let ctx = eframe::egui::Context::default();
    let frames = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&frames);
    ctx.set_request_repaint_callback(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
    });
    let wake = AppWake::new();
    wake.bind(&ctx);
    let places = Places {
        cli: Some(staged("desktop/agent-desktop")),
        folder: Folder::new(temp.path().join("state")),
        data_dir: temp.path().join("data"),
    };
    let mut desktops = Desktops::new(places, wake.clone());
    let system = &mut Arc::get_mut(&mut desktops.0).unwrap().system;
    let ask = std::mem::replace(&mut system.ask, Box::new(|_, _| unreachable!()));
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    system.ask = Box::new(move |cli, home| {
        count.fetch_add(1, Ordering::SeqCst);
        ask(cli, home)
    });
    let pool = pool(temp.path(), desktops, &wake);
    let desktops = pool.desktops().unwrap();
    let tab = pool.open_tab();
    pool.show(tab, talk("a"));
    desktops.switch(tab, true);
    until_in(Duration::from_secs(30), "asked", || desktops.is_checked());
    assert_eq!(desktops.status(tab, || None), Status::On);
    assert!(frames.load(Ordering::SeqCst) > 0);
    for _ in 0..3 {
        let mut output = ctx.run_ui(Default::default(), |_| {});
        output.textures_delta.clear();
    }
    let (before, began) = (frames.load(Ordering::SeqCst), Instant::now());
    // The next question comes after the answer to the one before was used.
    let first = asked.load(Ordering::SeqCst);
    until_in(Duration::from_secs(100), "asked twice more", || {
        asked.load(Ordering::SeqCst) >= first + 2
    });
    assert!(began.elapsed() > Duration::from_secs(30));
    assert_eq!(frames.load(Ordering::SeqCst), before);
    assert_eq!(desktops.status(tab, || None), Status::On);
    pool.end_all();
}

/// Without the permission nothing runs, and the agent learns what to ask for.
#[test]
#[ignore = "needs macOS without its Accessibility permission for this process, and the staged tool"]
fn live_desktop_denied_permission_is_told() {
    assert_eq!(PlatformFamily::current(), PlatformFamily::MacOs);
    let live = Live::new();
    let tab = live.switch_on("one");
    let desktops = live.pool.desktops().unwrap();
    assert_eq!(desktops.status(tab, || None), Status::NeedsPermission);
    let (code, text) = live.ask("one", &["list-windows"]);
    assert_eq!((code, text.trim_end()), (75, NEEDS_PERMISSION));
    assert!(!live.state.exists(), "the command did not run");
    live.quit();
}
