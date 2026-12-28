//! What the helpers of the agents' skills share: `made-browser`
//! ([`crate::browser_helper`]) and `made-desktop` (`desktop_helper`).
//!
//! A helper comes with the skill of each agent and trusts nothing that the
//! environment says about its tool: it names its conversation to the running
//! Mades ([`crate::browser_endpoint`]) and becomes the tool's CLI with the
//! settings that the right one answers. Arguments, streams and exit codes are
//! those of the CLI. When there is no answer to act on, it prints one sentence
//! for the agent and exits with [`EXIT_TRY_AGAIN`] or [`EXIT_REFUSED`].
//!
//! The file [`AGENT_FILE`] beside the executable has two words: the key of the
//! agent's integration, and the variable that names the conversation. No other
//! agent's variable is looked at, because a program can inherit one.
use crate::browser_endpoint::{
    instances, nobody_listens, Answer, Claim, Instance, Received, Request, Tool,
};
use crate::process::process_ancestors;
use crate::{AppPaths, PathsInputs, PlatformFamily};
use std::{
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// Beside the helper: which agent it belongs to.
pub const AGENT_FILE: &str = "agent";
/// Not now: Made waits for the user or did not answer.
pub const EXIT_TRY_AGAIN: i32 = 75;
/// This command does not run.
pub const EXIT_REFUSED: i32 = 77;
/// How long a Made has to answer with its claim.
pub const CLAIM_LIMIT: Duration = Duration::from_secs(5);

const MAX_ANCESTORS: usize = 32;
const MAX_CONVERSATION_BYTES: usize = 512;
/// Most of a reason from Made that is shown, in characters.
const MAX_REASON: usize = 500;

/// How long the helper waits.
pub(crate) struct Limits {
    /// For the claims of all Mades.
    pub claim: Duration,
    /// For the other claims, once a Made that knows the conversation answered.
    pub others: Duration,
    /// For everything, so that the agent's own limit does not end the command.
    pub total: Duration,
}

const LIMITS: Limits = Limits {
    claim: CLAIM_LIMIT,
    others: Duration::from_millis(300),
    total: Duration::from_secs(90),
};

/// Why the CLI does not run: what the agent reads, and the exit code.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Stop {
    pub code: i32,
    pub message: String,
}

pub(crate) fn refused(message: &str) -> Stop {
    Stop {
        code: EXIT_REFUSED,
        message: message.to_owned(),
    }
}

pub(crate) fn try_again(message: &str) -> Stop {
    Stop {
        code: EXIT_TRY_AGAIN,
        message: message.to_owned(),
    }
}

/// What sets the helper of one tool apart from the other.
pub(crate) struct Helper {
    pub tool: Tool,
    pub texts: Texts,
    /// Variables that the CLI must not get, beside those that steer it.
    pub removed: &'static [&'static str],
    /// What a command needs, or why it is refused before any Made is asked.
    pub rules: fn(&[OsString]) -> Result<Need, Stop>,
    /// A last look, once Made allowed the command.
    pub allowed: fn() -> Result<(), Stop>,
    /// Runs the CLI and returns its exit code.
    #[cfg(windows)]
    pub run: fn(&Launch, &[OsString], Command) -> io::Result<i32>,
}

/// What a helper says, one sentence each.
pub(crate) struct Texts {
    pub no_made: &'static str,
    pub unknown: &'static str,
    pub unnamed: &'static str,
    pub sandbox: &'static str,
    pub other_version: &'static str,
    pub incomplete: &'static str,
    pub no_cli: &'static str,
    /// Made took too long over a command.
    pub not_ready: &'static str,
    /// A Made runs, but the CLI is not where it says.
    pub absent: fn() -> Stop,
    pub no_answer: &'static str,
}

/// What a command needs before it runs.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Need {
    /// Only the CLI, of any running Made.
    Cli,
    /// The answer of the Made that shows the conversation.
    Conversation { application: Option<String> },
}

/// The CLI to run and the variables it gets.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Launch {
    pub cli: PathBuf,
    pub env: Vec<(OsString, OsString)>,
}

impl Helper {
    /// The whole program. Returns its exit code, unless the CLI took its place.
    pub fn run(&self) -> i32 {
        let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
        let stop = match self.launch(&arguments) {
            Ok(launch) => match self.become_cli(&launch, &arguments) {
                Ok(code) => return code,
                Err(_) => refused(self.texts.no_cli),
            },
            Err(stop) => stop,
        };
        let _ = writeln!(io::stderr(), "{}", stop.message);
        stop.code
    }

    fn launch(&self, arguments: &[OsString]) -> Result<Launch, Stop> {
        let need = (self.rules)(arguments)?;
        let data_dir = data_dir().ok_or_else(|| refused(self.texts.no_made))?;
        let Need::Conversation { application } = need else {
            return self.any_cli(&data_dir, LIMITS.claim);
        };
        let started = Instant::now();
        let (agent, variable) = std::env::current_exe()
            .ok()
            .and_then(|own| std::fs::read_to_string(own.with_file_name(AGENT_FILE)).ok())
            .and_then(|content| parse_agent(&content))
            .ok_or_else(|| refused(self.texts.incomplete))?;
        let request = Request {
            agent,
            conversation: std::env::var_os(variable)
                .and_then(conversation)
                .ok_or_else(|| refused(self.texts.unnamed))?,
            application,
            ancestors: process_ancestors(std::process::id(), MAX_ANCESTORS),
        };
        self.ask(&data_dir, &request, started, &LIMITS)
    }

