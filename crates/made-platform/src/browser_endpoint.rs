//! Where a running Made tells agents which browser belongs to their
//! conversation, and whether it may use the desktop.
//!
//! Every running Made publishes one [`Endpoint`] for each [`Tool`]: a private
//! address that only processes of the same user reach, and one file in
//! `<data_dir>/browser/instances/` or `<data_dir>/desktop/instances/` that
//! names it. The helper of an agent's skill, `made-browser`
//! ([`crate::browser_helper`]) or `made-desktop` (`desktop_helper`), reads the files of its tool,
//! asks every Made for a [`Claim`] on the conversation, and sends its
//! [`Request`] to the one with the best claim, which answers with an
//! [`Answer`].
//!
//! Made receives the questions with [`Endpoint::next`] and answers each one
//! through its [`Reply`], from any thread and whenever it is ready. A claim
//! must come soon: a Made that knows the conversation answers at once, and one
//! that waits for the conversation to be reported has less than
//! [`crate::browser_helper::CLAIM_LIMIT`]. A request may stay open for as long
//! as the helper waits. Nothing here logs what it carries.
use crate::private_socket::{exchange, reach, Connection, PrivateSocket};
use crate::{os_str_to_bytes, os_string_from_bytes, PlatformError};
use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender},
        Arc, Mutex, MutexGuard, PoisonError, Weak,
    },
    time::{Duration, Instant},
};

/// What this version of the messages is called. The first field of every
/// request, the answer [`OTHER_VERSION`] to one with another version, the
/// framing, and the fields of the instance file never change, so that helpers
/// and Mades of different versions can tell each other apart.
const PROTOCOL: &str = "1";
const OTHER_VERSION: &str = "version";

const MAX_REQUEST_BYTES: usize = 4096;
const MAX_ANSWER_BYTES: usize = 64 * 1024;
const MAX_INSTANCE_BYTES: usize = 64 * 1024;
/// Helpers served at once, those with an open request included.
const MAX_HELPERS: usize = 64;
/// Instance files that one helper looks at.
const MAX_INSTANCES: usize = 32;
/// A connected helper must deliver its whole request within this budget.
const REQUEST_READ_BUDGET: Duration = Duration::from_secs(1);
/// How long an answer may wait for the helper to read it.
#[cfg(unix)]
const ANSWER_WRITE_BUDGET: Duration = Duration::from_secs(1);
/// How often an open request looks whether its helper is still there.
const HELPER_CHECK: Duration = Duration::from_secs(1);
/// An open request ends here even when its helper was stopped: a little after
/// the helper itself gives up.
const HOLD_LIMIT: Duration = Duration::from_secs(95);

/// Longest name of an application in a request, in characters.
const MAX_APPLICATION: usize = 128;
/// Before the name of an application among the fields of a request.
const APPLICATION: &str = "app:";

/// What an endpoint is for. Each tool has its own, so that a helper never
/// reaches the Made of the other one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// `agent-browser`, for the browser of a conversation.
    Browser,
    /// `agent-desktop`, for the applications on the user's screen.
    Desktop,
}

impl Tool {
    fn folder(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Desktop => "desktop",
        }
    }

    fn thread(self) -> &'static str {
        match self {
            Self::Browser => "made-browser-endpoint",
            Self::Desktop => "made-desktop-endpoint",
        }
    }

    /// Whether a variable steers the CLI of this tool. Names have no case on
    /// Windows.
    pub(crate) fn is_variable(self, name: &OsStr) -> bool {
        let prefix = match self {
            Self::Browser => &b"AGENT_BROWSER_"[..],
            Self::Desktop => b"AGENT_DESKTOP_",
        };
        let start = name.as_encoded_bytes().get(..prefix.len());
        start.is_some_and(|start| {
            start == prefix || cfg!(windows) && start.eq_ignore_ascii_case(prefix)
        })
    }
}

/// Whose tool a command wants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The key of the integration whose skill ran the command.
    pub agent: String,
    /// The agent's identifier of its conversation. Never empty.
    pub conversation: String,
    /// The application that a desktop command names, in at most 128 characters
    /// and without control characters. Another one is not sent.
    pub application: Option<String>,
    /// The processes above the command, nearest first.
    pub ancestors: Vec<u32>,
}

/// `name` when it can be shown as the name of an application.
pub(crate) fn application_name(name: &str) -> Option<&str> {
    let shown = !name.trim().is_empty()
        && name.chars().count() <= MAX_APPLICATION
        && !name.chars().any(char::is_control);
    shown.then_some(name)
}

