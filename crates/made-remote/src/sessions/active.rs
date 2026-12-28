//! The sessions a program runs now (`Active session sources`).
//!
//! Each program is asked in its own documented way, and only for what runs: no
//! service is started, nothing is written and no lock is taken. A program that
//! refuses the question, or whose service is off, has no active sessions; one
//! that gives no usable answer fails alone.
use std::cmp::Reverse;
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use made_platform::Environment;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::sqlite::{parse_time, whole_time};
use super::{
    directory_state, home_directory, is_listed_directory, is_shown_text, on_own_threads,
    plain_directory, resume_arguments, shown_title, to_ms, valid_session_id, DirectoryState,
    ReadContext, SessionProgram, SourceFailure, MAX_TITLE_CHARS, SOURCE_DEADLINE,
};
use crate::claude::{run_with_timeout, RunFailure};

mod antigravity;
pub(super) mod claude;
mod codex;
mod grok;
mod opencode;

/// Most active sessions one host lists.
pub const MAX_ACTIVE: usize = 100;

/// What an active session does, the most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ActiveStatus {
    Attention,
    Running,
    Idle,
    /// Open, and nothing tells what it does.
    Open,
}

/// One session a program runs now.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActiveSession {
    pub program: SessionProgram,
    pub id: String,
    /// What the program's attach takes; `None` when it cannot attach.
    pub attach: Option<String>,
    /// Runs in the program's background, where Made can stop it.
    pub background: bool,
    pub title: Option<String>,
    pub directory: Option<String>,
    pub directory_state: Option<DirectoryState>,
    pub status: ActiveStatus,
    /// Its last activity, else its start.
    pub since_ms: Option<i64>,
}

/// Titles and folders are the user's; they never reach a log through `Debug`.
impl std::fmt::Debug for ActiveSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveSession")
            .field("program", &self.program)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// The active sessions of one host, the most urgent first and then the latest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActiveList {
    /// The host's clock when it asked, to correct times for its skew.
    pub now_ms: i64,
    pub sessions: Vec<ActiveSession>,
    pub failures: Vec<(SessionProgram, SourceFailure)>,
}

impl ActiveList {
    /// Check a list that crossed a trust boundary: bounds, identifiers,
    /// absolute folders and text that is already clean.
    pub fn is_valid(&self) -> bool {
        self.sessions.len() <= MAX_ACTIVE
            && self.failures.len() <= 5
            && self.sessions.iter().all(|session| {
                valid_session_id(&session.id)
                    && session.attach.as_deref().is_none_or(valid_session_id)
                    && is_shown_text(&session.title, MAX_TITLE_CHARS)
                    && session.directory.as_deref().is_none_or(is_listed_directory)
                    && session.directory.is_some() == session.directory_state.is_some()
            })
    }
}

/// The arguments that make `program` show the running session that `attach`
/// names. `None` when it cannot, and for an identifier that must not reach a
/// command line.
pub fn attach_arguments(program: SessionProgram, attach: &str) -> Option<Vec<OsString>> {
    match program {
        SessionProgram::Claude => {
            valid_session_id(attach).then(|| vec!["attach".into(), attach.into()])
        }
        _ if joins_run(program) => resume_arguments(program, attach),
        _ => None,
    }
}

/// Whether every client of `program`'s service joins the run of a session, so
/// that Made's chat can show one that runs there.
pub fn joins_run(program: SessionProgram) -> bool {
    matches!(program, SessionProgram::Codex | SessionProgram::OpenCode)
}

/// The sessions that `programs` run now for the user of `environment`, which
/// is the one their direct launch gets. `programs` are the detected ones, each
/// with the executable that launch uses. Each is asked on its own thread and
/// fails alone. Blocks for at most [`SOURCE_DEADLINE`].
pub fn read_active(
    programs: &[(SessionProgram, PathBuf)],
    environment: &Environment,
) -> ActiveList {
    read_active_within(programs, environment, SOURCE_DEADLINE)
}

