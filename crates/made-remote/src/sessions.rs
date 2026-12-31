//! The recent sessions of the integrated agent programs on this computer, for
//! the Open workspace screen (`Session list reading boundary`).
//!
//! The app runs this for Local and the companion runs it for its server. Each
//! program's reader takes only the metadata a row shows, never starts the
//! program and never writes to its store; only a deletion the user confirmed
//! ([`delete_session`]) changes one. Which sessions run now is asked of the
//! programs themselves ([`read_active`]). Everything a store or a program says
//! is untrusted: identifiers are checked, text is sanitized and cut, and reads
//! are bounded in size and time.
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use made_platform::{Environment, PlatformFamily};
use serde::{Deserialize, Serialize};

use crate::protocol::LaunchTarget;
use crate::sanitize::sanitize_display;

mod active;
mod antigravity;
mod claude;
mod codex;
mod delete;
mod grok;
mod opencode;
mod sqlite;

pub use active::{
    attach_arguments, joins_run, read_active, read_active_within, read_codex_status, ActiveList,
    ActiveSession, ActiveStatus, MAX_ACTIVE,
};
pub use delete::{delete_session, DeletionStart, SessionDeletion, DELETE_DEADLINE};

/// Most sessions one host lists.
pub const MAX_SESSIONS: usize = 200;
/// Time limit of one program's read.
pub const SOURCE_DEADLINE: Duration = Duration::from_secs(5);
/// Longest title shown in full.
pub const MAX_TITLE_CHARS: usize = 1000;
/// Longest label taken from a first prompt.
pub const MAX_LABEL_CHARS: usize = 120;
/// Longest folder path; a session in a longer one is not listed.
pub const MAX_DIRECTORY_BYTES: usize = 4096;
/// Longest branch name shown.
pub const MAX_BRANCH_CHARS: usize = 255;
/// Longest session identifier.
pub const MAX_ID_BYTES: usize = 128;

/// A program whose sessions can be listed and resumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SessionProgram {
    Antigravity,
    Claude,
    Codex,
    Grok,
    OpenCode,
}

impl SessionProgram {
    /// The one that a launch target starts; a shell has none.
    #[must_use]
    pub fn of(target: LaunchTarget) -> Option<Self> {
        match target {
            LaunchTarget::Shell => None,
            LaunchTarget::OpenCode => Some(Self::OpenCode),
            LaunchTarget::Grok => Some(Self::Grok),
            LaunchTarget::Antigravity => Some(Self::Antigravity),
            LaunchTarget::Codex => Some(Self::Codex),
            LaunchTarget::Claude => Some(Self::Claude),
        }
    }

    /// Whether it reports a name of its own making, such as `made-43`, for a
    /// running session that nobody named.
    #[must_use]
    pub fn makes_up_names(self) -> bool {
        self == Self::Claude
    }
}

/// Whether a session's folder can be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DirectoryState {
    Ready,
    Missing,
    Unreadable,
}

/// One listed session.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRecord {
    pub program: SessionProgram,
    pub id: String,
    /// The user's or the program's title, else the program's own label.
    pub title: Option<String>,
    /// Absolute folder of the session on the host that listed it. Stores keep
    /// it as text, so a folder that is not UTF-8 is not listed.
    pub directory: String,
    pub directory_state: DirectoryState,
    pub branch: Option<String>,
    pub created_ms: Option<i64>,
    pub updated_ms: i64,
}

/// Titles and folders are the user's; they never reach a log through `Debug`.
impl std::fmt::Debug for SessionRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionRecord")
            .field("program", &self.program)
            .finish_non_exhaustive()
    }
}

/// Why a program's sessions could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceFailure {
    Unreadable,
    UnrecognizedFormat,
    TimedOut,
}

/// The sessions of one host, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionList {
    /// The host's clock when it listed them, to correct ages for its skew.
    pub now_ms: i64,
    /// The host user's home, to shorten folders.
    pub home: Option<String>,
    pub records: Vec<SessionRecord>,
    /// Whether more than [`MAX_SESSIONS`] sessions exist.
    pub truncated: bool,
    pub failures: Vec<(SessionProgram, SourceFailure)>,
}