/// How strongly a Made is tied to a conversation, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// The conversation uses the tool here: it has a browser, or its switch for
    /// the desktop is on.
    InUse,
    /// An open tab showed the conversation, the last time this long ago.
    Shown { ago: Duration },
    /// The command runs below a tab whose conversation is not known yet. The
    /// distance is the tab's place in [`Request::ancestors`].
    Ancestor { distance: usize },
    /// It does not know the conversation.
    None,
}

/// What the helper does with its command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Run the tool's CLI with these variables, and with no other one that
    /// starts with `AGENT_BROWSER_` or `AGENT_DESKTOP_`, whichever is its own.
    Run {
        cli: PathBuf,
        env: Vec<(OsString, OsString)>,
    },
    /// Fail for good. One sentence for the agent says why.
    Refused(String),
    /// Fail for now. One sentence for the agent says why and what to do.
    NotReady(String),
    /// No open tab is known to have shown the conversation.
    Unknown,
}

/// A question of a helper, with the way to answer it.
#[derive(Debug)]
pub enum Incoming {
    Claim(Request, Reply<Claim>),
    Command(Request, Reply<Answer>),
}

/// Answers one question, once and from any thread. Dropping it unanswered
/// tells the helper that this Made has no answer.
#[derive(Debug)]
pub struct Reply<T> {
    answer: SyncSender<T>,
    helper: Weak<()>,
}

impl<T> Reply<T> {
    /// Does nothing when the helper is gone.
    pub fn send(self, answer: T) {
        let _ = self.answer.try_send(answer);
    }

    /// Whether the helper gave up or ended. Noticed within a second or two.
    pub fn is_gone(&self) -> bool {
        self.helper.strong_count() == 0
    }
}

/// The published address of this Made. Dropping it withdraws it.
pub struct Endpoint {
    instance: PathBuf,
    socket: Mutex<Option<PrivateSocket>>,
    /// Nothing in it means that the endpoint closed.
    incoming: Mutex<Receiver<Option<Incoming>>>,
    queue: Sender<Option<Incoming>>,
    closed: AtomicBool,
}

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Endpoint(<private>)")
    }
}

impl Endpoint {
    /// Publish this process as a running Made whose CLI for `tool` is `cli`,
    /// and remove the files of those that ended without doing so.
    ///
    /// # Errors
    ///
    /// Fails when the private folder, address or file cannot be created.
    /// Nothing is left behind.
    pub fn publish(data_dir: &Path, tool: Tool, cli: &Path) -> io::Result<Self> {
        let folder = instances_folder(data_dir, tool);
        crate::create_private_dir_all(&folder).map_err(io_error)?;
        remove_ended(&folder);
        let mut socket = PrivateSocket::bind(&folder, "made")?;
        let (queue, incoming) = mpsc::channel();
        let questions = queue.clone();
        socket.serve(tool.thread(), MAX_HELPERS, move |connection| {
            serve_helper(connection, &questions);
        })?;
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|_| io::Error::other("no system randomness"))?;
        let name = format!("{}-{:016x}", std::process::id(), u64::from_be_bytes(nonce));
        write_instance(&folder.join(&name), cli, socket.path())?;
        Ok(Self {
            instance: folder.join(name),
            socket: Mutex::new(Some(socket)),
            incoming: Mutex::new(incoming),
            queue,
            closed: AtomicBool::new(false),
        })
    }

    /// The CLI is `cli` from now on.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be written, which leaves the old one.
    pub fn set_cli(&self, cli: &Path) -> io::Result<()> {
        // The lock keeps a file that `close` removed from coming back.
        match lock(&self.socket).as_ref() {
            Some(socket) => write_instance(&self.instance, cli, socket.path()),
            None => Ok(()),
        }
    }

    /// Wait for the next question. `None` once the endpoint is closed.
    pub fn next(&self) -> Option<Incoming> {
        let incoming = lock(&self.incoming);
        if !self.closed.load(Ordering::Acquire) {
            if let Ok(Some(question)) = incoming.recv() {
                if !self.closed.load(Ordering::Acquire) {
                    return Some(question);
                }
            }
        }
        // Questions that nobody will answer any more.
        incoming.try_iter().for_each(drop);
        None
    }

    /// Withdraw the address and make [`Self::next`] return `None`, also for a
    /// thread that waits in it. Questions already received can still be
    /// answered.
    pub fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut socket = lock(&self.socket);
        let _ = std::fs::remove_file(&self.instance);
        drop(socket.take());
        let _ = self.queue.send(None);
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.close();
    }
}

