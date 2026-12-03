//! What travels for a discard on the server: exact paths, what is asked of each
//! of them, and the answers.
//!
//! A discard names any number of paths, so its request and its answer are one
//! byte string each, moved in numbered parts below the frame bound and complete
//! only after the last one ([`DiscardProgress`]). Every part is asked for or
//! acknowledged on its own, so terminal frames go between any two of them. The
//! bytes mean something only once they are whole: [`DiscardItems`] one way,
//! [`DiscardAnswer`] the other.
//!
//! Bounds: a part holds at most [`MAX_CHUNK_BYTES`] bytes and a transfer at
//! most [`MAX_DISCARD_PARTS`] of them; a request names at most
//! [`MAX_DISCARD_PATHS`] paths in at most [`MAX_DISCARD_BYTES`] bytes, which is
//! also all a tab has buffered on the server at any time, and an answer has at
//! most [`MAX_DISCARD_ANSWER_BYTES`]; a tab has one unfinished transfer per
//! direction, dropped after [`DISCARD_IDLE`] without a part and when the
//! connection drops, and at most [`MAX_DISCARD_RECORDINGS`] recordings and
//! [`MAX_DISCARD_LOOKUPS`] checks and lookups. A restore or deletion carries a
//! record per path, so [`MAX_DISCARD_PATHS`] of them fit when their paths are at
//! most about 235 bytes long on average; with longer ones the byte bound is
//! reached first. A client refuses what exceeds a
//! bound before it sends anything; the server refuses it again.
use crate::{
    git_discard::{DiscardOutcome, FileAfter, PathOutcome, RecordedState, SkipReason},
    protocol::{
        Chunk, FileFailure, Operation, ProtocolError, RemotePath, MAX_CHUNK_BYTES, MAX_PATH_BYTES,
        MAX_WIRE_TEXT_BYTES,
    },
};
use serde::{de, Deserialize, Deserializer, Serialize};
use std::{collections::HashSet, fmt, marker::PhantomData, time::Duration};

/// Most paths one discard request names.
pub const MAX_DISCARD_PATHS: u32 = 100_000;
/// Most bytes of one discard request, and of all requests a tab has buffered on
/// the server: unfinished and running.
pub const MAX_DISCARD_BYTES: u64 = 64 * 1024 * 1024;
/// Most bytes of one answer. The answer to any allowed request is shorter.
pub const MAX_DISCARD_ANSWER_BYTES: u64 = 80 * 1024 * 1024;
/// Most parts of one transfer.
pub const MAX_DISCARD_PARTS: u32 = 4096;
/// The part size this release sends: small enough for a keystroke not to wait
/// behind one on a slow link.
pub const DISCARD_PART_BYTES: usize = 32 * 1024;
/// Most recordings of one tab that run or hold their answer.
pub const MAX_DISCARD_RECORDINGS: usize = 4;
/// Most checks and lookups of one tab that run or hold their answer.
pub const MAX_DISCARD_LOOKUPS: usize = 4;
/// How long a transfer may go without a part, and an answer without being
/// read, before it is dropped.
pub const DISCARD_IDLE: Duration = Duration::from_secs(30);

/// What a discard transfer asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiscardVerb {
    /// Whether a restore would be refused as a whole. Names no path.
    Check,
    /// Which paths are submodules.
    Submodules,
    /// The states of the working files, for a question that opens now.
    Record,
    /// Write: working-tree files become their staged content.
    Restore,
    /// Write: index entries become those of the last commit.
    Unstage,
    /// Write: untracked files are deleted permanently.
    Delete,
}

impl DiscardVerb {
    /// The write it is, if it writes.
    pub const fn write(self) -> Option<WriteKind> {
        match self {
            Self::Check | Self::Submodules | Self::Record => None,
            Self::Restore => Some(WriteKind::Restore),
            Self::Unstage => Some(WriteKind::Unstage),
            Self::Delete => Some(WriteKind::Delete),
        }
    }
}

