//! The `made-browser` helper, which an agent runs to use the browser of its
//! conversation.
//!
//! What it does with a command is in [`crate::agent_helper`]. Here is what is
//! said about a browser, which commands need none, and what Chrome needs.
#[cfg(windows)]
use crate::agent_helper::{run_to_end, Launch};
use crate::agent_helper::{try_again, Helper, Need, Stop, Texts};
use crate::browser_endpoint::Tool;
use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, SystemTime},
};

pub use crate::agent_helper::{AGENT_FILE, CLAIM_LIMIT, EXIT_REFUSED, EXIT_TRY_AGAIN};

/// How long after its start a browser can still drop a page.
const STARTING: Duration = Duration::from_secs(5);

const NO_MADE: &str = "This session has no browser: it needs a running Made that shows this \
    conversation in a tab.";
const UNKNOWN: &str = "This session has no browser because no open Made tab is known to show its \
    conversation: ask the user to show it in a Made tab or, if it is already there, to send \
    another message, then run the command again.";
const UNNAMED: &str = "This session has no browser because the agent does not say which \
    conversation the command belongs to: ask the user to start the agent in a Made tab.";
const SANDBOX: &str = "The sandbox blocked the connection to this session's browser: ask the \
    user to approve running this command outside the sandbox or, if your settings do not let you \
    ask, to allow it in the agent's permission settings for this folder.";
const OTHER_VERSION: &str = "The made-browser skill does not match the running Made and must be \
    updated: ask the user to restart Made and then this session.";
const INCOMPLETE: &str = "The made-browser skill is incomplete: ask the user to restart Made, \
    which installs it again.";
const NO_CLI: &str = "Made's browser command could not be started: ask the user to restart Made.";
const NOT_READY: &str = "The browser is not ready because Made waits for the user's answer in \
    the browser panel or still downloads the browser: tell the user, then run this command again.";
const NOT_SENT: &str =
    "The browser is not on this server yet: run a command that uses it, such as \
    `open about:blank`, so that Made asks the user for it, then run this command again.";
const NO_ANSWER: &str = "Made did not answer: run this command again, and tell the user if it \
    keeps failing.";

const BROWSER: Helper = Helper {
    tool: Tool::Browser,
    texts: Texts {
        no_made: NO_MADE,
        unknown: UNKNOWN,
        unnamed: UNNAMED,
        sandbox: SANDBOX,
        other_version: OTHER_VERSION,
        incomplete: INCOMPLETE,
        no_cli: NO_CLI,
        not_ready: NOT_READY,
        // Only the Made of an SSH tab may lack it.
        absent: || try_again(NOT_SENT),
        no_answer: NO_ANSWER,
    },
    // With it the CLI turns Chrome's sandbox off.
    removed: &["CI"],
    rules,
    allowed: || Ok(()),
    #[cfg(windows)]
    run: run_cli,
};

/// The whole program. Returns its exit code, unless the CLI took its place.
#[must_use]
pub fn run() -> i32 {
    BROWSER.run()
}

fn rules(arguments: &[OsString]) -> Result<Need, Stop> {
    Ok(if needs_no_browser(arguments) {
        Need::Cli
    } else {
        Need::Conversation { application: None }
    })
}

/// Whether the CLI answers this without a browser. In doubt it does not: then
/// the command goes to the conversation's browser and never to another one.
fn needs_no_browser(arguments: &[OsString]) -> bool {
    let Some(first) = arguments.first() else {
        return true;
    };
    let is = |argument: &OsStr, words: &[&str]| words.iter().any(|word| argument == *word);
    let asks = |argument: &OsStr| is(argument, &["--help", "-h", "--version", "-V"]);
    if asks(first) || is(first, &["help", "version", "install", "upgrade", "skills"]) {
        return true;
    }
    // After an option it can be that option's value, and after `--` it is text.
    arguments
        .windows(2)
        .take_while(|pair| pair[1] != "--")
        .any(|pair| asks(&pair[1]) && !pair[0].as_encoded_bytes().starts_with(b"-"))
}

#[cfg(windows)]
fn run_cli(launch: &Launch, arguments: &[OsString], mut command: Command) -> io::Result<i32> {
    use std::io::Write;
    let opens = |argument: &OsString| ["open", "goto", "navigate"].iter().any(|it| argument == it);
    if !arguments.iter().any(opens) {
        return run_to_end(command);
    }
    let output = output_with_repeat(
        command.stdin(std::process::Stdio::inherit()),
        folder(launch),
    )?;
    let _ = io::stdout().write_all(&output.stdout);
    let _ = io::stderr().write_all(&output.stderr);
    Ok(output.status.code().unwrap_or(EXIT_TRY_AGAIN))
}

