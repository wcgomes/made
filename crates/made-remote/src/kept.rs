//! Sessions on this server that go on without the Made that opened them.
//!
//! Each supervisor writes what another Made needs to go on with its session to
//! a private file beside its endpoint. The file has the capability of the
//! session: whoever can read it is the server's user already. It has nothing
//! that the agent or the user wrote.

use std::collections::HashSet;
use std::io;
use std::net::TcpStream;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use made_bridge::remote_rpc::{connect_proven, RpcConnection};
use serde::{Deserialize, Serialize};

use crate::protocol::{
    AuthorityId, ErrorCode, Identity, LaunchTarget, Operation, RemotePath, TabCapability,
    WireEnvelope,
};
use crate::sessions::{valid_session_id, SessionProgram};
use crate::supervisor::{read_envelope, write_envelope, Endpoint};

/// Its name in the folder of the supervisor.
pub const FILE: &str = "session.json";
const MAX_FILE: usize = 64 * 1024;
/// Most sessions of one answer.
pub const MAX_KEPT_SESSIONS: usize = 64;
/// How long a supervisor that lives may take to show that it does.
const PROOF_LIMIT: Duration = Duration::from_secs(1);
/// How long one may take to end when asked to.
const END_LIMIT: Duration = Duration::from_secs(10);
const MAX_VERSION: usize = 64;

/// What the agent of a session does, or the shell of one without an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Standing {
    /// The agent produces an answer, or the shell runs a command.
    Works,
    /// The agent waits for the user inside an answer.
    Waits,
    Rests,
}

/// A session that a Made can go on with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptSession {
    pub tab: TabCapability,
    /// The last one that a Made attached with. The next must be later.
    pub epoch: u64,
    /// Of the companion that runs it.
    pub version: String,
    /// What its terminal was opened for; a shell once one took that place.
    pub target: LaunchTarget,
    /// The agent that is there now, and which conversation it shows.
    pub program: Option<SessionProgram>,
    pub conversation: Option<String>,
    /// The agent runs in the chat, with this form of its channel.
    pub chat: Option<u32>,
    pub folder: RemotePath,
    pub standing: Standing,
    /// Since when it stands so, in this server's Unix milliseconds.
    pub since_ms: i64,
}

/// The answer to a question about kept sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptList {
    /// This server's clock.
    pub now_ms: i64,
    pub sessions: Vec<KeptSession>,
}

impl KeptList {
    /// Whether a desktop can take it from a server that it does not trust.
    pub fn is_valid(&self) -> bool {
        let usable = |session: &KeptSession| {
            let id = session.conversation.as_deref();
            id.is_none_or(valid_session_id)
                && session.version.len() <= MAX_VERSION
                && session.epoch != 0
        };
        let mut tabs = HashSet::new();
        self.sessions.len() <= MAX_KEPT_SESSIONS
            && self
                .sessions
                .iter()
                .all(|session| usable(session) && tabs.insert(&session.tab))
    }
}

/// The file of one supervisor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub session: KeptSession,
    /// The authority that its listener asks for: the one it was opened with.
    pub listener: AuthorityId,
    /// The authority of the Made that has it. Another one must take it over.
    pub owner: AuthorityId,
    /// A Made has it now and was heard lately.
    pub held: bool,
    /// Made said that it leaves.
    pub left: bool,
}

pub(crate) fn now_ms() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(0))
}

impl Record {
    pub fn write(&self, runtime: &Path) -> Result<(), ErrorCode> {
        let bytes = serde_json::to_vec(self).map_err(|_| ErrorCode::Io)?;
        made_platform::write_private_metadata_atomic(runtime, FILE, &bytes, MAX_FILE)
            .map_err(|_| ErrorCode::Io)
    }

    /// `None` where there is none, such as beside an older supervisor.
    pub fn read(runtime: &Path) -> Option<Self> {
        let bytes = made_platform::read_private_metadata(runtime, FILE, MAX_FILE).ok()??;
        serde_json::from_slice(&bytes).ok()
    }
}

/// The sessions below `root` that no Made has now and whose supervisor lives.
pub fn read_kept(root: &Path) -> KeptList {
    let mut sessions: Vec<KeptSession> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let runtime = entry.path();
            let record = Record::read(&runtime).filter(|it| it.left || !it.held)?;
            lives(&runtime, &record.session.tab).then_some(record.session)
        })
        .collect();
    sessions.sort_by_key(|session| std::cmp::Reverse(session.since_ms));
    sessions.truncate(MAX_KEPT_SESSIONS);
    KeptList {
        now_ms: now_ms(),
        sessions,
    }
}

