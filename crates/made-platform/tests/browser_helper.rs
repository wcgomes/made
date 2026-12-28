//! The packaged `made-browser` helper against real published endpoints.
//!
//! Without the test harness, because this program is also the browser CLI that
//! the helper runs: it takes any arguments and reports what it got.

use std::{
    ffi::OsString,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

use made_platform::browser_endpoint::{Answer, Claim, Endpoint, Incoming, Request, Tool};
use made_platform::browser_helper::{output_with_repeat, AGENT_FILE, EXIT_REFUSED, EXIT_TRY_AGAIN};
use made_platform::{
    os_str_to_bytes, read_private_metadata, write_private_metadata_atomic, AppPaths, PathsInputs,
    PlatformFamily,
};

/// Makes this program the CLI, and names the file for its report.
const REPORT: &str = "MADE_TEST_CLI_REPORT";
const EXIT: &str = "MADE_TEST_CLI_EXIT";
/// Names a file; the CLI drops pages, says so in it, and stops when it has as
/// many lines as [`DROPS`] says.
const DROPPED: &str = "MADE_TEST_CLI_DROPPED";
const DROPS: &str = "MADE_TEST_CLI_DROPS";
/// Makes the CLI leave a process behind, and this program be that process.
const LEAVES: &str = "MADE_TEST_CLI_LEAVES";
const LEFT: &str = "MADE_TEST_CLI_LEFT";
/// How long that process stays.
const STAYS: Duration = Duration::from_secs(30);

fn main() {
    if std::env::var_os(LEFT).is_some() {
        return thread::sleep(STAYS);
    }
    if let Some(report) = std::env::var_os(REPORT) {
        cli(Path::new(&report));
    }
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let tests: &[(&str, fn())] = &[
        ("the_cli_gets_everything_unchanged", everything_unchanged),
        ("only_the_named_variable_counts", only_the_named_variable),
        ("each_refusal_is_one_line", each_refusal_is_one_line),
        ("commands_without_a_browser", commands_without_a_browser),
        ("a_file_of_an_ended_made", a_file_of_an_ended_made),
        ("a_held_command_lets_others_pass", a_held_command),
        ("a_process_left_behind", a_process_left_behind),
        ("a_page_dropped_at_the_start", a_page_dropped_at_the_start),
        #[cfg(target_os = "macos")]
        ("a_real_sandbox", a_real_sandbox),
    ];
    // cargo-nextest asks for the tests first, and once more for ignored ones.
    if arguments.iter().any(|argument| argument == "--list") {
        if !arguments.iter().any(|argument| argument == "--ignored") {
            for (name, _) in tests {
                println!("{name}: test");
            }
        }
        return;
    }
    let filter = arguments.iter().find(|argument| !argument.starts_with('-'));
    let failed = AtomicUsize::new(0);
    thread::scope(|scope| {
        for (name, test) in tests {
            if filter.is_none_or(|filter| name.contains(filter.as_str())) {
                let failed = &failed;
                scope.spawn(move || {
                    let passed = std::panic::catch_unwind(test).is_ok();
                    println!("test {name} ... {}", if passed { "ok" } else { "FAILED" });
                    failed.fetch_add(usize::from(!passed), Ordering::Relaxed);
                });
            }
        }
    });
    assert_eq!(failed.into_inner(), 0, "failed tests");
}

/// Writes what it was given, passes its input on, and exits as told.
fn cli(report: &Path) -> ! {
    if let Some(dropped) = std::env::var_os(DROPPED) {
        let before = fs::read_to_string(&dropped).unwrap_or_default();
        let drops: usize = std::env::var(DROPS).unwrap().parse().unwrap();
        fs::write(&dropped, format!("{before}run\n")).unwrap();
        if before.lines().count() < drops {
            eprintln!("✗ Navigation failed: net::ERR_ABORTED");
            std::process::exit(1);
        }
    }
    let mut lines = vec![format!("pid {}", std::process::id())];
    for argument in std::env::args_os().skip(1) {
        lines.push(format!("arg {}", escaped(&argument)));
    }
    for (name, value) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"AGENT_BROWSER_") || name == "TEST_FROM_MADE" {
            lines.push(format!("env {}={}", escaped(&name), escaped(&value)));
        }
    }
    lines.sort_by_key(|line| line.starts_with("env").then(|| line.clone()));
    fs::write(report, lines.join("\n")).unwrap();
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).unwrap();
    std::io::stdout().write_all(&input).unwrap();
    eprint!("from the CLI");
    if std::env::var_os(LEAVES).is_some() {
        leave_process();
    }
    let code = std::env::var(EXIT).map_or(0, |code| code.parse().unwrap());
    std::process::exit(code);
}