/// The folder of the browser of `launch`.
#[cfg(windows)]
fn folder(launch: &Launch) -> &Path {
    let mut pairs = launch.env.iter();
    let found = pairs.find(|(name, _)| name == "AGENT_BROWSER_SOCKET_DIR");
    Path::new(
        found
            .map(|(_, value)| value.as_os_str())
            .unwrap_or_default(),
    )
}

/// The file where the Chrome of the browser in `folder` noted its port when it
/// started, and when that was. The CLI's own files may be older than Chrome.
pub fn chrome_note(folder: &Path) -> Option<(SystemTime, PathBuf)> {
    let profiles = std::fs::read_dir(folder).ok()?.flatten();
    let notes = profiles.filter_map(|profile| {
        let note = profile.path().join("DevToolsActivePort");
        let written = std::fs::metadata(&note).and_then(|note| note.modified());
        Some((written.ok()?, note))
    });
    // One that crashed may have left its profile.
    notes.max()
}

/// Run a command of the CLI for the browser in `folder` and take its output.
///
/// Chrome on Windows, with its sandbox, often drops the first page it is asked
/// for while it still starts (`ERR_ABORTED`), before anything is sent. Such a
/// command runs once more. A download gives the same error and cannot be told
/// from it then, so this is only for Windows, and only for a Chrome that has
/// just started.
///
/// # Errors
///
/// Fails when the CLI cannot be run.
pub fn output_with_repeat(command: &mut Command, folder: &Path) -> io::Result<Output> {
    let asked = SystemTime::now();
    let output = command.output()?;
    let dropped =
        |text: &[u8]| String::from_utf8_lossy(text).contains("Navigation failed: net::ERR_ABORTED");
    let starting = || chrome_note(folder).is_some_and(|(started, _)| started + STARTING > asked);
    // With `--json` the CLI reports errors in its output.
    if !output.status.success()
        && (dropped(&output.stderr) || dropped(&output.stdout))
        && starting()
    {
        return command.output();
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_helper::{conversation, parse_agent, refused, Claimed, Launch, Limits};
    use crate::browser_endpoint::{Answer, Claim, Endpoint, Incoming, Received, Request};
    use std::{sync::mpsc, sync::Arc, thread, time::Instant};

    /// For questions that are all answered, however busy the machine is.
    const PATIENT: Limits = Limits {
        claim: Duration::from_secs(60),
        others: Duration::from_secs(20),
        total: Duration::from_secs(60),
    };

    /// A running Made that claims `claim` and gives every command `answer`.
    /// Without one it keeps the question open.
    struct Made {
        endpoint: Arc<Endpoint>,
        commands: mpsc::Receiver<Request>,
    }

    impl Made {
        fn start(data_dir: &Path, claim: Option<Claim>, answer: Option<Answer>) -> Self {
            let endpoint =
                Arc::new(Endpoint::publish(data_dir, Tool::Browser, Path::new("/cli")).unwrap());
            let (asked, commands) = mpsc::channel();
            let own = Arc::clone(&endpoint);
            thread::spawn(move || {
                let mut open = Vec::new();
                while let Some(incoming) = own.next() {
                    match incoming {
                        Incoming::Claim(_, reply) => match claim {
                            Some(claim) => reply.send(claim),
                            None => open.push(Incoming::Claim(request(), reply)),
                        },
                        Incoming::Command(request, reply) => {
                            let _ = asked.send(request.clone());
                            match &answer {
                                Some(answer) => reply.send(answer.clone()),
                                None => open.push(Incoming::Command(request, reply)),
                            }
                        }
                    }
                }
            });
            Self { endpoint, commands }
        }

        fn asked(&self) -> usize {
            self.commands.try_iter().count()
        }
    }

    impl Drop for Made {
        fn drop(&mut self) {
            self.endpoint.close();
        }
    }

    fn request() -> Request {
        Request {
            agent: "claude-code".to_owned(),
            conversation: "abc-123".to_owned(),
            application: None,
            ancestors: vec![30, 20],
        }
    }

    fn ask(
        data_dir: &Path,
        request: &Request,
        started: Instant,
        limits: &Limits,
    ) -> Result<Launch, Stop> {
        BROWSER.ask(data_dir, request, started, limits)
    }

    fn any_cli(data_dir: &Path, timeout: Duration) -> Result<Launch, Stop> {
        BROWSER.any_cli(data_dir, timeout)
    }

    fn best_claim(claims: &[Claimed]) -> Result<usize, Stop> {
        BROWSER.best_claim(claims)
    }

    fn run_with(name: &str) -> Answer {
        Answer::Run {
            cli: "/cli".into(),
            env: vec![("AGENT_BROWSER_SESSION".into(), name.into())],
        }
    }

    fn ask_all(data_dir: &Path) -> Result<Launch, Stop> {
        ask(data_dir, &request(), Instant::now(), &PATIENT)
    }

    fn session(launch: Result<Launch, Stop>) -> OsString {
        launch.unwrap().env.remove(0).1
    }

    #[test]
    fn each_answer_has_its_outcome() {
        let cases = [
            (Answer::Refused("No\nroom.".to_owned()), refused("No room.")),
            (Answer::NotReady("Wait.".to_owned()), try_again("Wait.")),
            (Answer::Unknown, refused(UNKNOWN)),
        ];
        for (answer, stop) in cases {
            let data = tempfile::tempdir().unwrap();
            let _made = Made::start(data.path(), Some(Claim::InUse), Some(answer));
            assert_eq!(ask_all(data.path()), Err(stop));
        }
        let data = tempfile::tempdir().unwrap();
        let made = Made::start(data.path(), Some(Claim::InUse), Some(run_with("a")));
        assert_eq!(session(ask_all(data.path())), "a");
        assert_eq!(made.commands.try_iter().collect::<Vec<_>>(), [request()]);
    }

    #[test]
    fn without_a_made_there_is_no_browser() {
        let data = tempfile::tempdir().unwrap();
        assert_eq!(ask_all(data.path()), Err(refused(NO_MADE)));
        assert_eq!(any_cli(data.path(), PATIENT.claim), Err(refused(NO_MADE)));
        drop(Made::start(data.path(), None, None));
        assert_eq!(ask_all(data.path()), Err(refused(NO_MADE)));
    }

    #[test]
    fn the_strongest_claim_gets_the_only_command() {
        let shown = |ago| Claim::Shown {
            ago: Duration::from_secs(ago),
        };
        let above = |distance| Claim::Ancestor { distance };
        let order = [
            Claim::InUse,
            shown(1),
            shown(60),
            above(0),
            above(4),
            Claim::None,
        ];
        thread::scope(|scope| {
            for first in 0..order.len() - 1 {
                scope.spawn(move || {
                    let data = tempfile::tempdir().unwrap();
                    let mades: Vec<_> = order[first..]
                        .iter()
                        .enumerate()
                        .rev()
                        .map(|(place, claim)| {
                            let answer = run_with(&place.to_string());
                            (place, Made::start(data.path(), Some(*claim), Some(answer)))
                        })
                        .collect();
                    assert_eq!(session(ask_all(data.path())), "0", "from {first}");
                    for (place, made) in &mades {
                        assert_eq!(made.asked(), usize::from(*place == 0));
                    }
                });
            }
        });
    }

    #[test]
    fn a_silent_made_delays_only_a_little_and_is_not_taken_for_a_no() {
        let data = tempfile::tempdir().unwrap();
        let _silent = Made::start(data.path(), None, None);
        let nobody = Made::start(data.path(), Some(Claim::None), None);
        let short = Limits {
            claim: Duration::from_millis(300),
            ..PATIENT
        };
        let ask = |limits| ask(data.path(), &request(), Instant::now(), limits);
        assert_eq!(ask(&short), Err(try_again(NO_ANSWER)));
        assert_eq!(nobody.asked(), 0);
        let _knows = Made::start(data.path(), Some(Claim::InUse), Some(run_with("a")));
        let started = Instant::now();
        let launch = ask(&Limits {
            others: Duration::from_millis(100),
            ..PATIENT
        });
        assert_eq!(session(launch), "a");
        assert!(started.elapsed() < PATIENT.claim / 2);
    }

    #[test]
    fn nobody_who_knows_the_conversation_is_a_refusal() {
        let data = tempfile::tempdir().unwrap();
        let mades = [(); 2].map(|()| Made::start(data.path(), Some(Claim::None), None));
        assert_eq!(ask_all(data.path()), Err(refused(UNKNOWN)));
        assert!(mades.iter().all(|made| made.asked() == 0));
    }

    #[test]
    fn a_command_that_stays_open_ends_at_the_limit_and_made_notices() {
        let data = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::publish(data.path(), Tool::Browser, Path::new("/cli")).unwrap();
        let short = Limits {
            total: Duration::from_millis(1500),
            ..PATIENT
        };
        let started = Instant::now();
        let open = thread::scope(|scope| {
            let helper = scope.spawn(|| ask(data.path(), &request(), started, &short));
            let Some(Incoming::Claim(_, reply)) = endpoint.next() else {
                panic!("no claim is asked");
            };
            reply.send(Claim::InUse);
            let Some(Incoming::Command(_, open)) = endpoint.next() else {
                panic!("no command is asked");
            };
            assert!(!open.is_gone());
            assert_eq!(helper.join().unwrap(), Err(try_again(NOT_READY)));
            open
        });
        assert!(started.elapsed() >= short.total);
        // On Windows the connection ends with the helper's process, which here
        // is the test's. `tests/browser_helper.rs` ends a real one.
        #[cfg(unix)]
        {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !open.is_gone() {
                assert!(Instant::now() < deadline, "it is not noticed");
                thread::sleep(Duration::from_millis(20));
            }
        }
        open.send(Answer::Unknown);
    }

    #[test]
    fn a_made_that_quits_while_a_command_waits_ends_the_wait() {
        let data = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::publish(data.path(), Tool::Browser, Path::new("/cli")).unwrap();
        thread::scope(|scope| {
            let helper = scope.spawn(|| ask_all(data.path()));
            if let Some(Incoming::Claim(_, reply)) = endpoint.next() {
                reply.send(Claim::InUse);
            }
            drop(endpoint.next());
            assert_eq!(helper.join().unwrap(), Err(try_again(NO_ANSWER)));
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_forbidden_connection_or_folder_is_the_sandbox() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let knows = Made::start(data.path(), Some(Claim::InUse), Some(run_with("a")));
        let blocked = Made::start(data.path(), Some(Claim::InUse), Some(run_with("b")));
        let forbid = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let folder = data.path().join("browser/instances");
        let sockets: Vec<_> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().path().join("made.sock"))
            .filter(|path| path.exists())
            .collect();
        assert_eq!(sockets.len(), 2);
        forbid(&sockets[1], 0o000);
        assert_eq!(ask_all(data.path()), Err(refused(SANDBOX)));
        assert_eq!(knows.asked() + blocked.asked(), 0);
        forbid(&folder, 0o000);
        assert_eq!(ask_all(data.path()), Err(refused(SANDBOX)));
        assert_eq!(any_cli(data.path(), PATIENT.claim), Err(refused(SANDBOX)));
        forbid(&folder, 0o700);
    }

    #[test]
    fn a_made_of_another_version_asks_for_an_update_unless_one_claims() {
        let answer = |claims: &[Claimed]| best_claim(claims);
        let ended = || -> Claimed { Err(io::ErrorKind::NotFound.into()) };
        assert_eq!(
            answer(&[
                ended(),
                Ok(Received::Answer(Claim::None)),
                Ok(Received::OtherVersion),
            ]),
            Err(refused(OTHER_VERSION))
        );
        assert_eq!(
            answer(&[
                Ok(Received::OtherVersion),
                ended(),
                Ok(Received::Answer(Claim::InUse)),
                Ok(Received::Answer(Claim::InUse)),
            ]),
            Ok(2)
        );
        assert_eq!(answer(&[ended()]), Err(refused(NO_MADE)));
    }

    #[test]
    fn only_commands_that_certainly_need_no_browser_skip_made() {
        let skips = |line: &str| {
            let arguments: Vec<OsString> = line.split_whitespace().map(OsString::from).collect();
            needs_no_browser(&arguments)
        };
        for line in [
            "",
            "help",
            "version",
            "--help",
            "-h",
            "--version",
            "-V",
            "install --with-deps",
            "upgrade",
            "skills get core",
            "open --help",
            "fill #q -h",
            "--session x --help",
        ] {
            assert!(skips(line), "{line}");
        }
        for line in [
            "open localhost:3000",
            "click install",
            "fill #q help",
            "fill #q -- --help",
            // The CLI takes these as the option's value and starts a browser.
            "open x --session --help",
            "--session --help open x",
            "open x --args -h",
        ] {
            assert!(!skips(line), "{line}");
        }
    }

    #[test]
    fn the_agent_file_has_a_key_and_a_variable() {
        let agent = |content| parse_agent(content);
        let expected = Some(("claude-code".to_owned(), "SOME_ID".to_owned()));
        assert_eq!(agent("claude-code\nSOME_ID\n"), expected);
        assert_eq!(agent("claude-code SOME_ID\r\n"), expected);
        for bad in ["", "claude-code", "a b c", "a B=C", "a/b C", "a é"] {
            assert_eq!(agent(bad), None, "{bad}");
        }
        assert_eq!(conversation("".into()), None);
        assert_eq!(conversation("a\nb".into()), None);
        assert_eq!(conversation("x".repeat(513).into()), None);
        assert_eq!(conversation("a b".into()).as_deref(), Some("a b"));
    }

    #[test]
    fn every_message_is_one_sentence() {
        for message in [
            NO_MADE,
            UNKNOWN,
            UNNAMED,
            SANDBOX,
            OTHER_VERSION,
            INCOMPLETE,
            NO_CLI,
            NOT_READY,
            NO_ANSWER,
        ] {
            assert!(message.ends_with('.'), "{message}");
            assert_eq!(message.matches('.').count(), 1, "{message}");
            assert!(!message.contains("  ") && !message.contains('\n'));
        }
    }
}
