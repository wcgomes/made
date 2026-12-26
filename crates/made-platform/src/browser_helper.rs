//! The `made-browser` helper, which an agent runs to use the browser of its
//! conversation.
//!
//! It comes with the skill of each agent and trusts nothing that the
//! environment says about a browser: it names its conversation to the running
//! Mades ([`crate::browser_endpoint`]) and becomes the browser CLI with the
//! settings that the right one answers. Arguments, streams and exit codes are
//! those of the CLI. When there is no answer to act on, it prints one sentence
//! for the agent and exits with [`EXIT_TRY_AGAIN`] or [`EXIT_REFUSED`].
//!
//! The file [`AGENT_FILE`] beside the executable has two words: the key of the
//! agent's integration, and the variable that names the conversation. No other
//! agent's variable is looked at, because a program can inherit one.
use crate::browser_endpoint::{
    instances, is_browser_variable, nobody_listens, Answer, Claim, Instance, Received, Request,
};
use crate::process::process_ancestors;
use crate::{AppPaths, PathsInputs, PlatformFamily};
use std::{
    ffi::{OsStr, OsString},
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime},
};

/// Beside the helper: which agent it belongs to.
pub const AGENT_FILE: &str = "agent";
/// Not now: Made waits for the user or did not answer.
pub const EXIT_TRY_AGAIN: i32 = 75;
/// This command gets no browser.
pub const EXIT_REFUSED: i32 = 77;
/// How long a Made has to answer with its claim.
pub const CLAIM_LIMIT: Duration = Duration::from_secs(5);

/// How long after its start a browser can still drop a page.
const STARTING: Duration = Duration::from_secs(5);
const MAX_ANCESTORS: usize = 32;
const MAX_CONVERSATION_BYTES: usize = 512;
/// Most of a reason from Made that is shown, in characters.
const MAX_REASON: usize = 500;

/// How long the helper waits.
struct Limits {
    /// For the claims of all Mades.
    claim: Duration,
    /// For the other claims, once a Made that knows the conversation answered.
    others: Duration,
    /// For everything, so that the agent's own limit does not end the command.
    total: Duration,
}

const LIMITS: Limits = Limits {
    claim: CLAIM_LIMIT,
    others: Duration::from_millis(300),
    total: Duration::from_secs(90),
};

/// Why the CLI does not run: what the agent reads, and the exit code.
#[derive(Debug, PartialEq, Eq)]
struct Stop {
    code: i32,
    message: String,
}

fn refused(message: &str) -> Stop {
    Stop {
        code: EXIT_REFUSED,
        message: message.to_owned(),
    }
}

fn try_again(message: &str) -> Stop {
    Stop {
        code: EXIT_TRY_AGAIN,
        message: message.to_owned(),
    }
}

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

/// The CLI to run and the variables it gets.
#[derive(Debug, PartialEq, Eq)]
struct Launch {
    cli: PathBuf,
    env: Vec<(OsString, OsString)>,
}

/// The whole program. Returns its exit code, unless the CLI took its place.
#[must_use]
pub fn run() -> i32 {
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    let stop = match launch(&arguments) {
        Ok(launch) => match become_cli(&launch, &arguments) {
            Ok(code) => return code,
            Err(_) => refused(NO_CLI),
        },
        Err(stop) => stop,
    };
    let _ = writeln!(io::stderr(), "{}", stop.message);
    stop.code
}

fn launch(arguments: &[OsString]) -> Result<Launch, Stop> {
    let data_dir = data_dir().ok_or_else(|| refused(NO_MADE))?;
    if needs_no_browser(arguments) {
        return any_cli(&data_dir, LIMITS.claim);
    }
    let started = Instant::now();
    let (agent, variable) = std::env::current_exe()
        .ok()
        .and_then(|own| std::fs::read_to_string(own.with_file_name(AGENT_FILE)).ok())
        .and_then(|content| parse_agent(&content))
        .ok_or_else(|| refused(INCOMPLETE))?;
    let request = Request {
        agent,
        conversation: std::env::var_os(variable)
            .and_then(conversation)
            .ok_or_else(|| refused(UNNAMED))?,
        ancestors: process_ancestors(std::process::id(), MAX_ANCESTORS),
    };
    ask(&data_dir, &request, started, &LIMITS)
}

/// The data folder of Made. A plugin folder for development has no part in it
/// and could make the whole answer fail.
fn data_dir() -> Option<PathBuf> {
    let mut inputs = PathsInputs::from_env(PlatformFamily::current());
    inputs.plugin_override = None;
    AppPaths::resolve(&inputs).ok().map(|paths| paths.data_dir)
}