/// A write that holds the tab's one write slot on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WriteKind {
    Branch,
    Restore,
    Unstage,
    Delete,
    /// A fetch, pull, push or publish of the git sync strip.
    Sync,
}

/// The write running on the server now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunningWrite {
    /// Ask for its end with `BranchWriteStatus` for a branch write, with
    /// `SyncStatus` for a sync, with `DiscardStatus` for any other.
    pub write_id: u64,
    pub kind: WriteKind,
}

/// State of one discard job on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum DiscardJobState {
    /// Not a failure and not an unknown outcome.
    Running,
    /// Its answer can be read: `total` bytes in `parts` parts.
    Finished { parts: u32, total: u64 },
    /// The server has no record of it, or its answer was read or dropped.
    Unknown,
}

/// A path relative to the top level of a working tree, in git's bytes. Exact:
/// never text, never repaired, and spelled in one way only.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct GitPath(Vec<u8>);

impl GitPath {
    /// # Errors
    ///
    /// Empty or longer than [`MAX_PATH_BYTES`], absolute, holds a NUL, or a
    /// component is empty, `.` or `..`. A folder that git lists as `name/` has
    /// an empty last component: it is never the file of a row.
    pub fn new(bytes: impl Into<Vec<u8>>) -> Result<Self, ProtocolError> {
        let bytes = bytes.into();
        if bytes.len() > MAX_PATH_BYTES
            || bytes.contains(&0)
            || bytes
                .split(|byte| *byte == b'/')
                .any(|part| part.is_empty() || part == b"." || part == b"..")
        {
            return Err(ProtocolError::Path);
        }
        Ok(Self(bytes))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl TryFrom<String> for GitPath {
    type Error = ProtocolError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        use base64::Engine;
        if value.len() > MAX_PATH_BYTES.div_ceil(3) * 4 {
            return Err(ProtocolError::Limit);
        }
        Self::new(
            base64::engine::general_purpose::STANDARD
                .decode(value)
                .map_err(|_| ProtocolError::Malformed)?,
        )
    }
}

impl From<GitPath> for String {
    fn from(path: GitPath) -> Self {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(path.0)
    }
}

impl fmt::Debug for GitPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "GitPath(<{} bytes>)", self.0.len())
    }
}

/// The state of one working file as the server recorded it, sealed for the tab
/// and the path it was recorded for. The client holds it and sends it back
/// unchanged; it means nothing anywhere else.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscardRecord {
    #[serde(rename = "s")]
    state: RecordedState,
    #[serde(rename = "k")]
    seal: Seal,
}

impl DiscardRecord {
    pub(crate) const fn new(state: RecordedState, seal: [u8; SEAL_BYTES]) -> Self {
        Self {
            state,
            seal: Seal(seal),
        }
    }

    pub(crate) const fn state(&self) -> &RecordedState {
        &self.state
    }

    pub(crate) fn sealed_with(&self, seal: &[u8; SEAL_BYTES]) -> bool {
        self.seal.0 == *seal
    }
}

impl fmt::Debug for DiscardRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DiscardRecord(<opaque>)")
    }
}

pub(crate) const SEAL_BYTES: usize = 16;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
struct Seal([u8; SEAL_BYTES]);

impl TryFrom<String> for Seal {
    type Error = ProtocolError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        use base64::Engine;
        if value.len() > SEAL_BYTES.div_ceil(3) * 4 {
            return Err(ProtocolError::Limit);
        }
        base64::engine::general_purpose::STANDARD
            .decode(value)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .map(Self)
            .ok_or(ProtocolError::Malformed)
    }
}

impl From<Seal> for String {
    fn from(seal: Seal) -> Self {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(seal.0)
    }
}