fn write_instance(file: &Path, cli: &Path, address: &Path) -> io::Result<()> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let instance = Instance {
        process: std::process::id(),
        cli: cli.to_path_buf(),
        address: address.to_path_buf(),
    };
    let content = instance.encode().ok_or_else(invalid)?;
    let (folder, name) = file.parent().zip(file.file_name()).ok_or_else(invalid)?;
    let name = name.to_str().ok_or_else(invalid)?;
    crate::write_private_metadata_atomic(folder, name, &content, MAX_INSTANCE_BYTES)
        .map_err(io_error)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn io_error(error: PlatformError) -> io::Error {
    match error {
        PlatformError::Io { source, .. } => source,
        error => io::Error::other(error.to_string()),
    }
}

/// Read one helper's question, pass it on, and send the answer when it comes.
fn serve_helper(mut connection: Connection, queue: &Sender<Option<Incoming>>) {
    let read = connection.read_frame(MAX_REQUEST_BYTES, Instant::now() + REQUEST_READ_BUDGET);
    let Some(fields) = read.as_deref().ok().and_then(decode_fields) else {
        return;
    };
    #[cfg(unix)]
    connection.limit_writes(ANSWER_WRITE_BUDGET);
    if fields.first() != Some(&PROTOCOL.as_bytes()) {
        let _ = connection.write_frame(&encode_fields([OTHER_VERSION.as_bytes()]));
        return;
    }
    match decode_request(&fields) {
        Some((Question::Claim, request)) => {
            hold(connection, queue, |reply| Incoming::Claim(request, reply));
        }
        Some((Question::Command, request)) => {
            hold(connection, queue, |reply| Incoming::Command(request, reply));
        }
        None => {}
    }
}

fn hold<T: Message>(
    mut connection: Connection,
    queue: &Sender<Option<Incoming>>,
    question: impl FnOnce(Reply<T>) -> Incoming,
) {
    let (answer, answers) = mpsc::sync_channel(1);
    let helper = Arc::new(());
    let question = question(Reply {
        answer,
        helper: Arc::downgrade(&helper),
    });
    if queue.send(Some(question)).is_err() {
        return;
    }
    let deadline = Instant::now() + HOLD_LIMIT;
    loop {
        match answers.recv_timeout(HELPER_CHECK) {
            Ok(answer) => {
                let _ = connection.write_frame(&answer.encode());
                return;
            }
            Err(RecvTimeoutError::Timeout)
                if !connection.peer_left() && Instant::now() < deadline => {}
            Err(_) => return,
        }
    }
}

/// Which of the two questions a helper asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Question {
    Claim,
    Command,
}

impl Question {
    fn name(self) -> &'static str {
        match self {
            Self::Claim => "claim",
            Self::Command => "command",
        }
    }
}

/// Fields of any bytes, each after its length.
fn encode_fields<'a>(fields: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for field in fields {
        // Every caller's bound is far below the limit of the length.
        bytes.extend_from_slice(&u32::try_from(field.len()).unwrap_or(u32::MAX).to_be_bytes());
        bytes.extend_from_slice(field);
    }
    bytes
}

fn decode_fields(mut bytes: &[u8]) -> Option<Vec<&[u8]>> {
    let mut fields = Vec::new();
    while !bytes.is_empty() {
        let (length, rest) = bytes.split_first_chunk::<4>()?;
        let (field, rest) = rest.split_at_checked(u32::from_be_bytes(*length) as usize)?;
        fields.push(field);
        bytes = rest;
    }
    Some(fields)
}

fn text(field: &[u8]) -> Option<String> {
    String::from_utf8(field.to_vec()).ok()
}

fn number<T: std::str::FromStr>(field: &[u8]) -> Option<T> {
    std::str::from_utf8(field).ok()?.parse().ok()
}

fn encode_request(question: Question, request: &Request) -> Vec<u8> {
    let application = request.application.as_deref().and_then(application_name);
    let application = application.map(|name| format!("{APPLICATION}{name}"));
    let ancestors: Vec<_> = request.ancestors.iter().map(u32::to_string).collect();
    encode_fields(
        [
            PROTOCOL,
            question.name(),
            &request.agent,
            &request.conversation,
        ]
        .into_iter()
        .chain(application.as_deref())
        .chain(ancestors.iter().map(String::as_str))
        .map(str::as_bytes),
    )
}