    /// The CLI of any running Made, for a command that needs nothing else.
    pub fn any_cli(&self, data_dir: &Path, timeout: Duration) -> Result<Launch, Stop> {
        let mut mades = instances(data_dir, self.tool).map_err(|error| self.unreadable(&error))?;
        mades.retain(|made| !made.has_ended(timeout));
        let running = !mades.is_empty();
        mades
            .into_iter()
            .find(|made| made.cli.is_file())
            .map(|made| Launch {
                cli: made.cli,
                env: Vec::new(),
            })
            .ok_or_else(|| {
                if running {
                    (self.texts.absent)()
                } else {
                    refused(self.texts.no_made)
                }
            })
    }

    fn unreadable(&self, error: &io::Error) -> Stop {
        if error.kind() == io::ErrorKind::PermissionDenied {
            refused(self.texts.sandbox)
        } else {
            refused(self.texts.no_made)
        }
    }

    /// Find the Made that knows the conversation best, and ask it.
    pub fn ask(
        &self,
        data_dir: &Path,
        request: &Request,
        started: Instant,
        limits: &Limits,
    ) -> Result<Launch, Stop> {
        let mades = instances(data_dir, self.tool).map_err(|error| self.unreadable(&error))?;
        let best = self.best_claim(&claims(&mades, request, limits))?;
        let left = limits.total.saturating_sub(started.elapsed());
        match mades[best].command(request, left) {
            Ok(Received::Answer(Answer::Run { cli, env })) => {
                (self.allowed)().map(|()| Launch { cli, env })
            }
            Ok(Received::Answer(Answer::Refused(reason))) => Err(refused(&one_line(&reason))),
            Ok(Received::Answer(Answer::NotReady(reason))) => Err(try_again(&one_line(&reason))),
            Ok(Received::Answer(Answer::Unknown)) => Err(refused(self.texts.unknown)),
            Ok(Received::OtherVersion) => Err(refused(self.texts.other_version)),
            Err(error) => Err(match error.kind() {
                io::ErrorKind::PermissionDenied => refused(self.texts.sandbox),
                io::ErrorKind::TimedOut => try_again(self.texts.not_ready),
                _ => try_again(self.texts.no_answer),
            }),
        }
    }

    /// The place of the strongest claim, the first of equal ones.
    pub fn best_claim(&self, claims: &[Claimed]) -> Result<usize, Stop> {
        // A Made that may not be asked could be the right one. No other route is
        // tried around a sandbox.
        let blocked = |claim: &Claimed| matches!(claim, Err(error) if error.kind() == io::ErrorKind::PermissionDenied);
        if claims.iter().any(blocked) {
            return Err(refused(self.texts.sandbox));
        }
        let strength = |claim: &Claimed| match claim {
            Ok(Received::Answer(Claim::InUse)) => Some((0, Duration::ZERO, 0)),
            Ok(Received::Answer(Claim::Shown { ago })) => Some((1, *ago, 0)),
            Ok(Received::Answer(Claim::Ancestor { distance })) => {
                Some((2, Duration::ZERO, *distance))
            }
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
                refused(self.texts.other_version)
            } else if any(|claim| matches!(claim, Err(error) if !nobody_listens(error))) {
                try_again(self.texts.no_answer)
            } else if any(Result::is_ok) {
                refused(self.texts.unknown)
            } else {
                refused(self.texts.no_made)
            },
        )
    }

    /// Run the CLI in place of this process. Returns only when that failed.
    #[cfg(unix)]
    fn become_cli(&self, launch: &Launch, arguments: &[OsString]) -> io::Result<i32> {
        use std::os::unix::process::CommandExt;
        Err(self.command(launch, arguments).exec())
    }

    /// Run the CLI and return its exit code.
    #[cfg(windows)]
    fn become_cli(&self, launch: &Launch, arguments: &[OsString]) -> io::Result<i32> {
        keep_own_streams();
        (self.run)(launch, arguments, self.command(launch, arguments))
    }

    fn command(&self, launch: &Launch, arguments: &[OsString]) -> Command {
        let mut command = Command::new(&launch.cli);
        command.args(arguments);
        for (name, _) in std::env::vars_os().filter(|(name, _)| self.tool.is_variable(name)) {
            command.env_remove(name);
        }
        for name in self.removed {
            command.env_remove(name);
        }
        command.envs(launch.env.iter().map(|(name, value)| (name, value)));
        command
    }
}

/// The data folder of Made. A plugin folder for development has no part in it
/// and could make the whole answer fail.
fn data_dir() -> Option<PathBuf> {
    let mut inputs = PathsInputs::from_env(PlatformFamily::current());
    inputs.plugin_override = None;
    AppPaths::resolve(&inputs).ok().map(|paths| paths.data_dir)
}

pub(crate) fn parse_agent(content: &str) -> Option<(String, String)> {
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

pub(crate) fn conversation(value: OsString) -> Option<String> {
    let value = value.into_string().ok()?;
    (!value.is_empty()
        && value.len() <= MAX_CONVERSATION_BYTES
        && !value.chars().any(char::is_control))
    .then_some(value)
}

/// Text of Made as one bounded line of the terminal.
fn one_line(reason: &str) -> String {
    reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_REASON)
        .collect()
}

pub(crate) type Claimed = io::Result<Received<Claim>>;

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
            Ok(Received::Answer(Claim::InUse | Claim::Shown { .. }))
        ) {
            until = until.min(Instant::now() + limits.others);
        }
        claims[index] = claim;
    }
    claims
}

/// Run `command` to its end and return its exit code.
#[cfg(windows)]
pub(crate) fn run_to_end(mut command: Command) -> io::Result<i32> {
    let status = command.status()?;
    Ok(status.code().unwrap_or(EXIT_TRY_AGAIN))
}

/// The CLI gets copies of this process's streams. The originals must not reach
/// it as well: it would pass them on to its background process, and an agent
/// that reads the output would wait until that one ends.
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
