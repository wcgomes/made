//! The packaged `made-desktop` helper against real published endpoints.
//!
//! Without the test harness, because this program is also the desktop CLI that
//! the helper runs: it reports what it got and touches no application.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::Duration,
};

use made_platform::browser_endpoint::{Answer, Claim, Endpoint, Incoming, Request, Tool};
use made_platform::desktop_access::own_process_trusted;
use made_platform::desktop_helper::{AGENT_FILE, EXIT_REFUSED, EXIT_TRY_AGAIN};
use made_platform::{AppPaths, PathsInputs, PlatformFamily};

/// Makes this program the CLI, and names the file for its report.
const REPORT: &str = "MADE_TEST_CLI_REPORT";

fn main() {
    if let Some(report) = std::env::var_os(REPORT) {
        return cli(Path::new(&report));
    }
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let tests: &[(&str, fn())] = &[
        ("an_allowed_command_becomes_the_tool", an_allowed_command),
        ("guides_while_off", guides_while_off),
        ("session_outside_made", session_outside_made),
        (
            "debugging_port_in_a_batch_runs_nothing",
            debugging_port_in_a_batch,
        ),
        ("refusals_ask_no_made", refusals_ask_no_made),
        ("each_answer_of_made_is_one_line", each_answer_is_one_line),
        ("the_tools_do_not_meet", the_tools_do_not_meet),
        #[cfg(target_os = "macos")]
        (
            "a_sandbox_is_named_and_no_permission",
            a_sandbox_is_named_and_no_permission,
        ),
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

fn cli(report: &Path) {
    let mut lines: Vec<_> = std::env::args().skip(1).collect();
    lines.push("--- env".to_owned());
    let mut variables: Vec<_> = std::env::vars()
        .filter(|(name, _)| {
            // Runners have others that start with `AGENT_`.
            let tool = ["AGENT_BROWSER_", "AGENT_DESKTOP_"];
            tool.iter().any(|it| name.starts_with(it)) || name == "CI" || name == "NODE_OPTIONS"
        })
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    variables.sort();
    lines.extend(variables);
    fs::write(report, lines.join("\n")).unwrap();
    std::process::exit(43);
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
        let built = Path::new(env!("CARGO_BIN_EXE_made-desktop"));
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

    fn publish(&self, tool: Tool) -> Endpoint {
        Endpoint::publish(&self.data_dir, tool, &std::env::current_exe().unwrap()).unwrap()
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
            .env("ALPHA_ID", "a-1")
            .env("CI", "1")
            // Whoever starts the agent may have set these.
            .env("AGENT_DESKTOP_HOME", "/inherited")
            .env("AGENT_DESKTOP_SESSION", "inherited")
            .env("AGENT_DESKTOP_LATER_ADDED", "x")
            .env("AGENT_BROWSER_SESSION", "other tool")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, arguments: &[&str]) -> Output {
        self.command(&self.helper).args(arguments).output().unwrap()
    }

    /// The tool ran with these arguments and these variables of its own.
    fn assert_ran(&self, output: &Output, arguments: &[&str], variables: &[&str]) {
        let message = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(43), "{message}");
        let report = fs::read_to_string(self.report()).unwrap();
        let mut expected = arguments.to_vec();
        expected.extend(["--- env", "AGENT_BROWSER_SESSION=other tool"]);
        expected.extend(variables);
        expected.push("CI=1");
        assert_eq!(report.lines().collect::<Vec<_>>(), expected);
    }

    fn assert_stopped(&self, output: &Output, code: i32, text: &str) {
        let message = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(code), "{message}");
        assert!(message.contains(text), "{message}");
        assert_eq!(message.lines().count(), 1, "{message}");
        assert!(output.stdout.is_empty());
        assert!(!self.report().exists(), "the tool ran");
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

/// No helper left a question at `endpoint`.
fn assert_not_asked(endpoint: &Endpoint) {
    thread::scope(|scope| {
        let next = scope.spawn(|| endpoint.next().is_none());
        thread::sleep(Duration::from_millis(50));
        endpoint.close();
        assert!(next.join().unwrap());
    });
}

fn allowed() -> Answer {
    Answer::Run {
        cli: std::env::current_exe().unwrap(),
        env: vec![
            ("AGENT_DESKTOP_HOME".into(), "/of made".into()),
            ("AGENT_DESKTOP_SESSION".into(), "made-1-a".into()),
        ],
    }
}

fn an_allowed_command() {
    let home = Home::new();
    let endpoint = home.publish(Tool::Desktop);
    let arguments = ["type", "@s1:e2", "--wait-for", "a b", "--", "--session"];
    for (arguments, application) in [
        (
            &["snapshot", "-i", "--app", "TextEdit"][..],
            Some("TextEdit"),
        ),
        (&arguments, None),
    ] {
        // An application that it launches would open the port.
        let child = home
            .command(&home.helper)
            .env("NODE_OPTIONS", "--inspect")
            .args(arguments)
            .spawn()
            .unwrap();
        let request = serve(&endpoint, allowed());
        assert_eq!(request.agent, "alpha");
        assert_eq!(request.conversation, "a-1");
        assert_eq!(request.application.as_deref(), application);
        assert_eq!(request.ancestors[0], std::process::id());
        let output = child.wait_with_output().unwrap();
        if own_process_trusted() {
            home.assert_ran(
                &output,
                arguments,
                &[
                    "AGENT_DESKTOP_HOME=/of made",
                    "AGENT_DESKTOP_SESSION=made-1-a",
                ],
            );
        } else {
            // A macOS where whoever runs the tests lacks the permission.
            home.assert_stopped(&output, EXIT_TRY_AGAIN, "started outside Made");
        }
    }
}

fn guides_while_off() {
    let home = Home::new();
    // Neither the agent nor its conversation matters.
    fs::remove_file(home.helper.with_file_name(AGENT_FILE)).unwrap();
    let endpoint = home.publish(Tool::Desktop);
    for arguments in [
        &["skills", "get", "platform"][..],
        &["version"],
        &["snapshot", "--help"],
        &[],
    ] {
        home.assert_ran(&home.run(arguments), arguments, &[]);
    }
    assert_not_asked(&endpoint);
}

fn session_outside_made() {
    let home = Home::new();
    let none = "This session has no desktop control";
    for arguments in [&["snapshot"][..], &["skills", "get", "desktop"]] {
        home.assert_stopped(&home.run(arguments), EXIT_REFUSED, none);
    }
    // A Made runs, but shows this conversation in no tab.
    let endpoint = home.publish(Tool::Desktop);
    let child = home.command(&home.helper).arg("snapshot").spawn().unwrap();
    let Some(Incoming::Claim(_, reply)) = endpoint.next() else {
        panic!("a claim comes first");
    };
    reply.send(Claim::None);
    home.assert_stopped(&child.wait_with_output().unwrap(), EXIT_REFUSED, none);
    assert_not_asked(&endpoint);
}

fn debugging_port_in_a_batch() {
    let home = Home::new();
    let endpoint = home.publish(Tool::Desktop);
    let steps = r#"[{"command":"snapshot","args":{"app":"Notes"}},
        {"command":"launch","args":{"app":"App","args":["--remote-debugging-port=9222"]}}]"#;
    let output = home.run(&["batch", steps]);
    home.assert_stopped(&output, EXIT_REFUSED, "debugging port");
    // Made would have allowed it, but nobody asked.
    assert_not_asked(&endpoint);
}

fn refusals_ask_no_made() {
    let home = Home::new();
    let endpoint = home.publish(Tool::Desktop);
    for (arguments, text) in [
        (&["sandbox", "create", "secret"][..], "sandboxes"),
        (&["--headed", "mcp"], "MCP server"),
        (&["session", "start", "--help"], "session of this"),
        (&["snapshot", "--session=secret"], "session of this"),
        (&["snapshot", "--trace", "secret"], "no trace"),
        (&["permissions", "--guide"], "Screen Recording"),
        (&["launch", "secret", "--cdp"], "debugging port"),
        (&["batch", "secret"], "JSON array"),
        (&["--secret", "snapshot"], "option before"),
    ] {
        let output = home.run(arguments);
        home.assert_stopped(&output, EXIT_REFUSED, text);
        assert!(!String::from_utf8_lossy(&output.stderr).contains("secret"));
    }
    assert_not_asked(&endpoint);
}

fn each_answer_is_one_line() {
    let home = Home::new();
    let endpoint = home.publish(Tool::Desktop);
    let off = "Ask the user to click\nAgent Desktop.";
    for (answer, code, text) in [
        (
            Answer::NotReady(off.to_owned()),
            EXIT_TRY_AGAIN,
            "Ask the user to click Agent Desktop.",
        ),
        (
            Answer::Refused("No accessibility service.".to_owned()),
            EXIT_REFUSED,
            "No accessibility service.",
        ),
        (
            Answer::Unknown,
            EXIT_REFUSED,
            "This session has no desktop control",
        ),
    ] {
        let child = home.command(&home.helper).arg("snapshot").spawn().unwrap();
        serve(&endpoint, answer);
        home.assert_stopped(&child.wait_with_output().unwrap(), code, text);
    }
}

/// A Made that only has browsers gives no desktop, and is not even asked.
fn the_tools_do_not_meet() {
    let home = Home::new();
    let browser = home.publish(Tool::Browser);
    for arguments in [["snapshot", "-i"], ["skills", "list"]] {
        let output = home.run(&arguments);
        home.assert_stopped(&output, EXIT_REFUSED, "This session has no desktop control");
    }
    assert_not_asked(&browser);
}

/// AD-03, `Codex sandbox`: reading is allowed, connecting is not.
#[cfg(target_os = "macos")]
fn a_sandbox_is_named_and_no_permission() {
    let home = Home::new();
    let _endpoint = home.publish(Tool::Desktop);
    let run = |arguments: &[&str]| {
        home.command(Path::new("/usr/bin/sandbox-exec"))
            .args(["-p", "(version 1)(allow default)(deny network*)"])
            .arg(&home.helper)
            .args(arguments)
            .output()
            .unwrap()
    };
    let output = run(&["snapshot", "-i"]);
    home.assert_stopped(&output, EXIT_REFUSED, "outside the sandbox");
    let message = String::from_utf8_lossy(&output.stderr).to_lowercase();
    assert!(!message.contains("permission"), "{message}");
    // The guides need no answer of Made.
    let guide = ["skills", "get", "desktop"];
    home.assert_ran(&run(&guide), &guide, &[]);
}