fn decode_request(fields: &[&[u8]]) -> Option<(Question, Request)> {
    let [_, question, agent, conversation, rest @ ..] = fields else {
        return None;
    };
    let application = |field: &&[u8]| {
        let name = field.strip_prefix(APPLICATION.as_bytes())?;
        Some(text(name).and_then(|name| application_name(&name).map(str::to_owned)))
    };
    let (application, ancestors) = match rest.first().and_then(application) {
        // One that no helper sends.
        Some(None) => return None,
        Some(name) => (name, &rest[1..]),
        None => (None, rest),
    };
    let question = [Question::Claim, Question::Command]
        .into_iter()
        .find(|known| known.name().as_bytes() == *question)?;
    let request = Request {
        agent: text(agent)?,
        conversation: text(conversation)?,
        application,
        ancestors: ancestors
            .iter()
            .map(|pid| number(pid))
            .collect::<Option<_>>()?,
    };
    (!request.agent.is_empty() && !request.conversation.is_empty()).then_some((question, request))
}

/// An answer of either kind.
trait Message: Sized {
    fn encode(&self) -> Vec<u8>;
    fn decode(fields: &[&[u8]]) -> Option<Self>;
}

impl Message for Claim {
    fn encode(&self) -> Vec<u8> {
        let (kind, value) = match self {
            Self::InUse => ("has-browser", None),
            Self::Shown { ago } => ("shown", Some(ago.as_millis())),
            Self::Ancestor { distance } => ("ancestor", Some(*distance as u128)),
            Self::None => ("none", None),
        };
        let value = value.map(|value| value.to_string());
        encode_fields(
            [Some(kind), value.as_deref()]
                .into_iter()
                .flatten()
                .map(str::as_bytes),
        )
    }

    fn decode(fields: &[&[u8]]) -> Option<Self> {
        Some(match fields {
            [b"has-browser"] => Self::InUse,
            [b"shown", ago] => Self::Shown {
                ago: Duration::from_millis(number(ago)?),
            },
            [b"ancestor", distance] => Self::Ancestor {
                distance: number(distance)?,
            },
            [b"none"] => Self::None,
            _ => return None,
        })
    }
}

impl Message for Answer {
    fn encode(&self) -> Vec<u8> {
        let encoded = match self {
            Self::Run { cli, env } => encode_run(cli, env),
            Self::Refused(reason) => Some(encode_fields([b"refused", reason.as_bytes()])),
            Self::NotReady(reason) => Some(encode_fields([b"not-ready", reason.as_bytes()])),
            Self::Unknown => Some(encode_fields([&b"unknown"[..]])),
        };
        encoded
            .filter(|bytes| bytes.len() <= MAX_ANSWER_BYTES)
            .unwrap_or_else(|| {
                encode_fields([
                    &b"refused"[..],
                    b"Made cannot pass on the settings of this session's browser.",
                ])
            })
    }

    fn decode(fields: &[&[u8]]) -> Option<Self> {
        Some(match fields {
            [b"run", cli, env @ ..] => {
                let (pairs, []) = env.as_chunks::<2>() else {
                    return None;
                };
                Self::Run {
                    cli: os_string_from_bytes(cli)?.into(),
                    env: pairs
                        .iter()
                        .map(|[name, value]| {
                            Some((os_string_from_bytes(name)?, os_string_from_bytes(value)?))
                        })
                        .collect::<Option<_>>()?,
                }
            }
            [b"refused", reason] => Self::Refused(text(reason)?),
            [b"not-ready", reason] => Self::NotReady(text(reason)?),
            [b"unknown"] => Self::Unknown,
            _ => return None,
        })
    }
}

/// `None` for a name or value that has no portable bytes.
fn encode_run(cli: &Path, env: &[(OsString, OsString)]) -> Option<Vec<u8>> {
    let mut fields = vec![os_str_to_bytes(cli.as_os_str())?];
    for (name, value) in env {
        fields.push(os_str_to_bytes(name)?);
        fields.push(os_str_to_bytes(value)?);
    }
    Some(encode_fields(
        std::iter::once(&b"run"[..]).chain(fields.iter().map(|field| &**field)),
    ))
}

fn instances_folder(data_dir: &Path, tool: Tool) -> PathBuf {
    data_dir.join(tool.folder()).join("instances")
}

/// A Made as its file describes it. It may have ended since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Instance {
    pub(crate) process: u32,
    pub cli: PathBuf,
    address: PathBuf,
}

impl Instance {
    fn encode(&self) -> Option<Vec<u8>> {
        let process = self.process.to_string();
        Some(encode_fields([
            PROTOCOL.as_bytes(),
            process.as_bytes(),
            &os_str_to_bytes(self.cli.as_os_str())?,
            &os_str_to_bytes(self.address.as_os_str())?,
        ]))
    }