impl SessionList {
    /// Check a list that crossed a trust boundary: bounds, identifiers,
    /// absolute folders and text that is already clean.
    pub fn is_valid(&self) -> bool {
        self.records.len() <= MAX_SESSIONS
            && self.failures.len() <= 5
            && self
                .home
                .as_ref()
                .is_none_or(|home| home.len() <= MAX_DIRECTORY_BYTES)
            && self.records.iter().all(|record| {
                valid_session_id(&record.id)
                    && is_listed_directory(&record.directory)
                    && is_shown_text(&record.title, MAX_TITLE_CHARS)
                    && is_shown_text(&record.branch, MAX_BRANCH_CHARS)
            })
    }
}

/// Whether a folder that crossed a trust boundary is one a list can have.
fn is_listed_directory(directory: &str) -> bool {
    directory.len() <= MAX_DIRECTORY_BYTES
        && directory.starts_with('/')
        && !directory.contains('\0')
}

/// Whether text that crossed a trust boundary is as [`shown_text`] leaves it.
fn is_shown_text(text: &Option<String>, limit: usize) -> bool {
    text.as_ref()
        .is_none_or(|text| !text.is_empty() && sanitize_display(text, limit) == *text)
}

/// Whether `id` can be passed to a program as a session identifier: 1 to 128
/// ASCII letters, digits, `-` or `_`, not starting with `-`.
pub fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// The arguments that make `program` resume session `id`, the only place they
/// are defined. `None` for an identifier that must not reach a command line.
pub fn resume_arguments(program: SessionProgram, id: &str) -> Option<Vec<OsString>> {
    if !valid_session_id(id) {
        return None;
    }
    let option = match program {
        SessionProgram::Antigravity => "--conversation",
        SessionProgram::Claude | SessionProgram::Grok => "--resume",
        SessionProgram::Codex => "resume",
        SessionProgram::OpenCode => "--session",
    };
    Some(vec![option.into(), id.into()])
}

/// What a reader may use: the environment the program's direct launch gets,
/// the user's home and the moment to give up.
#[derive(Clone)]
struct ReadContext {
    environment: Environment,
    home: PathBuf,
    deadline: Instant,
}

impl ReadContext {
    /// Fails once the time limit passed; readers call it between units of work.
    fn check_time(&self) -> Result<(), SourceFailure> {
        if Instant::now() >= self.deadline {
            Err(SourceFailure::TimedOut)
        } else {
            Ok(())
        }
    }

    /// A run of `executable`, which sees only that environment.
    fn command(&self, executable: &Path) -> Command {
        let variables = self.environment.vars().iter();
        let mut command = Command::new(executable);
        command
            .env_clear()
            .envs(variables.map(|(name, value)| (name, value)))
            .current_dir(&self.home);
        command
    }

    /// The absolute directory `variable` names, else `default` under home.
    fn data_directory(&self, variable: &str, default: &str) -> PathBuf {
        self.environment
            .get(variable)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| self.home.join(default))
    }
}

/// A session as its store describes it, before checks and cleaning.
struct FoundSession {
    id: String,
    /// The user's title, else the program's.
    title: Option<String>,
    /// What the program shows for an untitled session; may start a prompt.
    label: Option<String>,
    directory: String,
    branch: Option<String>,
    created_ms: Option<i64>,
    updated_ms: i64,
}

/// What a reader found: at least its newest [`MAX_SESSIONS`] sessions.
#[derive(Default)]
struct FoundSessions {
    sessions: Vec<FoundSession>,
    /// Whether the store holds more than it returned.
    more: bool,
}

/// The sessions of `programs` for the user of `environment`. Each program is
/// read on its own thread and fails alone.
pub fn read_sessions(programs: &[SessionProgram], environment: &Environment) -> SessionList {
    read_sessions_within(programs, environment, SOURCE_DEADLINE)
}

/// [`read_sessions`] with another time limit per program.
pub fn read_sessions_within(
    programs: &[SessionProgram],
    environment: &Environment,
    limit: Duration,
) -> SessionList {
    read_all(programs, environment, limit, HashSet::new())
}

/// A conversation by its program and identifier.
pub type Conversation = (SessionProgram, String);