fn parse_agent(content: &str) -> Option<(String, String)> {
    let mut words = content.split_whitespace();
    let (agent, variable) = (words.next()?, words.next()?);
    let plain = |word: &str, extra: u8| {
        word.len() <= 128
            && word
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == extra)
    };
    (words.next().is_none() && plain(agent, b'-') && plain(variable, b'_'))
        .then(|| (agent.to_owned(), variable.to_owned()))
}

fn conversation(value: OsString) -> Option<String> {
    let value = value.into_string().ok()?;
    (!value.is_empty()
        && value.len() <= MAX_CONVERSATION_BYTES
        && !value.chars().any(char::is_control))
    .then_some(value)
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

/// The CLI of any running Made, for a command that needs no browser.
fn any_cli(data_dir: &Path, timeout: Duration) -> Result<Launch, Stop> {
    let mut mades = instances(data_dir).map_err(|error| unreadable(&error))?;
    mades.retain(|made| !made.has_ended(timeout));
    let running = !mades.is_empty();
    mades
        .into_iter()
        .find(|made| made.cli.is_file())
        .map(|made| Launch {
            cli: made.cli,
            env: Vec::new(),
        })
        // Only the Made of an SSH tab may lack it.
        .ok_or_else(|| {
            if running {
                try_again(NOT_SENT)
            } else {
                refused(NO_MADE)
            }
        })
}

fn unreadable(error: &io::Error) -> Stop {
    if error.kind() == io::ErrorKind::PermissionDenied {
        refused(SANDBOX)
    } else {
        refused(NO_MADE)
    }
}

/// Find the Made that knows the conversation best, and ask it.
fn ask(
    data_dir: &Path,
    request: &Request,
    started: Instant,
    limits: &Limits,
) -> Result<Launch, Stop> {
    let mades = instances(data_dir).map_err(|error| unreadable(&error))?;
    let best = best_claim(&claims(&mades, request, limits))?;
    let left = limits.total.saturating_sub(started.elapsed());
    match mades[best].command(request, left) {
        Ok(Received::Answer(Answer::Run { cli, env })) => Ok(Launch { cli, env }),
        Ok(Received::Answer(Answer::Refused(reason))) => Err(refused(&one_line(&reason))),
        Ok(Received::Answer(Answer::NotReady(reason))) => Err(try_again(&one_line(&reason))),
        Ok(Received::Answer(Answer::Unknown)) => Err(refused(UNKNOWN)),
        Ok(Received::OtherVersion) => Err(refused(OTHER_VERSION)),
        Err(error) => Err(match error.kind() {
            io::ErrorKind::PermissionDenied => refused(SANDBOX),
            io::ErrorKind::TimedOut => try_again(NOT_READY),
            _ => try_again(NO_ANSWER),
        }),
    }
}

/// Text of Made as one bounded line of the terminal.
fn one_line(reason: &str) -> String {
    reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_REASON)
        .collect()
}

type Claimed = io::Result<Received<Claim>>;

/// Ask all `mades` at once. One that knows the conversation answers at once,
/// and one that does not may wait for it to appear: so the first claim of the
/// former kind leaves the others little time.
fn claims(mades: &[Instance], request: &Request, limits: &Limits) -> Vec<Claimed> {
    let mut claims: Vec<Claimed> = mades
        .iter()
        .map(|_| Err(io::ErrorKind::TimedOut.into()))
        .collect();
    let (sender, answers) = mpsc::channel();
    for (index, made) in mades.iter().enumerate() {
        let (sender, made, request) = (sender.clone(), made.clone(), request.clone());
        let limit = limits.claim;
        thread::spawn(move || {
            let _ = sender.send((index, made.claim(&request, limit)));
        });
    }
    drop(sender);
    let mut until = Instant::now() + limits.claim;
    while let Ok((index, claim)) =
        answers.recv_timeout(until.saturating_duration_since(Instant::now()))
    {
        if matches!(
            claim,
            Ok(Received::Answer(Claim::HasBrowser | Claim::Shown { .. }))
        ) {
            until = until.min(Instant::now() + limits.others);
        }
        claims[index] = claim;
    }
    claims
}