/// One path of a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscardItem {
    #[serde(rename = "p")]
    pub path: GitPath,
    /// The previous path of a staged rename or copy.
    #[serde(rename = "o", default, skip_serializing_if = "Option::is_none")]
    pub original: Option<GitPath>,
    /// The confirmed row letter of a restore or unstage.
    #[serde(rename = "l", default, skip_serializing_if = "Option::is_none")]
    pub letter: Option<char>,
    /// What was recorded when the question opened, for a restore or deletion.
    #[serde(rename = "r", default, skip_serializing_if = "Option::is_none")]
    pub record: Option<DiscardRecord>,
}

impl DiscardItem {
    /// A path to record or to look up.
    pub const fn path(path: GitPath) -> Self {
        Self {
            path,
            original: None,
            letter: None,
            record: None,
        }
    }
}

/// The paths of one request, in order. Empty only for [`DiscardVerb::Check`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DiscardItems(#[serde(deserialize_with = "bounded_list")] pub Vec<DiscardItem>);

impl DiscardItems {
    /// The bytes of a request, none for [`DiscardVerb::Check`].
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Limit`] beyond a bound: nothing may be sent.
    /// [`ProtocolError::Malformed`] when an item lacks or has what `verb` does
    /// not allow, or a path is named twice.
    pub fn encode(&self, verb: DiscardVerb) -> Result<Vec<u8>, ProtocolError> {
        self.check(verb)?;
        if verb == DiscardVerb::Check {
            return Ok(Vec::new());
        }
        if self.0.len() > MAX_DISCARD_PATHS as usize {
            return Err(ProtocolError::Limit);
        }
        crate::protocol::encode_structured(self, MAX_DISCARD_BYTES)
    }

    /// The request whose whole bytes are `bytes`, which must name `paths` paths.
    ///
    /// # Errors
    ///
    /// See [`Self::encode`].
    pub fn decode(verb: DiscardVerb, paths: u32, bytes: &[u8]) -> Result<Self, ProtocolError> {
        let items: Self = if verb == DiscardVerb::Check && bytes.is_empty() {
            Self::default()
        } else {
            crate::protocol::decode_structured(bytes, MAX_DISCARD_BYTES)?
        };
        if items.0.len() != paths as usize {
            return Err(ProtocolError::Malformed);
        }
        items.check(verb)?;
        Ok(items)
    }

    fn check(&self, verb: DiscardVerb) -> Result<(), ProtocolError> {
        let fits = |item: &DiscardItem| {
            let has = (
                item.letter.is_some(),
                item.original.is_some(),
                item.record.is_some(),
            );
            match verb {
                DiscardVerb::Check => false,
                DiscardVerb::Submodules | DiscardVerb::Record => has == (false, false, false),
                DiscardVerb::Restore => has == (true, false, true),
                DiscardVerb::Unstage => has.0 && !has.2,
                DiscardVerb::Delete => has == (false, false, true),
            }
        };
        let mut known = HashSet::with_capacity(self.0.len());
        if (self.0.is_empty() && verb != DiscardVerb::Check)
            || !self.0.iter().all(fits)
            || !self.0.iter().all(|item| known.insert(&item.path))
        {
            return Err(ProtocolError::Malformed);
        }
        Ok(())
    }
}

/// How many parts this release sends `total` bytes in.
pub const fn discard_parts(total: u64) -> u32 {
    let parts = total.div_ceil(DISCARD_PART_BYTES as u64);
    if parts > u32::MAX as u64 {
        u32::MAX
    } else {
        parts as u32
    }
}

/// Part `part` of `bytes`, as this release cuts them.
pub fn discard_part(bytes: &[u8], part: u32) -> Option<Chunk> {
    bytes
        .chunks(DISCARD_PART_BYTES)
        .nth(part as usize)
        .and_then(|piece| Chunk::new(piece.to_vec()).ok())
}

/// Whether the stated size of a transfer is one a transfer can have.
pub(crate) const fn transfer_fits(parts: u32, total: u64, cap: u64) -> bool {
    total <= cap
        && parts <= MAX_DISCARD_PARTS
        && parts as u64 <= total
        && total <= parts as u64 * MAX_CHUNK_BYTES as u64
}

/// The bytes of one transfer as its numbered parts arrive. Any error ends it:
/// drop it and what it holds.
pub struct DiscardProgress {
    parts: u32,
    total: u64,
    next: u32,
    bytes: Vec<u8>,
}

impl DiscardProgress {
    /// A transfer of `total` bytes in `parts` parts, at most `cap` bytes.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Limit`] when a transfer cannot have that size.
    pub fn new(parts: u32, total: u64, cap: u64) -> Result<Self, ProtocolError> {
        if !transfer_fits(parts, total, cap) {
            return Err(ProtocolError::Limit);
        }
        Ok(Self {
            parts,
            total,
            next: 0,
            bytes: Vec::new(),
        })
    }

    /// Add part `part`.
    ///
    /// # Errors
    ///
    /// It is not the next one, is empty, is one too many, or the stated bytes
    /// and parts do not end together with it.
    pub fn append(&mut self, part: u32, data: &Chunk) -> Result<(), ProtocolError> {
        let data = data.as_bytes();
        let end = self.bytes.len() as u64 + data.len() as u64;
        if part != self.next || part >= self.parts || data.is_empty() || end > self.total {
            return Err(ProtocolError::Transfer);
        }
        // Every part still to come holds at least one byte and at most a chunk.
        let left = self.total - end;
        let parts_left = u64::from(self.parts - part - 1);
        if left < parts_left || left > parts_left * MAX_CHUNK_BYTES as u64 {
            return Err(ProtocolError::Transfer);
        }
        self.bytes.extend_from_slice(data);
        self.next += 1;
        Ok(())
    }

    pub const fn next_part(&self) -> u32 {
        self.next
    }

    pub const fn is_complete(&self) -> bool {
        self.next == self.parts
    }

    /// The whole bytes.
    ///
    /// # Errors
    ///
    /// The last part has not arrived: nothing of it may be used.
    pub fn finish(self) -> Result<Vec<u8>, ProtocolError> {
        if self.is_complete() {
            Ok(self.bytes)
        } else {
            Err(ProtocolError::Transfer)
        }
    }
}