/// [`read_sessions`] where `chats` are conversations that the user began in
/// Made's chat, which are listed although [`records_chat_as_run`].
pub fn read_sessions_with_chats(
    programs: &[SessionProgram],
    environment: &Environment,
    chats: HashSet<Conversation>,
) -> SessionList {
    read_all(programs, environment, SOURCE_DEADLINE, chats)
}

/// Whether `program` stores a conversation of Made's chat like a run without
/// an interface, so that only its identifier tells it from one.
pub fn records_chat_as_run(program: SessionProgram) -> bool {
    program == SessionProgram::Claude
}

fn read_all(
    programs: &[SessionProgram],
    environment: &Environment,
    limit: Duration,
    chats: HashSet<Conversation>,
) -> SessionList {
    let now_ms = to_ms(SystemTime::now()).unwrap_or(0);
    let home = home_directory(environment);
    let mut list = SessionList {
        now_ms,
        home: home
            .as_ref()
            .and_then(|home| home.to_str())
            .map(str::to_owned),
        records: Vec::new(),
        truncated: false,
        failures: Vec::new(),
    };
    let Some(home) = home else {
        list.failures = programs
            .iter()
            .map(|program| (*program, SourceFailure::Unreadable))
            .collect();
        return list;
    };
    let context = ReadContext {
        environment: environment.clone(),
        home,
        deadline: Instant::now() + limit,
    };
    let chats = Arc::new(chats);
    let results = on_own_threads(&context, programs.to_vec(), move |program, context| {
        read_program(*program, context, &chats)
    });
    for (program, result) in programs.iter().zip(results) {
        match result {
            Ok((records, more)) => {
                list.records.extend(records);
                list.truncated |= more;
            }
            Err(failure) => list.failures.push((*program, failure)),
        }
    }
    list.records.sort_by(|a, b| {
        b.updated_ms
            .cmp(&a.updated_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    list.truncated |= list.records.len() > MAX_SESSIONS;
    list.records.truncate(MAX_SESSIONS);
    list
}

/// The OpenCode session that `id` belongs to, for the user of `environment`:
/// the one that started it when `id` is a subagent's, else `id` itself. `None`
/// when the store does not hold it. Blocks up to `limit`.
pub fn opencode_root_session(
    environment: &Environment,
    id: &str,
    limit: Duration,
) -> Result<Option<String>, SourceFailure> {
    if !valid_session_id(id) {
        return Ok(None);
    }
    let context = ReadContext {
        environment: environment.clone(),
        home: home_directory(environment).ok_or(SourceFailure::Unreadable)?,
        deadline: Instant::now() + limit,
    };
    opencode::root_of(&context, id)
}

/// How many answers of the Antigravity conversation `id` its store tells the
/// mode of, for the user of `environment`, and whether the last one began in
/// the mode that runs safe commands without asking. `None` where that cannot be
/// read. Blocks up to `limit`.
pub fn antigravity_answers(
    environment: &Environment,
    id: &str,
    limit: Duration,
) -> Option<(u64, bool)> {
    let context = ReadContext {
        environment: environment.clone(),
        home: home_directory(environment).filter(|_| valid_session_id(id))?,
        deadline: Instant::now() + limit,
    };
    antigravity::answers(&context, id).ok()
}

/// When the latest turn of the Codex thread `id` began, for the user of
/// `environment`. `None` when the store does not hold it, when it was not begun
/// in a terminal of Made, and when another thread began a turn within `apart`
/// of it. Blocks up to `limit`.
pub fn codex_turn_in_made(
    environment: &Environment,
    id: &str,
    apart: Duration,
    limit: Duration,
) -> Result<Option<SystemTime>, SourceFailure> {
    if !valid_session_id(id) {
        return Ok(None);
    }
    let context = ReadContext {
        environment: environment.clone(),
        home: home_directory(environment).ok_or(SourceFailure::Unreadable)?,
        deadline: Instant::now() + limit,
    };
    codex::turn_in_made(&context, id, apart)
}

/// What `read` gives for each of `sources`, in their order. Each has a thread
/// of its own, and one that gives nothing by the deadline has timed out.
fn on_own_threads<S: Send + 'static, T: Send + 'static>(
    context: &ReadContext,
    sources: Vec<S>,
    read: impl Fn(&S, &ReadContext) -> Result<T, SourceFailure> + Clone + Send + 'static,
) -> Vec<Result<T, SourceFailure>> {
    let mut results: Vec<Option<_>> = sources.iter().map(|_| None).collect();
    let (sender, receiver) = mpsc::channel();
    for (index, source) in sources.into_iter().enumerate() {
        let (sender, context, read) = (sender.clone(), context.clone(), read.clone());
        // A read stuck in the filesystem outlives the limit on its own thread.
        let spawned = std::thread::Builder::new()
            .name("made-sessions".to_owned())
            .spawn(move || {
                let _ = sender.send((index, read(&source, &context)));
            });
        drop(spawned);
    }
    drop(sender);
    while results.iter().any(Option::is_none) {
        let left = context.deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(left) {
            Ok((index, result)) => results[index] = Some(result),
            Err(_) => break,
        }
    }
    results
        .into_iter()
        .map(|result| result.unwrap_or(Err(SourceFailure::TimedOut)))
        .collect()
}

type ProgramResult = Result<(Vec<SessionRecord>, bool), SourceFailure>;

fn read_program(
    program: SessionProgram,
    context: &ReadContext,
    chats: &HashSet<Conversation>,
) -> ProgramResult {
    let found = match program {
        SessionProgram::Antigravity => antigravity::read(context),
        SessionProgram::Claude => claude::read(context, chats),
        SessionProgram::Codex => codex::read(context),
        SessionProgram::Grok => grok::read(context),
        SessionProgram::OpenCode => opencode::read(context),
    }?;
    let mut sessions = found.sessions;
    sessions.sort_by_key(|session| std::cmp::Reverse(session.updated_ms));
    let mut records = Vec::new();
    let mut more = found.more;
    for session in sessions {
        if records.len() == MAX_SESSIONS {
            more = true;
            break;
        }
        context.check_time()?;
        if let Some(record) = clean(program, session) {
            records.push(record);
        }
    }
    Ok((records, more))
}

/// The folder `stored` in the plain form the protocol takes, without doubled
/// or trailing separators. `None` when it is not absolute, has a `..`, is too
/// long, or is mostly characters that the list would have to escape.
fn plain_directory(stored: &str) -> Option<String> {
    let path = Path::new(stored);
    if stored.len() > MAX_DIRECTORY_BYTES
        || stored.contains('\0')
        || !path.is_absolute()
        || path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
        || serde_json::to_string(stored).ok()?.len() > 2 * MAX_DIRECTORY_BYTES
    {
        return None;
    }
    let plain: PathBuf = path.components().collect();
    plain.into_os_string().into_string().ok()
}

/// Text sanitized and cut to `limit`; `None` when nothing is left to show.
fn shown_text(value: Option<String>, limit: usize) -> Option<String> {
    value
        .map(|value| sanitize_display(value.trim(), limit).trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The title of a row: a title, else a label, which may start a prompt.
fn shown_title(title: Option<String>, label: Option<String>) -> Option<String> {
    shown_text(title, MAX_TITLE_CHARS).or_else(|| shown_text(label, MAX_LABEL_CHARS))
}

/// Check and sanitize one found session; `None` when it cannot be listed.
fn clean(program: SessionProgram, session: FoundSession) -> Option<SessionRecord> {
    if !valid_session_id(&session.id) {
        return None;
    }
    let directory = plain_directory(&session.directory)?;
    Some(SessionRecord {
        program,
        title: shown_title(session.title, session.label),
        directory_state: directory_state(Path::new(&directory)),
        branch: shown_text(session.branch, MAX_BRANCH_CHARS),
        created_ms: session.created_ms,
        updated_ms: session.updated_ms,
        id: session.id,
        directory,
    })
}

/// Whether `path` is a readable directory now.
pub fn directory_state(path: &Path) -> DirectoryState {
    match std::fs::read_dir(path) {
        Ok(_) => DirectoryState::Ready,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            DirectoryState::Missing
        }
        Err(_) => DirectoryState::Unreadable,
    }
}

fn home_directory(environment: &Environment) -> Option<PathBuf> {
    let name = match PlatformFamily::current() {
        PlatformFamily::Windows => "USERPROFILE",
        PlatformFamily::Linux | PlatformFamily::MacOs => "HOME",
    };
    environment
        .get(name)
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
}

fn to_ms(time: SystemTime) -> Option<i64> {
    let since = time.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}