/// A supervisor listens for as long as it lives; one that was killed, as when
/// the server restarted, leaves its folder, and its address to any program.
fn lives(runtime: &Path, tab: &TabCapability) -> bool {
    connect(runtime, tab).is_ok()
}

/// A connection to the supervisor of `runtime`, which proved that it has `tab`.
fn connect(runtime: &Path, tab: &TabCapability) -> io::Result<TcpStream> {
    let endpoint = made_platform::read_private_metadata(runtime, "endpoint.json", 4096);
    let endpoint = endpoint.ok().flatten().ok_or(io::ErrorKind::NotFound)?;
    let endpoint: Endpoint = serde_json::from_slice(&endpoint)?;
    connect_proven(endpoint.addr, tab.bytes(), PROOF_LIMIT)
}

/// End the terminal without an agent that goes on below `root` as `tab`, and
/// say whether it ended. One that a Made has again, for which `epoch` is no
/// longer the last, or in which an agent runs by now, is left alone.
pub fn end_terminal(root: &Path, tab: &TabCapability, epoch: u64) -> bool {
    let found = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .find_map(|entry| {
            let record = Record::read(&entry.path())?;
            (record.session.tab == *tab).then(|| (entry.path(), record))
        });
    let Some((runtime, record)) = found else {
        // It ended by itself meanwhile.
        return true;
    };
    let free = record.left || !record.held;
    if !free || record.session.epoch != epoch || record.session.program.is_some() {
        return false;
    }
    match connect(&runtime, tab) {
        Ok(stream) => close(stream, &record).is_some(),
        // Nothing of ours listens there any more.
        Err(error) => matches!(
            error.kind(),
            io::ErrorKind::ConnectionRefused | io::ErrorKind::PermissionDenied
        ),
    }
}

/// Take the session over and close it. `None` without its confirmation.
fn close(stream: TcpStream, record: &Record) -> Option<()> {
    let tab = &record.session.tab;
    let identity = Identity {
        authority: AuthorityId::random().ok()?,
        tab: tab.clone(),
        epoch: record.session.epoch + 1,
        generation: 1,
    };
    let connection =
        RpcConnection::greet(stream, tab.bytes(), &record.listener.0, identity.epoch).ok()?;
    let mut stream = connection.into_stream();
    let take = Operation::TakeOver { rows: 24, cols: 80 };
    write_envelope(&mut stream, &WireEnvelope::new(identity.clone(), 1, take)).ok()?;
    write_envelope(
        &mut stream,
        &WireEnvelope::new(identity, 2, Operation::Close),
    )
    .ok()?;
    let deadline = Instant::now() + END_LIMIT;
    loop {
        let left = deadline.checked_duration_since(Instant::now())?;
        stream
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok()?;
        match read_envelope(&mut stream).ok()?.operation {
            Operation::Closed { confirmed, .. } => return confirmed.then_some(()),
            Operation::Error { .. } => return None,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SSH-20: a server is not trusted with what the desktop makes rows of.
    #[test]
    fn a_list_that_no_server_of_ours_sends_is_refused() {
        let session = || KeptSession {
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            version: "1.0.0".to_owned(),
            target: LaunchTarget::Claude,
            program: Some(SessionProgram::Claude),
            conversation: Some("0b9f1f5e-1111-4222-8333-444455556666".to_owned()),
            chat: None,
            folder: RemotePath::new("/work").unwrap(),
            standing: Standing::Works,
            since_ms: 0,
        };
        let valid = |sessions| {
            let list = KeptList {
                now_ms: 0,
                sessions,
            };
            list.is_valid()
        };
        assert!(valid(vec![session(), session()]));
        assert!(!valid(vec![session(); 2]), "one session twice");
        assert!(!valid((0..=MAX_KEPT_SESSIONS).map(|_| session()).collect()));
        let changes: [fn(&mut KeptSession); 3] = [
            |it| it.conversation = Some("made-tab:3".to_owned()),
            |it| it.version = "1".repeat(MAX_VERSION + 1),
            |it| it.epoch = 0,
        ];
        for change in changes {
            let mut changed = session();
            change(&mut changed);
            assert!(!valid(vec![changed]));
        }
    }
}