/// The place of the strongest claim, the first of equal ones.
fn best_claim(claims: &[Claimed]) -> Result<usize, Stop> {
    // A Made that may not be asked could be the right one. No other route is
    // tried around a sandbox.
    let blocked = |claim: &Claimed| matches!(claim, Err(error) if error.kind() == io::ErrorKind::PermissionDenied);
    if claims.iter().any(blocked) {
        return Err(refused(SANDBOX));
    }
    let strength = |claim: &Claimed| match claim {
        Ok(Received::Answer(Claim::HasBrowser)) => Some((0, Duration::ZERO, 0)),
        Ok(Received::Answer(Claim::Shown { ago })) => Some((1, *ago, 0)),
        Ok(Received::Answer(Claim::Ancestor { distance })) => Some((2, Duration::ZERO, *distance)),
        _ => None,
    };
    let best = claims
        .iter()
        .enumerate()
        .filter_map(|(index, claim)| Some((strength(claim)?, index)))
        .min();
    if let Some((_, index)) = best {
        return Ok(index);
    }
    let any = |test: fn(&Claimed) -> bool| claims.iter().any(test);
    Err(
        if any(|claim| matches!(claim, Ok(Received::OtherVersion))) {
            refused(OTHER_VERSION)
        } else if any(|claim| matches!(claim, Err(error) if !nobody_listens(error))) {
            try_again(NO_ANSWER)
        } else if any(Result::is_ok) {
            refused(UNKNOWN)
        } else {
            refused(NO_MADE)
        },
    )
}

/// Run the CLI in place of this process. Returns only when that failed.
#[cfg(unix)]
fn become_cli(launch: &Launch, arguments: &[OsString]) -> io::Result<i32> {
    use std::os::unix::process::CommandExt;
    Err(command(launch, arguments).exec())
}

/// Run the CLI and return its exit code.
#[cfg(windows)]
fn become_cli(launch: &Launch, arguments: &[OsString]) -> io::Result<i32> {
    keep_own_streams();
    let mut command = command(launch, arguments);
    let opens = |argument: &OsString| ["open", "goto", "navigate"].iter().any(|it| argument == it);
    if arguments.iter().any(opens) {
        let output = output_with_repeat(
            command.stdin(std::process::Stdio::inherit()),
            folder(launch),
        )?;
        let _ = io::stdout().write_all(&output.stdout);
        let _ = io::stderr().write_all(&output.stderr);
        return Ok(output.status.code().unwrap_or(EXIT_TRY_AGAIN));
    }
    let status = command.status()?;
    Ok(status.code().unwrap_or(EXIT_TRY_AGAIN))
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

/// The CLI gets copies of this process's streams. The originals must not reach
/// it as well: it would pass them on to its background process, and an agent
/// that reads the output would wait until the browser closes.
#[cfg(windows)]
fn keep_own_streams() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    let streams = [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ];
    for stream in streams.into_iter().filter(|stream| !stream.is_null()) {
        // SAFETY: the handle is this process's own and stays open. When it
        // fails, the stream is only passed on as before.
        unsafe {
            SetHandleInformation(stream.cast(), HANDLE_FLAG_INHERIT, 0);
        }
    }
}

fn command(launch: &Launch, arguments: &[OsString]) -> Command {
    let mut command = Command::new(&launch.cli);
    command.args(arguments);
    for (name, _) in std::env::vars_os().filter(|(name, _)| is_browser_variable(name)) {
        command.env_remove(name);
    }
    // With it the CLI turns Chrome's sandbox off.
    command.env_remove("CI");
    command.envs(launch.env.iter().map(|(name, value)| (name, value)));
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_endpoint::{Endpoint, Incoming};
    use std::sync::Arc;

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
            let endpoint = Arc::new(Endpoint::publish(data_dir, Path::new("/cli")).unwrap());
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
            ancestors: vec![30, 20],
        }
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
            let _made = Made::start(data.path(), Some(Claim::HasBrowser), Some(answer));
            assert_eq!(ask_all(data.path()), Err(stop));
        }
        let data = tempfile::tempdir().unwrap();
        let made = Made::start(data.path(), Some(Claim::HasBrowser), Some(run_with("a")));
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
            Claim::HasBrowser,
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
        let _knows = Made::start(data.path(), Some(Claim::HasBrowser), Some(run_with("a")));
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
        let endpoint = Endpoint::publish(data.path(), Path::new("/cli")).unwrap();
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
            reply.send(Claim::HasBrowser);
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
        let endpoint = Endpoint::publish(data.path(), Path::new("/cli")).unwrap();
        thread::scope(|scope| {
            let helper = scope.spawn(|| ask_all(data.path()));
            if let Some(Incoming::Claim(_, reply)) = endpoint.next() {
                reply.send(Claim::HasBrowser);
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
        let knows = Made::start(data.path(), Some(Claim::HasBrowser), Some(run_with("a")));
        let blocked = Made::start(data.path(), Some(Claim::HasBrowser), Some(run_with("b")));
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
                Ok(Received::Answer(Claim::HasBrowser)),
                Ok(Received::Answer(Claim::HasBrowser)),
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