/// Starts a process that outlives this one, and keeps this one's streams from
/// it as agent-browser does.
fn leave_process() {
    #[cfg(windows)]
    for stream in [
        std::os::windows::io::AsRawHandle::as_raw_handle(&std::io::stdout()),
        std::os::windows::io::AsRawHandle::as_raw_handle(&std::io::stderr()),
    ] {
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        // SAFETY: the handle is this process's own and stays open.
        let done = unsafe { SetHandleInformation(stream.cast(), HANDLE_FLAG_INHERIT, 0) };
        assert_ne!(done, 0);
    }
    let mut left = Command::new(std::env::current_exe().unwrap())
        .env(LEFT, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert!(left.try_wait().unwrap().is_none());
}

fn escaped(text: &std::ffi::OsStr) -> String {
    os_str_to_bytes(text).unwrap().escape_ascii().to_string()
}

/// A home of its own with an installed skill, whose agent is `alpha` and whose
/// conversation variable is `ALPHA_ID`.
struct Home {
    folder: tempfile::TempDir,
    helper: PathBuf,
    data_dir: PathBuf,
}

impl Home {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let bin = folder.path().join("skill of it").join("bin");
        fs::create_dir_all(&bin).unwrap();
        let built = Path::new(env!("CARGO_BIN_EXE_made-browser"));
        let helper = bin.join(built.file_name().unwrap());
        fs::copy(built, &helper).unwrap();
        fs::write(bin.join(AGENT_FILE), "alpha ALPHA_ID\n").unwrap();
        let mut inputs = PathsInputs::from_env(PlatformFamily::current());
        inputs.home = Some(folder.path().to_path_buf());
        inputs.xdg_data_home = None;
        inputs.app_data = Some(folder.path().join("roaming"));
        let data_dir = AppPaths::resolve(&inputs).unwrap().data_dir;
        Self {
            folder,
            helper,
            data_dir,
        }
    }

    fn publish(&self) -> Endpoint {
        Endpoint::publish(
            &self.data_dir,
            Tool::Browser,
            &std::env::current_exe().unwrap(),
        )
        .unwrap()
    }

    fn report(&self) -> PathBuf {
        self.folder.path().join("report")
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .env("HOME", self.folder.path())
            .env("USERPROFILE", self.folder.path())
            .env("APPDATA", self.folder.path().join("roaming"))
            .env_remove("XDG_DATA_HOME")
            .env(REPORT, self.report())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// The helper as an agent with the conversation `a-1` runs it.
    fn helper(&self) -> Command {
        let mut command = self.command(&self.helper);
        command.env("ALPHA_ID", "a-1");
        command
    }

    /// The lines of the CLI's report that start with `kind`.
    fn reported(&self, kind: &str) -> Vec<String> {
        fs::read_to_string(self.report())
            .unwrap()
            .lines()
            .filter_map(|line| line.strip_prefix(kind)?.strip_prefix(' '))
            .map(str::to_owned)
            .collect()
    }

    fn ran(&self) -> bool {
        self.report().exists()
    }
}

/// Give the next helper the claim and the answer, and return its request.
fn serve(endpoint: &Endpoint, answer: Answer) -> Request {
    let Some(Incoming::Claim(claimed, reply)) = endpoint.next() else {
        panic!("a claim comes first");
    };
    reply.send(Claim::InUse);
    let Some(Incoming::Command(request, reply)) = endpoint.next() else {
        panic!("then the command");
    };
    assert_eq!(claimed, request);
    reply.send(answer);
    request
}

fn browser(name: &str) -> Answer {
    Answer::Run {
        cli: std::env::current_exe().unwrap(),
        env: vec![
            ("AGENT_BROWSER_SESSION".into(), name.into()),
            ("TEST_FROM_MADE".into(), "a \"b\"".into()),
        ],
    }
}

fn assert_stopped(home: &Home, output: &Output, code: i32, text: &str) {
    let message = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(code), "{message}");
    assert!(message.contains(text), "{message}");
    assert_eq!(message.lines().count(), 1, "{message}");
    assert!(output.stdout.is_empty());
    assert!(!home.ran(), "the CLI ran");
}