    /// Of a Made of any protocol version, which may have added fields.
    fn decode(bytes: &[u8]) -> Option<Self> {
        let fields = decode_fields(bytes)?;
        let [_, process, cli, address, ..] = fields[..] else {
            return None;
        };
        Some(Self {
            process: number(process)?,
            cli: os_string_from_bytes(cli)?.into(),
            address: os_string_from_bytes(address)?.into(),
        })
    }

    /// Ask for the claim of this Made.
    pub fn claim(&self, request: &Request, timeout: Duration) -> io::Result<Received<Claim>> {
        self.ask(Question::Claim, request, timeout)
    }

    /// Ask this Made what to do.
    pub fn command(&self, request: &Request, timeout: Duration) -> io::Result<Received<Answer>> {
        self.ask(Question::Command, request, timeout)
    }

    fn ask<T: Message>(
        &self,
        question: Question,
        request: &Request,
        timeout: Duration,
    ) -> io::Result<Received<T>> {
        let body = encode_request(question, request);
        let answer = exchange(&self.address, body, MAX_ANSWER_BYTES, timeout)?;
        let fields = decode_fields(&answer).ok_or(io::ErrorKind::InvalidData)?;
        if fields == [OTHER_VERSION.as_bytes()] {
            return Ok(Received::OtherVersion);
        }
        T::decode(&fields)
            .map(Received::Answer)
            .ok_or_else(|| io::ErrorKind::InvalidData.into())
    }

    /// Whether this Made has ended: nothing listens at its address. Its
    /// process id does not tell, because a sandbox may hide processes and the
    /// number may belong to another one by now.
    pub fn has_ended(&self, timeout: Duration) -> bool {
        reach(&self.address, timeout).is_err_and(|error| nobody_listens(&error))
    }
}

/// Whether a failed connection means that no Made is there.
pub(crate) fn nobody_listens(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

/// What came back from a Made.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Received<T> {
    Answer(T),
    /// It speaks another version of the protocol.
    OtherVersion,
}

/// Every Made that published itself for `tool` in `data_dir` and did not
/// withdraw, always in the same order.
///
/// # Errors
///
/// Fails with `PermissionDenied` when the files may not be read, which a
/// sandbox can cause. Other files that cannot be read are left out.
pub(crate) fn instances(data_dir: &Path, tool: Tool) -> io::Result<Vec<Instance>> {
    let folder = instances_folder(data_dir, tool);
    let mut instances = Vec::new();
    for name in instance_names(&folder)?.into_iter().take(MAX_INSTANCES) {
        match read_instance(&folder, &name) {
            Ok(instance) => instances.extend(instance),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Err(error),
            Err(_) => {}
        }
    }
    Ok(instances)
}

fn instance_names(folder: &Path) -> io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut names: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    Ok(names)
}

fn read_instance(folder: &Path, name: &str) -> io::Result<Option<Instance>> {
    let content =
        crate::read_private_metadata(folder, name, MAX_INSTANCE_BYTES).map_err(io_error)?;
    Ok(content.and_then(|content| Instance::decode(&content)))
}

/// Remove what processes left behind that ended without withdrawing.
fn remove_ended(folder: &Path) {
    let running = crate::process_parent_map();
    // Without this process in it, the list of processes could not be read.
    if !running.contains_key(&std::process::id()) {
        return;
    }
    for name in instance_names(folder).unwrap_or_default() {
        if let Ok(Some(instance)) = read_instance(folder, &name) {
            if !running.contains_key(&instance.process) {
                #[cfg(unix)]
                remove_socket(&instance.address);
                let _ = std::fs::remove_file(folder.join(name));
            }
        }
    }
}