/// Read the status of one known Codex thread without starting a server.
pub fn read_codex_status(id: &str, environment: &Environment) -> Option<ActiveStatus> {
    if !valid_session_id(id) {
        return None;
    }
    let context = ReadContext {
        environment: environment.clone(),
        home: home_directory(environment)?,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    codex::read_status(id, &context)
}

/// [`read_active`] with another time limit per program.
pub fn read_active_within(
    programs: &[(SessionProgram, PathBuf)],
    environment: &Environment,
    limit: Duration,
) -> ActiveList {
    let mut list = ActiveList {
        now_ms: to_ms(SystemTime::now()).unwrap_or(0),
        sessions: Vec::new(),
        failures: Vec::new(),
    };
    let Some(home) = home_directory(environment) else {
        list.failures = programs
            .iter()
            .map(|(program, _)| (*program, SourceFailure::Unreadable))
            .collect();
        return list;
    };
    let context = ReadContext {
        environment: environment.clone(),
        home,
        deadline: Instant::now() + limit,
    };
    let results = on_own_threads(&context, programs.to_vec(), |(program, path), context| {
        ask(*program, path, Wanted::Rows, context).map(|found| listed(*program, found))
    });
    for ((program, _), result) in programs.iter().zip(results) {
        match result {
            Ok(sessions) => list.sessions.extend(sessions),
            Err(failure) => list.failures.push((*program, failure)),
        }
    }
    list.sessions
        .sort_by(|a, b| urgency(a).cmp(&urgency(b)).then_with(|| a.id.cmp(&b.id)));
    list.sessions.truncate(MAX_ACTIVE);
    list
}

fn urgency(session: &ActiveSession) -> (ActiveStatus, Reverse<Option<i64>>) {
    (session.status, Reverse(session.since_ms))
}

/// Whether `program` runs session `id` now, whatever else is known of it.
pub(super) fn is_active(
    program: SessionProgram,
    id: &str,
    executable: &Path,
    context: &ReadContext,
) -> Result<bool, SourceFailure> {
    let id = id.to_owned();
    let mut answers = on_own_threads(
        context,
        vec![executable.to_owned()],
        move |path, context| {
            let found = ask(program, path, Wanted::Ids, context)?;
            Ok(found.iter().any(|session| same_id(&session.id, &id)))
        },
    );
    answers.pop().unwrap_or(Err(SourceFailure::TimedOut))
}

/// Two spellings of a UUID name one file where names ignore case.
pub(super) fn same_id(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// How much of the active sessions is wanted.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wanted {
    /// Only which ones there are.
    Ids,
    /// What a row shows too.
    Rows,
}

/// An active session as its program describes it, before checks and cleaning.
struct FoundActive {
    id: String,
    attach: Option<String>,
    background: bool,
    /// A subagent's session, which is not listed.
    child: bool,
    title: Option<String>,
    /// What stands for the title of an untitled session; may start a prompt.
    label: Option<String>,
    directory: Option<String>,
    status: ActiveStatus,
    since_ms: Option<i64>,
}

impl FoundActive {
    /// A session of which nothing more is known.
    fn new(id: String, status: ActiveStatus) -> Self {
        Self {
            id,
            attach: None,
            background: false,
            child: false,
            title: None,
            label: None,
            directory: None,
            status,
            since_ms: None,
        }
    }

    /// A session of a background service, which attaches by its identifier.
    fn in_service(id: String, status: ActiveStatus) -> Self {
        Self {
            attach: Some(id.clone()),
            background: true,
            ..Self::new(id, status)
        }
    }
}

/// Ask `program` which sessions it runs.
fn ask(
    program: SessionProgram,
    executable: &Path,
    wanted: Wanted,
    context: &ReadContext,
) -> Result<Vec<FoundActive>, SourceFailure> {
    let _turn = Turn::take(program, context)?;
    match program {
        SessionProgram::Antigravity => antigravity::read(wanted, context),
        SessionProgram::Claude => claude::read(executable, context),
        SessionProgram::Codex => codex::read(wanted, context),
        SessionProgram::Grok => grok::read(context),
        SessionProgram::OpenCode => opencode::read(executable, wanted, context),
    }
}

/// The programs that are being asked, each for the home it is asked in.
static ASKED: Mutex<Vec<(SessionProgram, PathBuf)>> = Mutex::new(Vec::new());
static ANSWERED: Condvar = Condvar::new();

/// The right to ask a program: one question at a time. A question stuck in the
/// file system outlives its limit, and those after it fail instead of piling
/// up behind it.
pub(super) struct Turn(SessionProgram, PathBuf);

impl Turn {
    /// Waits for an earlier question, up to the time limit.
    pub(super) fn take(
        program: SessionProgram,
        context: &ReadContext,
    ) -> Result<Self, SourceFailure> {
        let turn = Self(program, context.home.clone());
        let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
        while asked.iter().any(|(program, home)| turn.is(*program, home)) {
            context.check_time()?;
            let left = context.deadline.saturating_duration_since(Instant::now());
            asked = ANSWERED
                .wait_timeout(asked, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        asked.push((turn.0, turn.1.clone()));
        Ok(turn)
    }

    fn is(&self, program: SessionProgram, home: &Path) -> bool {
        self.0 == program && self.1 == home
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
        asked.retain(|(program, home)| !self.is(*program, home));
        ANSWERED.notify_all();
    }
}

/// What a run of `executable` printed; `None` when it refused.
pub(super) fn run(
    executable: &Path,
    arguments: &[&str],
    context: &ReadContext,
) -> Result<Option<Vec<u8>>, SourceFailure> {
    let mut command = context.command(executable);
    command.args(arguments);
    let left = context.deadline.saturating_duration_since(Instant::now());
    match run_with_timeout(command, left, &|| false) {
        Ok(printed) => Ok(Some(printed)),
        Err(RunFailure::Refused) => Ok(None),
        Err(RunFailure::Stopped) => Err(SourceFailure::TimedOut),
        Err(RunFailure::Unusable) => Err(SourceFailure::Unreadable),
    }
}

/// The text of `field` in an answer.
fn text_of(value: &Value, field: &str) -> Option<String> {
    value.get(field)?.as_str().map(str::to_owned)
}

/// The time of `field` in an answer, a number or RFC 3339 text.
fn time_of(value: &Value, field: &str) -> Option<i64> {
    match value.get(field)? {
        Value::String(text) => parse_time(text),
        number => number.as_i64().and_then(whole_time),
    }
}

/// The rows of what a program reported: each session once, from the entry
/// that can be stopped and then the most urgent one.
fn listed(program: SessionProgram, mut found: Vec<FoundActive>) -> Vec<ActiveSession> {
    found.retain(|session| !session.child && valid_session_id(&session.id));
    found.sort_by_key(|session| {
        (
            !session.background,
            session.status,
            Reverse(session.since_ms),
        )
    });
    let mut seen = HashSet::new();
    found.retain(|session| seen.insert(session.id.clone()));
    found.sort_by_key(|session| (session.status, Reverse(session.since_ms)));
    found.truncate(MAX_ACTIVE);
    let clean = |session: FoundActive| {
        let directory = session.directory.as_deref().and_then(plain_directory);
        ActiveSession {
            program,
            id: session.id,
            attach: session.attach.filter(|attach| valid_session_id(attach)),
            background: session.background,
            title: shown_title(session.title, session.label),
            directory_state: directory.as_deref().map(Path::new).map(directory_state),
            directory,
            status: session.status,
            since_ms: session.since_ms,
        }
    };
    found.into_iter().map(clean).collect()
}