fn everything_unchanged() {
    let home = Home::new();
    let endpoint = home.publish();
    let arguments = [
        "fill",
        "#q input[name=\"x y\"]",
        "",
        "a b",
        "\"quoted\" 'single' \\\"",
        "back\\slash\\",
        "ends in space \\ ",
        "$HOME %PATH% * ?",
        "line\nbreak",
        "é 漢",
        "--",
        "--help",
    ]
    .map(OsString::from);
    #[cfg(unix)]
    let not_text = Some(std::os::unix::ffi::OsStringExt::from_vec(
        b"bad-\xff\xfe".to_vec(),
    ));
    #[cfg(not(unix))]
    let not_text = None;
    let arguments: Vec<OsString> = arguments.into_iter().chain(not_text).collect();
    let mut child = home
        .helper()
        .args(&arguments)
        .env(EXIT, "43")
        .env("AGENT_BROWSER_SESSION", "inherited")
        .env("AGENT_BROWSER_CDP", "9222")
        .env("AGENT_BROWSER_LATER_ADDED", "x")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let helper = child.id();
    let input: Vec<u8> = (0..=255).cycle().take(200_000).collect();
    let request = serve(&endpoint, browser("own"));
    let mut stdin = child.stdin.take().unwrap();
    let sent = input.clone();
    let writer = thread::spawn(move || stdin.write_all(&sent).unwrap());
    let output = child.wait_with_output().unwrap();
    writer.join().unwrap();

    assert_eq!(output.status.code(), Some(43));
    assert!(output.stdout == input);
    assert_eq!(output.stderr, b"from the CLI");
    let expected: Vec<_> = arguments.iter().map(|it| escaped(it)).collect();
    assert_eq!(home.reported("arg"), expected);
    assert_eq!(
        home.reported("env"),
        ["AGENT_BROWSER_SESSION=own", r#"TEST_FROM_MADE=a \"b\""#]
    );
    // On Unix the CLI takes the helper's place.
    assert_eq!(
        home.reported("pid") == [helper.to_string()],
        cfg!(unix),
        "{helper}"
    );
    assert_eq!(request.agent, "alpha");
    assert_eq!(request.conversation, "a-1");
    assert_eq!(request.ancestors[0], std::process::id());
    assert!(request.ancestors.len() <= 32);
}

fn only_the_named_variable() {
    let home = Home::new();
    let endpoint = home.publish();
    let run = |own: Option<&str>| {
        let mut command = home.command(&home.helper);
        command.arg("open").env("BETA_ID", "b-2");
        if let Some(own) = own {
            command.env("ALPHA_ID", own);
        } else {
            command.env_remove("ALPHA_ID");
        }
        command.spawn().unwrap()
    };
    for missing in [None, Some("")] {
        let output = run(missing).wait_with_output().unwrap();
        assert_stopped(
            &home,
            &output,
            EXIT_REFUSED,
            "does not say which conversation",
        );
    }
    // None of those asked anything: the first question is this one's.
    let child = run(Some("a-9"));
    assert_eq!(serve(&endpoint, browser("own")).conversation, "a-9");
    assert!(child.wait_with_output().unwrap().status.success());
}

fn each_refusal_is_one_line() {
    let home = Home::new();
    let open = || home.helper().args(["open", "x"]).spawn().unwrap();
    let no_browser = "This session has no browser";
    let output = open().wait_with_output().unwrap();
    assert_stopped(&home, &output, EXIT_REFUSED, no_browser);

    let endpoint = home.publish();
    for (answer, code, text) in [
        (
            Answer::Refused("Its tab\nis closed.".to_owned()),
            EXIT_REFUSED,
            "Its tab is closed.",
        ),
        (
            Answer::NotReady("Still downloading.".to_owned()),
            EXIT_TRY_AGAIN,
            "Still downloading.",
        ),
        (Answer::Unknown, EXIT_REFUSED, no_browser),
        (
            Answer::Run {
                cli: home.folder.path().join("absent"),
                env: Vec::new(),
            },
            EXIT_REFUSED,
            "could not be started",
        ),
    ] {
        let child = open();
        serve(&endpoint, answer);
        assert_stopped(&home, &child.wait_with_output().unwrap(), code, text);
    }

    fs::remove_file(home.helper.with_file_name(AGENT_FILE)).unwrap();
    let output = open().wait_with_output().unwrap();
    assert_stopped(&home, &output, EXIT_REFUSED, "skill is incomplete");
}

fn commands_without_a_browser() {
    let home = Home::new();
    // Neither the agent nor its conversation matters.
    fs::remove_file(home.helper.with_file_name(AGENT_FILE)).unwrap();
    let run = |arguments: &[&str]| {
        let mut command = home.command(&home.helper);
        command
            .args(arguments)
            .env("AGENT_BROWSER_SESSION", "inherited");
        command.output().unwrap()
    };
    let output = run(&["--help"]);
    assert_stopped(&home, &output, EXIT_REFUSED, "This session has no browser");
    let endpoint = home.publish();
    for arguments in [&[][..], &["skills", "get", "core"], &["open", "--help"]] {
        assert!(run(arguments).status.success());
        assert_eq!(home.reported("arg"), arguments);
        assert_eq!(home.reported("env"), [""; 0]);
    }
    // Nobody was asked: closing leaves no question behind.
    thread::scope(|scope| {
        let next = scope.spawn(|| endpoint.next().is_none());
        thread::sleep(Duration::from_millis(50));
        endpoint.close();
        assert!(next.join().unwrap());
    });
}

fn a_file_of_an_ended_made() {
    let home = Home::new();
    let folder = home.data_dir.join("browser").join("instances");
    // Its process id is the one of this process, which runs.
    let ended = home.publish();
    let entry = fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap())
        .find(|entry| entry.file_type().unwrap().is_file())
        .unwrap();
    let name = entry.file_name().into_string().unwrap();
    let content = read_private_metadata(&folder, &name, 4096)
        .unwrap()
        .unwrap();
    drop(ended);
    assert!(!folder.join(&name).exists());
    write_private_metadata_atomic(&folder, &name, &content, 4096).unwrap();
    for arguments in [["open", "x"], ["skills", "list"]] {
        let output = home.helper().args(arguments).output().unwrap();
        assert_stopped(&home, &output, EXIT_REFUSED, "This session has no browser");
    }
    let endpoint = home.publish();
    let child = home.helper().arg("open").spawn().unwrap();
    serve(&endpoint, browser("own"));
    assert!(child.wait_with_output().unwrap().status.success());
}