impl fmt::Debug for DiscardProgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscardProgress")
            .field("parts", &self.parts)
            .field("total", &self.total)
            .field("next", &self.next)
            .finish()
    }
}

/// The frame that begins a transfer of `bytes`, the encoded form of `items`.
///
/// # Errors
///
/// [`ProtocolError::Limit`] beyond a bound.
pub fn discard_begin(
    transfer_id: u64,
    verb: DiscardVerb,
    root: RemotePath,
    toplevel: RemotePath,
    items: &DiscardItems,
    bytes: &[u8],
) -> Result<Operation, ProtocolError> {
    let total = bytes.len() as u64;
    let begin = Operation::DiscardBegin {
        transfer_id,
        verb,
        root,
        toplevel,
        paths: u32::try_from(items.0.len()).map_err(|_| ProtocolError::Limit)?,
        parts: discard_parts(total),
        total,
    };
    begin.validate()?;
    Ok(begin)
}

macro_rules! skip_reasons {
    ($($name:ident),+ $(,)?) => {
        /// [`SkipReason`] on the wire.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub enum SkipWire { $($name),+ }

        impl From<SkipReason> for SkipWire {
            fn from(reason: SkipReason) -> Self {
                match reason { $(SkipReason::$name => Self::$name),+ }
            }
        }

        impl From<SkipWire> for SkipReason {
            fn from(reason: SkipWire) -> Self {
                match reason { $(SkipWire::$name => Self::$name),+ }
            }
        }
    };
}