/// Remove a socket and the folder that was made for it.
#[cfg(unix)]
fn remove_socket(address: &Path) {
    use std::os::unix::fs::FileTypeExt;
    let socket = std::fs::symlink_metadata(address).is_ok_and(|it| it.file_type().is_socket());
    if socket && std::fs::remove_file(address).is_ok() {
        if let Some(folder) = address.parent() {
            // Only when nothing else is in it.
            let _ = std::fs::remove_dir(folder);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    const LIMIT: Duration = Duration::from_secs(20);

    fn request(conversation: &str) -> Request {
        Request {
            agent: "codex".to_owned(),
            conversation: conversation.to_owned(),
            application: None,
            ancestors: vec![7, 1234],
        }
    }

    fn publish(data_dir: &Path) -> (Endpoint, Instance) {
        let endpoint = Endpoint::publish(data_dir, Tool::Browser, Path::new("/a b/cli")).unwrap();
        let instances = instances(data_dir, Tool::Browser).unwrap();
        let own = instances
            .into_iter()
            .find(|made| Some(&*made.address) == address(&endpoint).as_deref());
        (endpoint, own.unwrap())
    }

    fn address(endpoint: &Endpoint) -> Option<PathBuf> {
        lock(&endpoint.socket)
            .as_ref()
            .map(|socket| socket.path().to_path_buf())
    }

    #[test]
    fn messages_survive_the_way_and_damaged_ones_are_refused() {
        let claims = [
            Claim::InUse,
            Claim::Shown {
                ago: Duration::from_millis(61_005),
            },
            Claim::Ancestor { distance: 3 },
            Claim::None,
        ];
        for claim in claims {
            let bytes = claim.encode();
            assert_eq!(Claim::decode(&decode_fields(&bytes).unwrap()), Some(claim));
        }
        let answers = [
            Answer::Run {
                cli: "/a b/cli".into(),
                env: vec![
                    ("AGENT_BROWSER_ARGS".into(), "a=b\n\"c\"".into()),
                    ("EMPTY".into(), "".into()),
                ],
            },
            Answer::Refused("No.".to_owned()),
            Answer::NotReady("Wait.".to_owned()),
            Answer::Unknown,
        ];
        for answer in answers {
            let bytes = answer.encode();
            for length in 0..bytes.len() {
                let cut = decode_fields(&bytes[..length]);
                assert!(cut.and_then(|fields| Answer::decode(&fields)) != Some(answer.clone()));
            }
            assert_eq!(
                Answer::decode(&decode_fields(&bytes).unwrap()),
                Some(answer)
            );
        }
        let huge = Answer::Refused("x".repeat(MAX_ANSWER_BYTES)).encode();
        assert!(huge.len() < 200);
        assert_eq!(decode_fields(&[0xff; 9]), None);
        assert_eq!(decode_fields(&[0, 0]), None);
    }

    /// Helpers and Mades of released versions talk with these.
    #[test]
    fn the_browser_keeps_its_bytes_on_the_wire() {
        assert_eq!(
            encode_request(Question::Claim, &request("a-1"))
                .escape_ascii()
                .to_string(),
            r"\x00\x00\x00\x011\x00\x00\x00\x05claim\x00\x00\x00\x05codex\x00\x00\x00\x03a-1\x00\x00\x00\x017\x00\x00\x00\x041234",
        );
        assert_eq!(
            encode_request(Question::Command, &request("a-1"))
                .escape_ascii()
                .to_string(),
            r"\x00\x00\x00\x011\x00\x00\x00\x07command\x00\x00\x00\x05codex\x00\x00\x00\x03a-1\x00\x00\x00\x017\x00\x00\x00\x041234",
        );
        assert_eq!(Claim::InUse.encode(), b"\0\0\0\x0bhas-browser");
        let data = tempfile::tempdir().unwrap();
        let (_endpoint, made) = publish(data.path());
        let folder = data.path().join("browser/instances");
        let name = &instance_names(&folder).unwrap()[0];
        let file = crate::read_private_metadata(&folder, name, MAX_INSTANCE_BYTES).unwrap();
        let process = std::process::id().to_string();
        let address = os_str_to_bytes(made.address.as_os_str()).unwrap();
        assert_eq!(
            file,
            Some(encode_fields([
                &b"1"[..],
                process.as_bytes(),
                b"/a b/cli",
                &address
            ]))
        );
    }

    #[test]
    fn the_two_tools_never_meet() {
        let data = tempfile::tempdir().unwrap();
        let publish = |tool, cli: &str| {
            let endpoint = Endpoint::publish(data.path(), tool, Path::new(cli)).unwrap();
            let found = instances(data.path(), tool).unwrap();
            assert_eq!(found.len(), 1, "{tool:?}");
            assert_eq!(found[0].cli, Path::new(cli));
            (endpoint, found[0].clone())
        };
        let (browser, of_browser) = publish(Tool::Browser, "/browser");
        assert_eq!(instances(data.path(), Tool::Desktop).unwrap(), []);
        let (desktop, of_desktop) = publish(Tool::Desktop, "/desktop");
        assert_ne!(of_browser.address, of_desktop.address);
        assert!(data.path().join("desktop/instances").is_dir());
        assert!(!of_desktop.has_ended(LIMIT));
        drop(desktop);
        assert!(of_desktop.has_ended(LIMIT));
        assert_eq!(instances(data.path(), Tool::Desktop).unwrap(), []);
        assert_eq!(instances(data.path(), Tool::Browser).unwrap(), [of_browser]);
        drop(browser);
    }

    #[test]
    fn an_application_travels_only_within_its_bounds() {
        let with = |name: &str| Request {
            application: Some(name.to_owned()),
            ..request("a-1")
        };
        let way = |request: &Request| {
            let bytes = encode_request(Question::Command, request);
            decode_request(&decode_fields(&bytes).unwrap()).unwrap().1
        };
        let longest = "é".repeat(MAX_APPLICATION);
        for name in ["TextEdit", "app:Notes", "7", " 漢字", &longest] {
            assert_eq!(way(&with(name)), with(name), "{name}");
        }
        let bytes = encode_request(Question::Command, &with("TextEdit"));
        assert_eq!(decode_fields(&bytes).unwrap()[4], b"app:TextEdit");
        let longer = format!("{longest}x");
        let bad = ["", " ", "a\nb", "a\u{9b}b", &longer];
        for name in bad {
            assert_eq!(way(&with(name)), request("a-1"), "{name}");
            // No helper of ours sends it, and nothing of it gets through.
            let field = format!("app:{name}");
            let fields = [&b"1"[..], b"claim", b"codex", b"a", field.as_bytes(), b"7"];
            assert_eq!(decode_request(&fields), None, "{name}");
        }
        // Only the first place after the conversation can have one.
        let late = [&b"1"[..], b"claim", b"codex", b"a", b"7", b"app:TextEdit"];
        assert_eq!(decode_request(&late), None);
    }

    /// The first question stays open while another helper gets its answer, and
    /// is then answered by another thread.
    #[test]
    fn an_open_question_does_not_hold_up_others() {
        let data = tempfile::tempdir().unwrap();
        let (endpoint, made) = publish(data.path());
        thread::scope(|scope| {
            let first = scope.spawn(|| made.command(&request("first"), LIMIT));
            let Some(Incoming::Command(asked, open)) = endpoint.next() else {
                panic!("not a command");
            };
            assert_eq!(asked, request("first"));
            let second = scope.spawn(|| made.claim(&request("second"), LIMIT));
            let Some(Incoming::Claim(asked, reply)) = endpoint.next() else {
                panic!("not a claim");
            };
            assert_eq!(asked, request("second"));
            reply.send(Claim::InUse);
            assert_eq!(
                second.join().unwrap().unwrap(),
                Received::Answer(Claim::InUse)
            );
            assert!(!open.is_gone());
            scope.spawn(move || open.send(Answer::Unknown));
            assert_eq!(
                first.join().unwrap().unwrap(),
                Received::Answer(Answer::Unknown)
            );
        });
    }

    #[test]
    fn closing_withdraws_everything_and_ends_a_waiting_thread() {
        let data = tempfile::tempdir().unwrap();
        let (endpoint, made) = publish(data.path());
        assert!(!made.has_ended(LIMIT));
        thread::scope(|scope| {
            let waiting = scope.spawn(|| {
                // The question above only looked whether somebody listens.
                endpoint.next().is_none()
            });
            thread::sleep(Duration::from_millis(50));
            endpoint.close();
            assert!(waiting.join().unwrap());
        });
        assert!(endpoint.next().is_none());
        assert!(made.has_ended(LIMIT));
        assert_eq!(instances(data.path(), Tool::Browser).unwrap(), []);
        #[cfg(unix)]
        {
            assert!(!made.address.parent().unwrap().exists());
            let folder = instances_folder(data.path(), Tool::Browser);
            assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_published_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let (_endpoint, made) = publish(data.path());
        assert_eq!(made.cli, Path::new("/a b/cli"));
        assert_eq!(made.process, std::process::id());
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let folder = instances_folder(data.path(), Tool::Browser);
        assert_eq!(mode(&folder), 0o700);
        let name = &instance_names(&folder).unwrap()[0];
        assert_eq!(mode(&folder.join(name)), 0o600);
        assert_eq!(mode(&made.address), 0o600);
        assert_eq!(mode(made.address.parent().unwrap()), 0o700);
    }

    #[test]
    fn publishing_removes_what_ended_processes_left() {
        let data = tempfile::tempdir().unwrap();
        let folder = instances_folder(data.path(), Tool::Browser);
        let (_running, made) = publish(data.path());
        let write = |name: &str, process: u32, address: &Path| {
            let left = Instance {
                process,
                cli: "/cli".into(),
                address: address.to_path_buf(),
            };
            let content = left.encode().unwrap();
            crate::write_private_metadata_atomic(&folder, name, &content, MAX_INSTANCE_BYTES)
                .unwrap();
        };
        let own_file = folder.join("kept");
        std::fs::write(&own_file, "no socket").unwrap();
        // No system gives a process this number.
        write("1-left", u32::MAX - 7, &own_file);
        #[cfg(unix)]
        {
            std::fs::create_dir(folder.join("made-1-0")).unwrap();
            let socket = folder.join("made-1-0/s");
            // A path too long for a socket is one that is not there.
            let _ = std::os::unix::net::UnixListener::bind(&socket);
            write("2-left", u32::MAX - 7, &socket);
        }
        let (_second, _) = publish(data.path());
        assert!(!folder.join("1-left").exists());
        assert!(!folder.join("2-left").exists());
        assert!(own_file.exists(), "only a socket is removed");
        let left = instances(data.path(), Tool::Browser).unwrap();
        assert_eq!(left.len(), 2);
        assert!(left.contains(&made));
    }

    #[test]
    fn another_version_is_recognized_from_both_sides() {
        let data = tempfile::tempdir().unwrap();
        let (_endpoint, made) = publish(data.path());
        // A newer helper: only the version is sure to be in its first field.
        let newer = encode_fields([&b"2"[..], b"new question"]);
        let answer = exchange(&made.address, newer, MAX_ANSWER_BYTES, LIMIT).unwrap();
        assert_eq!(answer, encode_fields([OTHER_VERSION.as_bytes()]));

        // A newer Made: its file has a field more, and it knows only version 2.
        let mut socket = PrivateSocket::bind(data.path(), "new").unwrap();
        socket
            .serve("newer-made", 4, |mut connection| {
                let limit = Instant::now() + LIMIT;
                let question = connection.read_frame(MAX_REQUEST_BYTES, limit).unwrap();
                assert_eq!(decode_fields(&question).unwrap()[0], b"1");
                let _ = connection.write_frame(&encode_fields([&b"version"[..]]));
            })
            .unwrap();
        let address = os_str_to_bytes(socket.path().as_os_str()).unwrap();
        let file = encode_fields([&b"2"[..], b"77", b"/cli", &address, b"more"]);
        let newer = Instance::decode(&file).unwrap();
        assert_eq!(
            newer.claim(&request("a"), LIMIT).unwrap(),
            Received::OtherVersion
        );
        assert_eq!(newer.cli, Path::new("/cli"));
    }

    #[test]
    fn malformed_and_oversized_questions_reach_nobody() {
        let data = tempfile::tempdir().unwrap();
        let (endpoint, made) = publish(data.path());
        let bad = [
            Vec::new(),
            b"garbage".to_vec(),
            encode_fields([&b"1"[..], b"claim"]),
            encode_fields([&b"1"[..], b"other", b"codex", b"a"]),
            encode_fields([&b"1"[..], b"claim", b"codex", b""]),
            encode_fields([&b"1"[..], b"claim", b"codex", b"a", b"-4"]),
            encode_fields([&b"1"[..], b"claim", b"codex", b"\xff"]),
            encode_request(Question::Claim, &request(&"x".repeat(MAX_REQUEST_BYTES))),
        ];
        thread::scope(|scope| {
            for body in bad {
                let address = &made.address;
                scope.spawn(move || {
                    let answer = exchange(address, body.clone(), MAX_ANSWER_BYTES, LIMIT);
                    let refused = answer.is_err()
                        || answer.unwrap() == encode_fields([OTHER_VERSION.as_bytes()]);
                    assert!(refused, "{}", body.escape_ascii());
                });
            }
        });
        // The next question in line is a good one.
        thread::scope(|scope| {
            scope.spawn(|| made.claim(&request("good"), LIMIT));
            match endpoint.next() {
                Some(Incoming::Claim(asked, _)) => assert_eq!(asked, request("good")),
                other => panic!("{other:?}"),
            }
        });
    }

    #[test]
    fn browser_variables_are_told_by_their_prefix() {
        let is = |name: &str| Tool::Browser.is_variable(OsStr::new(name));
        assert!(is("AGENT_BROWSER_SESSION") && is("AGENT_BROWSER_"));
        assert!(!is("AGENT_BROWSER") && !is("MY_AGENT_BROWSER_X") && !is(""));
        assert_eq!(is("Agent_Browser_Session"), cfg!(windows));
        let is = |name: &str| Tool::Desktop.is_variable(OsStr::new(name));
        assert!(is("AGENT_DESKTOP_HOME") && !is("AGENT_BROWSER_SESSION") && !is("AGENT_DESKTOP"));
    }
}