fn a_held_command() {
    let home = Home::new();
    let endpoint = home.publish();
    let mut held = home.helper().arg("first").spawn().unwrap();
    let Some(Incoming::Claim(_, reply)) = endpoint.next() else {
        panic!("a claim comes first");
    };
    reply.send(Claim::Ancestor { distance: 0 });
    let Some(Incoming::Command(_, open)) = endpoint.next() else {
        panic!("then the command");
    };
    let other = home.helper().arg("second").spawn().unwrap();
    serve(&endpoint, browser("own"));
    assert!(other.wait_with_output().unwrap().status.success());
    assert_eq!(home.reported("arg"), ["second"]);
    assert!(held.try_wait().unwrap().is_none(), "it still waits");
    assert!(!open.is_gone());
    held.kill().unwrap();
    held.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !open.is_gone() {
        assert!(Instant::now() < deadline, "it is not noticed");
        thread::sleep(Duration::from_millis(20));
    }
    open.send(Answer::Unknown);
}

/// The browser runs on after the command that started it. An agent that reads
/// the command's output must not wait for the browser's end.
fn a_process_left_behind() {
    let home = Home::new();
    let endpoint = home.publish();
    let child = home.helper().arg("open").env(LEAVES, "1").spawn().unwrap();
    serve(&endpoint, browser("own"));
    let answered = Instant::now();
    assert!(child.wait_with_output().unwrap().status.success());
    assert!(answered.elapsed() < STAYS / 2, "{:?}", answered.elapsed());
}