skip_reasons!(
    NoLongerAsConfirmed,
    OutsideRoot,
    Flagged,
    Unmerged,
    Submodule,
    IntentToAdd,
    NotInIndex,
    OtherEntries,
    FoldedName,
    NameNotExact,
    SameFile,
    NotPlainFile,
    BlockedParent,
    OtherDevice,
    GitFolder,
    MisreadName,
    ChangedSinceAsked,
    Unreadable,
    StateUnread,
    MissingContent,
    UnknownContent,
);

/// [`FileAfter`] on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileAfterWire {
    Removed,
    Emptied,
    Changed,
}

/// [`PathOutcome`] on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum OutcomeWire {
    Done,
    StillChanged,
    Skipped(SkipWire),
    NotDone,
    Incomplete {
        file: FileAfterWire,
        staged_readable: bool,
    },
    NotAttempted,
    Unknown,
}

impl From<PathOutcome> for OutcomeWire {
    fn from(outcome: PathOutcome) -> Self {
        match outcome {
            PathOutcome::Done => Self::Done,
            PathOutcome::StillChanged => Self::StillChanged,
            PathOutcome::Skipped(reason) => Self::Skipped(reason.into()),
            PathOutcome::NotDone => Self::NotDone,
            PathOutcome::Incomplete {
                file,
                staged_readable,
            } => Self::Incomplete {
                file: match file {
                    FileAfter::Removed => FileAfterWire::Removed,
                    FileAfter::Emptied => FileAfterWire::Emptied,
                    FileAfter::Changed => FileAfterWire::Changed,
                },
                staged_readable,
            },
            PathOutcome::NotAttempted => Self::NotAttempted,
            PathOutcome::Unknown => Self::Unknown,
        }
    }
}

impl From<OutcomeWire> for PathOutcome {
    fn from(outcome: OutcomeWire) -> Self {
        match outcome {
            OutcomeWire::Done => Self::Done,
            OutcomeWire::StillChanged => Self::StillChanged,
            OutcomeWire::Skipped(reason) => Self::Skipped(reason.into()),
            OutcomeWire::NotDone => Self::NotDone,
            OutcomeWire::Incomplete {
                file,
                staged_readable,
            } => Self::Incomplete {
                file: match file {
                    FileAfterWire::Removed => FileAfter::Removed,
                    FileAfterWire::Emptied => FileAfter::Emptied,
                    FileAfterWire::Changed => FileAfter::Changed,
                },
                staged_readable,
            },
            OutcomeWire::NotAttempted => Self::NotAttempted,
            OutcomeWire::Unknown => Self::Unknown,
        }
    }
}

/// What became of one untracked file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum DeletedWire {
    Deleted,
    Skipped(SkipWire),
    /// Its check passed and nothing was deleted: the file is gone already, or
    /// could not be deleted and is still there, as the reason says.
    Failed(FileFailure),
    /// The deletion stopped before it, because the tab was closed.
    NotAttempted,
}

/// One path of an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathAnswer<T> {
    #[serde(rename = "p")]
    pub path: GitPath,
    #[serde(rename = "r")]
    pub result: T,
}

/// Why nothing was done, or why it is not known: [`DiscardOutcome`] on the wire
/// without the result of a discard that ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum DiscardRefusal {
    Refused { message: String },
    FileFilters,
    Invalid { reason: String },
    Unavailable { reason: String },
    Unknown { reason: String },
}

impl From<DiscardRefusal> for DiscardOutcome {
    fn from(refusal: DiscardRefusal) -> Self {
        match refusal {
            DiscardRefusal::Refused { message } => Self::Refused { message },
            DiscardRefusal::FileFilters => Self::FileFilters,
            DiscardRefusal::Invalid { reason } => Self::Invalid { reason },
            DiscardRefusal::Unavailable { reason } => Self::Unavailable { reason },
            DiscardRefusal::Unknown { reason } => Self::Unknown { reason },
        }
    }
}