fn a_page_dropped_at_the_start() {
    let home = Home::new();
    let note = home.folder.path().join("profile/DevToolsActivePort");
    fs::create_dir(note.parent().unwrap()).unwrap();
    let dropped = home.folder.path().join("dropped");
    // How long ago Chrome started, how many pages it drops, and then how
    // often the command runs and whether it succeeds.
    for (ago, drops, runs, passes) in [
        (Some(0), 0, 1, true),
        (Some(0), 1, 2, true),
        (Some(0), 2, 2, false),
        (Some(60), 1, 1, false),
        (None, 1, 1, false),
    ] {
        let _ = fs::remove_file(&dropped);
        let _ = fs::remove_file(&note);
        if let Some(ago) = ago {
            let file = fs::File::create(&note).unwrap();
            let started = std::time::SystemTime::now() - Duration::from_secs(ago);
            file.set_modified(started).unwrap();
        }
        let mut command = home.command(&std::env::current_exe().unwrap());
        command.arg("open").env(DROPPED, &dropped);
        let output =
            output_with_repeat(command.env(DROPS, drops.to_string()), home.folder.path()).unwrap();
        let case = format!("{ago:?} {drops}: {output:?}");
        assert_eq!(output.status.success(), passes, "{case}");
        let ran = fs::read_to_string(&dropped).unwrap().lines().count();
        assert_eq!(ran, runs, "{case}");
    }

    // An agent's command. Only Chrome on Windows drops pages.
    fs::write(&note, "1").unwrap();
    fs::remove_file(&dropped).unwrap();
    let endpoint = home.publish();
    let mut command = home.helper();
    command.args(["open", "x"]).env(DROPPED, &dropped);
    let child = command.env(DROPS, "1").spawn().unwrap();
    let Answer::Run { cli, mut env } = browser("own") else {
        unreachable!();
    };
    let folder = home.folder.path().into();
    env.push(("AGENT_BROWSER_SOCKET_DIR".into(), folder));
    serve(&endpoint, Answer::Run { cli, env });
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.success(), cfg!(windows), "{output:?}");
    if cfg!(windows) {
        assert_eq!(output.stderr, b"from the CLI");
    }
}

/// As agents sandbox their commands: reading is allowed, connecting is not.
#[cfg(target_os = "macos")]
fn a_real_sandbox() {
    let home = Home::new();
    let _endpoint = home.publish();
    let output = home
        .command(Path::new("/usr/bin/sandbox-exec"))
        .args(["-p", "(version 1)(allow default)(deny network*)"])
        .arg(&home.helper)
        .args(["open", "x"])
        .env("ALPHA_ID", "a-1")
        .output()
        .unwrap();
    assert_stopped(&home, &output, EXIT_REFUSED, "outside the sandbox");
}