/// What a discard job answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum DiscardAnswer {
    /// A restore is not refused as a whole.
    Allowed,
    /// The submodules among the paths asked about.
    Submodules {
        #[serde(deserialize_with = "bounded_list")]
        paths: Vec<GitPath>,
    },
    /// One record per path asked about, in order.
    Recorded {
        #[serde(deserialize_with = "bounded_list")]
        records: Vec<DiscardRecord>,
    },
    /// A restore or unstage ran: one result per target, in order.
    Written {
        #[serde(deserialize_with = "bounded_list")]
        results: Vec<PathAnswer<OutcomeWire>>,
        /// Git's message: why it failed, or a warning when it did not.
        message: Option<String>,
    },
    /// A deletion of untracked files ran: one result per target, in order.
    Deleted {
        #[serde(deserialize_with = "bounded_list")]
        results: Vec<PathAnswer<DeletedWire>>,
    },
    /// Nothing was done, or it is not known what.
    Refused(DiscardRefusal),
}

impl DiscardAnswer {
    /// The bytes of an answer.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Limit`] beyond [`MAX_DISCARD_ANSWER_BYTES`].
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        crate::protocol::encode_structured(self, MAX_DISCARD_ANSWER_BYTES)
    }

    /// The answer whose whole bytes are `bytes`, when it answers exactly the
    /// request `verb` for `asked`.
    ///
    /// # Errors
    ///
    /// Too large, malformed, of another request, or with text beyond its bound.
    pub fn decode(
        verb: DiscardVerb,
        asked: &DiscardItems,
        bytes: &[u8],
    ) -> Result<Self, ProtocolError> {
        let answer: Self = crate::protocol::decode_structured(bytes, MAX_DISCARD_ANSWER_BYTES)?;
        let same = |count: usize, mut paths: Box<dyn Iterator<Item = &GitPath> + '_>| {
            count == asked.0.len() && asked.0.iter().all(|item| paths.next() == Some(&item.path))
        };
        let fits = match (&answer, verb) {
            (Self::Allowed, DiscardVerb::Check) => true,
            (Self::Submodules { paths }, DiscardVerb::Submodules) => {
                let known: HashSet<&GitPath> = asked.0.iter().map(|item| &item.path).collect();
                paths.iter().all(|path| known.contains(path))
            }
            (Self::Recorded { records }, DiscardVerb::Record) => records.len() == asked.0.len(),
            (Self::Written { results, message }, DiscardVerb::Restore | DiscardVerb::Unstage) => {
                message
                    .as_ref()
                    .is_none_or(|message| message.len() <= MAX_WIRE_TEXT_BYTES)
                    && same(
                        results.len(),
                        Box::new(results.iter().map(|result| &result.path)),
                    )
            }
            (Self::Deleted { results }, DiscardVerb::Delete) => same(
                results.len(),
                Box::new(results.iter().map(|result| &result.path)),
            ),
            (Self::Refused(refusal), _) => match refusal {
                DiscardRefusal::FileFilters => true,
                DiscardRefusal::Refused { message: text }
                | DiscardRefusal::Invalid { reason: text }
                | DiscardRefusal::Unavailable { reason: text }
                | DiscardRefusal::Unknown { reason: text } => text.len() <= MAX_WIRE_TEXT_BYTES,
            },
            _ => false,
        };
        if fits {
            Ok(answer)
        } else {
            Err(ProtocolError::UnexpectedResponse)
        }
    }
}

/// A list of at most [`MAX_DISCARD_PATHS`] elements, refused at the first one
/// too many: what it would take in memory is not bounded by its bytes alone.
fn bounded_list<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Bounded<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Bounded<T> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "at most {MAX_DISCARD_PATHS} elements")
        }

        fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut list = Vec::new();
            while let Some(element) = seq.next_element()? {
                if list.len() >= MAX_DISCARD_PATHS as usize {
                    return Err(de::Error::custom("too many elements"));
                }
                list.push(element);
            }
            Ok(list)
        }
    }

    deserializer.deserialize_seq(Bounded(PhantomData))
}
