//! The discard jobs of one SSH tab, as its client drives them.
//!
//! A job is one request of the discard protocol: a check, a lookup, a recording
//! or a write. Its request goes out in numbered parts, the next one only once
//! the last was acknowledged, so a keystroke never waits behind more than one
//! of them; then it is started, asked about until it has ended, and its answer
//! is read part by part and used only whole. Several jobs may run at a time,
//! but the server takes one request and gives one answer at a time.
//!
//! A job belongs to the root and the connection it was made under. When either
//! is gone, what of a write was not started is reported as not done, and a
//! write whose start was sent as of unknown outcome; nothing is ever sent
//! again. What the server may still be writing then is asked for with the
//! running-write query until it says that nothing runs.
//!
//! This is a model like `RemoteWorkspace`, which owns it: it does no I/O and
//! never reads a path.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use made_remote::protocol::{
    discard_begin, discard_part, DiscardAnswer, DiscardItems, DiscardJobState, DiscardProgress,
    DiscardVerb, ErrorCode, GitPath, Operation, ProtocolError, RemotePath,
    MAX_DISCARD_ANSWER_BYTES, WRITE_POLL_INTERVAL,
};

/// Where a discard acts: the root of the tab and the top level of the working
/// tree it is in, which the paths are relative to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscardPlace {
    /// The root of the tab.
    pub root: RemotePath,
    /// The top level, as git on the server reports it.
    pub toplevel: RemotePath,
}

/// `path` relative to `toplevel`, in git's bytes.
pub fn git_path(toplevel: &RemotePath, path: &RemotePath) -> Option<GitPath> {
    let rest = path.as_bytes().strip_prefix(toplevel.as_bytes())?;
    let relative = if toplevel.as_bytes() == b"/" {
        rest
    } else {
        rest.strip_prefix(b"/")?
    };
    GitPath::new(relative).ok()
}

/// How a discard job ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscardEnd {
    /// The server answered.
    Answer(DiscardAnswer),
    /// Nothing was started, for this reason.
    NotStarted(String),
    /// What happened is not known, for this reason.
    Unknown(String),
}

/// The end of one discard job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscardEvent {
    /// The job.
    pub job: u64,
    /// What it asked for.
    pub verb: DiscardVerb,
    /// How it ended.
    pub end: DiscardEnd,
}

/// Why a write that was never started is not done when the connection is lost.
pub const LOST_BEFORE_START: &str =
    "The SSH connection was lost before this was started, so nothing of it was done.";
/// What is said of a write whose connection is lost.
pub const LOST_UNKNOWN: &str =
    "The SSH connection was lost; the outcome is unknown until the changes are read again.";
/// Why a write was not started, or dropped, when the folder is another.
pub const OTHER_PLACE: &str = "This folder now belongs to another working tree.";
/// What is said of a write whose folder was left.
const LEFT_UNKNOWN: &str = "The folder changed while this was running; its outcome is not known.";
/// Why a write was not started when the server did not take it.
const NOT_TAKEN: &str = "The server could not take this request, so nothing of it was done.";
/// What is said of a write whose answer could not be read.
const UNREADABLE: &str =
    "The server's answer could not be read; the outcome is unknown until the changes are read again.";
/// What is said of a start that was not acknowledged in time.
const UNACKNOWLEDGED: &str = "The server did not acknowledge this in time; the outcome is unknown until the changes are read again.";
/// What is said of a write the server has no record of.
const FORGOTTEN: &str =
    "The server has no record of this any more; the outcome is unknown until the changes are read again.";

/// How soon a job that just started is asked about; doubled up to
/// [`WRITE_POLL_INTERVAL`].
const FIRST_POLL: Duration = Duration::from_millis(50);
/// How long a request the server had no room for waits before it is sent again.
/// Only of what writes nothing.
const RETRY: Duration = Duration::from_millis(250);

#[derive(Debug)]
enum Phase {
    /// Nothing was sent, and nothing is before `after`.
    Queued {
        after: Option<Instant>,
    },
    /// The request is going out.
    Beginning,
    Sending {
        next: u32,
    },
    /// The start was sent: a write may be running.
    Starting,
    Running {
        id: u64,
        asked: Option<Instant>,
        wait: Duration,
    },
    Reading {
        id: u64,
        progress: DiscardProgress,
    },
}

#[derive(Debug)]
struct Job {
    /// Also the id of its transfer.
    id: u64,
    verb: DiscardVerb,
    items: DiscardItems,
    bytes: Vec<u8>,
    place: DiscardPlace,
    phase: Phase,
    /// The request that is not answered yet.
    request: Option<u64>,
    /// Nobody wants the answer any more.
    dropped: bool,
}

impl Job {
    const fn writes(&self) -> bool {
        self.verb.write().is_some()
    }

    /// The server may have started it.
    const fn started(&self) -> bool {
        matches!(
            self.phase,
            Phase::Starting | Phase::Running { .. } | Phase::Reading { .. }
        )
    }

    const fn sends(&self) -> bool {
        matches!(
            self.phase,
            Phase::Beginning | Phase::Sending { .. } | Phase::Starting
        )
    }
}

/// What writes on the server besides the jobs of this client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Elsewhere {
    /// A write of this client may still run: not known until it is asked.
    Maybe,
    /// Something did, when it was last asked.
    Running,
    /// Nothing that is known of. The server refuses a second write all the same.
    Nothing,
}

/// The discard jobs of one tab.
#[derive(Debug)]
pub struct DiscardJobs {
    next: u64,
    jobs: Vec<Job>,
    /// Frames that drop what the server holds for a job nobody wants.
    cleanup: VecDeque<Operation>,
    events: Vec<DiscardEvent>,
    elsewhere: Elsewhere,
    /// To be asked under this connection, whatever is known.
    unasked: bool,
    query: Option<u64>,
    queried: Option<Instant>,
    /// A write of the server ended that no job answers for.
    ended: bool,
}

impl Default for DiscardJobs {
    fn default() -> Self {
        Self {
            next: 1,
            jobs: Vec::new(),
            cleanup: VecDeque::new(),
            events: Vec::new(),
            elsewhere: Elsewhere::Nothing,
            unasked: true,
            query: None,
            queried: None,
            ended: false,
        }
    }
}

impl DiscardJobs {
    /// Queue a job. The caller queues a write only while nothing else writes.
    ///
    /// # Errors
    ///
    /// Beyond a bound, or not a request that `verb` can make: nothing is queued.
    pub fn start(
        &mut self,
        verb: DiscardVerb,
        items: DiscardItems,
        place: DiscardPlace,
    ) -> Result<u64, ProtocolError> {
        let bytes = items.encode(verb)?;
        let id = self.next;
        discard_begin(
            id,
            verb,
            place.root.clone(),
            place.toplevel.clone(),
            &items,
            &bytes,
        )?;
        self.next = id.checked_add(1).ok_or(ProtocolError::Limit)?;
        self.jobs.push(Job {
            id,
            verb,
            items,
            bytes,
            place,
            phase: Phase::Queued { after: None },
            request: None,
            dropped: false,
        });
        Ok(id)
    }

    /// Whether a write of this client is on its way or running.
    pub fn writing(&self) -> bool {
        self.jobs.iter().any(Job::writes)
    }

    /// Whether parts of a request or an answer are on their way.
    pub fn moving(&self) -> bool {
        self.jobs.iter().any(|job| {
            job.sends() || matches!(job.phase, Phase::Queued { .. } | Phase::Reading { .. })
        })
    }

    /// Whether something else writes on the server, or may.
    pub fn writes_elsewhere(&self) -> bool {
        self.elsewhere != Elsewhere::Nothing
    }

    /// Whether something else was writing on the server when it was last asked.
    pub fn runs_elsewhere(&self) -> bool {
        self.elsewhere == Elsewhere::Running
    }

    /// Something may write on the server that no job here follows: ask.
    pub fn ask_what_writes(&mut self) {
        self.elsewhere = Elsewhere::Maybe;
        self.queried = None;
    }

    /// Drop a job that writes nothing, and what the server holds for it. A
    /// write is never cancelled.
    pub fn cancel(&mut self, id: u64) {
        let Some(at) = self.jobs.iter().position(|job| job.id == id) else {
            return;
        };
        if self.jobs[at].writes() {
            return;
        }
        match self.jobs[at].phase {
            // Its id is not known yet: dropped once it is.
            Phase::Starting => {
                self.jobs[at].dropped = true;
                return;
            }
            Phase::Queued { .. } => {}
            Phase::Beginning | Phase::Sending { .. } => {
                self.cleanup.push_back(Operation::DiscardAbort {
                    transfer_id: self.jobs[at].id,
                });
            }
            Phase::Running { id, .. } | Phase::Reading { id, .. } => {
                self.cleanup
                    .push_back(Operation::DiscardCancel { job_id: id });
            }
        }
        self.jobs.remove(at);
    }

    /// The tab shows `place` now: a write for another that was not started is
    /// dropped.
    pub fn drop_held(&mut self, place: &DiscardPlace) {
        while let Some(at) = self
            .jobs
            .iter()
            .position(|job| job.writes() && !job.started() && job.place != *place)
        {
            if self.jobs[at].sends() {
                self.cleanup.push_back(Operation::DiscardAbort {
                    transfer_id: self.jobs[at].id,
                });
            }
            self.end(at, DiscardEnd::NotStarted(OTHER_PLACE.to_owned()));
        }
    }

    /// What ended, once.
    pub fn take_events(&mut self) -> Vec<DiscardEvent> {
        std::mem::take(&mut self.events)
    }

    /// Whether a write of the server ended, once: what it changed is to be read.
    pub fn take_ended(&mut self) -> bool {
        std::mem::take(&mut self.ended)
    }

    /// The root was left or the connection lost: every job is over. What was
    /// not started is not done; a write that may have started has an unknown
    /// outcome and is asked about.
    pub fn abandon(&mut self, connection: bool) {
        self.cleanup.clear();
        self.query = None;
        let jobs = std::mem::take(&mut self.jobs);
        let mut started = false;
        for job in jobs {
            let end = if job.writes() && job.started() {
                started = true;
                DiscardEnd::Unknown(
                    if connection {
                        LOST_UNKNOWN
                    } else {
                        LEFT_UNKNOWN
                    }
                    .to_owned(),
                )
            } else {
                DiscardEnd::NotStarted(
                    if connection {
                        LOST_BEFORE_START
                    } else {
                        OTHER_PLACE
                    }
                    .to_owned(),
                )
            };
            self.events.push(DiscardEvent {
                job: job.id,
                verb: job.verb,
                end,
            });
        }
        if connection {
            self.unasked = true;
            self.queried = None;
        }
        if started {
            self.ask_what_writes();
        }
    }

    /// The operations to send now. Each is given to `send`, which returns the
    /// id of the request, or `None` when nothing can be sent now: it is tried
    /// again later. `query` says that the server may be asked what it writes.
    pub fn pump(
        &mut self,
        now: Instant,
        query: bool,
        mut send: impl FnMut(Operation) -> Option<u64>,
    ) {
        while let Some(operation) = self.cleanup.front() {
            if send(operation.clone()).is_none() {
                return;
            }
            self.cleanup.pop_front();
        }
        let due = (self.unasked || self.elsewhere != Elsewhere::Nothing)
            && self
                .queried
                .is_none_or(|at| now.saturating_duration_since(at) >= WRITE_POLL_INTERVAL);
        // A write of this client is followed by its own job.
        if query && due && self.query.is_none() && !self.writing() {
            self.query = send(Operation::WriteQuery);
            if self.query.is_none() {
                return;
            }
            self.queried = Some(now);
        }
        let sending = self.jobs.iter().any(Job::sends);
        if !sending {
            let next = self.jobs.iter_mut().find(
                |job| matches!(job.phase, Phase::Queued { after } if after.is_none_or(|at| now >= at)),
            );
            if let Some(job) = next {
                if let Ok(begin) = discard_begin(
                    job.id,
                    job.verb,
                    job.place.root.clone(),
                    job.place.toplevel.clone(),
                    &job.items,
                    &job.bytes,
                ) {
                    job.request = send(begin);
                    if job.request.is_none() {
                        return;
                    }
                    job.phase = Phase::Beginning;
                }
            }
        }
        let reading = self
            .jobs
            .iter()
            .find(|job| matches!(job.phase, Phase::Reading { .. }))
            .map(|job| job.id);
        let mut polling = self
            .jobs
            .iter()
            .any(|job| matches!(job.phase, Phase::Running { .. }) && job.request.is_some());
        for job in &mut self.jobs {
            if job.request.is_some() {
                continue;
            }
            let operation = match &mut job.phase {
                Phase::Queued { .. } | Phase::Beginning | Phase::Starting => continue,
                Phase::Sending { next } => match discard_part(&job.bytes, *next) {
                    Some(data) => Operation::DiscardChunk {
                        transfer_id: job.id,
                        part: *next,
                        data,
                    },
                    None => Operation::DiscardStart {
                        transfer_id: job.id,
                    },
                },
                // One answer is read at a time, so one question at a time is
                // enough.
                Phase::Running { id, asked, wait } => {
                    let waits = asked.is_some_and(|at| now.saturating_duration_since(at) < *wait);
                    if polling || reading.is_some() || waits {
                        continue;
                    }
                    Operation::DiscardStatus { job_id: *id }
                }
                Phase::Reading { id, progress } => {
                    if reading != Some(job.id) {
                        continue;
                    }
                    Operation::DiscardRead {
                        job_id: *id,
                        part: progress.next_part(),
                    }
                }
            };
            let starts = matches!(operation, Operation::DiscardStart { .. });
            let Some(request) = send(operation) else {
                return;
            };
            job.request = Some(request);
            match &mut job.phase {
                phase @ Phase::Sending { .. } if starts => *phase = Phase::Starting,
                Phase::Running { asked, wait, .. } => {
                    polling = true;
                    *wait = if asked.is_some() {
                        (*wait * 2).min(WRITE_POLL_INTERVAL)
                    } else {
                        *wait
                    };
                    *asked = Some(now);
                }
                _ => {}
            }
        }
    }

    /// The reply to request `request`. The reply of a job that is gone changes
    /// nothing.
    pub fn reply(&mut self, request: u64, reply: &Operation, now: Instant) {
        if self.query == Some(request) {
            self.query = None;
            if let Operation::WriteRunning { running } = reply {
                self.unasked = false;
                let before = self.elsewhere;
                self.elsewhere = match running {
                    Some(_) => Elsewhere::Running,
                    None => Elsewhere::Nothing,
                };
                // Also one that ended before it was first asked about.
                self.ended |= before != Elsewhere::Nothing && running.is_none();
            }
            return;
        }
        let Some(at) = self
            .jobs
            .iter()
            .position(|job| job.request == Some(request))
        else {
            return;
        };
        self.jobs[at].request = None;
        if let Operation::Error { code } = reply {
            // Only the server's own refusal says that nothing was started.
            let refused = !matches!(
                code,
                ErrorCode::Timeout | ErrorCode::SessionLost | ErrorCode::Cancelled
            );
            self.failed(at, *code, refused, now);
            return;
        }
        let job = &mut self.jobs[at];
        match (&mut job.phase, reply) {
            (phase @ Phase::Beginning, Operation::Ack) => *phase = Phase::Sending { next: 0 },
            (Phase::Sending { next }, Operation::Ack) => *next += 1,
            (
                Phase::Starting,
                Operation::DiscardStarted {
                    job_id,
                    fresh: true,
                },
            ) => {
                let id = *job_id;
                if job.dropped {
                    self.cleanup
                        .push_back(Operation::DiscardCancel { job_id: id });
                    self.jobs.remove(at);
                    return;
                }
                // What was sent is not needed any more.
                job.bytes = Vec::new();
                job.phase = Phase::Running {
                    id,
                    asked: None,
                    wait: FIRST_POLL,
                };
            }
            // Another write holds the server's one slot: nothing was started.
            (Phase::Starting, Operation::DiscardStarted { fresh: false, .. }) => {
                self.elsewhere = Elsewhere::Running;
                self.queried = None;
                self.end(
                    at,
                    DiscardEnd::NotStarted(crate::git_discard_view::BUSY_MESSAGE.to_owned()),
                );
            }
            (Phase::Running { id, .. }, Operation::DiscardState { state, .. }) => match state {
                DiscardJobState::Running => {}
                DiscardJobState::Finished { parts, total } => {
                    match DiscardProgress::new(*parts, *total, MAX_DISCARD_ANSWER_BYTES) {
                        Ok(progress) => job.phase = Phase::Reading { id: *id, progress },
                        Err(_) => self.end(at, DiscardEnd::Unknown(UNREADABLE.to_owned())),
                    }
                }
                DiscardJobState::Unknown => {
                    self.end(at, DiscardEnd::Unknown(FORGOTTEN.to_owned()));
                }
            },
            (Phase::Reading { progress, .. }, Operation::DiscardPart { part, data, .. }) => {
                if progress.append(*part, data).is_err() {
                    self.end(at, DiscardEnd::Unknown(UNREADABLE.to_owned()));
                } else if progress.is_complete() {
                    self.finish(at);
                }
            }
            // A reply that answers something else is not one.
            _ => self.failed(at, ErrorCode::InvalidRequest, false, now),
        }
    }

    /// Request `request` ended without a reply that can be used.
    pub fn no_reply(&mut self, request: u64, code: ErrorCode, now: Instant) {
        if self.query == Some(request) {
            self.query = None;
            return;
        }
        if let Some(at) = self
            .jobs
            .iter()
            .position(|job| job.request == Some(request))
        {
            self.jobs[at].request = None;
            self.failed(at, code, false, now);
        }
    }

    fn failed(&mut self, at: usize, code: ErrorCode, refused: bool, now: Instant) {
        let job = &mut self.jobs[at];
        match &mut job.phase {
            // Git is never given up on for a status that was not answered.
            Phase::Running { .. } => {}
            Phase::Reading { .. } => {
                self.end(at, DiscardEnd::Unknown(UNREADABLE.to_owned()));
            }
            // The server may have started it.
            Phase::Starting if !refused => {
                if job.dropped {
                    self.jobs.remove(at);
                } else {
                    self.end(at, DiscardEnd::Unknown(UNACKNOWLEDGED.to_owned()));
                }
            }
            // It had no room for it: what writes nothing is sent again, from
            // the start, unless nobody wants it.
            phase if code == ErrorCode::Limit && job.verb.write().is_none() && !job.dropped => {
                if matches!(phase, Phase::Sending { .. }) {
                    self.cleanup.push_back(Operation::DiscardAbort {
                        transfer_id: job.id,
                    });
                }
                *phase = Phase::Queued {
                    after: Some(now + RETRY),
                };
            }
            phase => {
                let sent = matches!(phase, Phase::Beginning | Phase::Sending { .. });
                if sent && code != ErrorCode::Stale {
                    self.cleanup.push_back(Operation::DiscardAbort {
                        transfer_id: job.id,
                    });
                }
                let reason = if code == ErrorCode::Stale {
                    OTHER_PLACE
                } else {
                    NOT_TAKEN
                };
                self.end(at, DiscardEnd::NotStarted(reason.to_owned()));
            }
        }
    }

    /// The last part of an answer arrived.
    fn finish(&mut self, at: usize) {
        let job = &mut self.jobs[at];
        let Phase::Reading { progress, .. } = std::mem::replace(&mut job.phase, Phase::Starting)
        else {
            return;
        };
        let end = progress
            .finish()
            .and_then(|bytes| DiscardAnswer::decode(job.verb, &job.items, &bytes))
            .map_or_else(
                |_| DiscardEnd::Unknown(UNREADABLE.to_owned()),
                DiscardEnd::Answer,
            );
        self.end(at, end);
    }

    fn end(&mut self, at: usize, end: DiscardEnd) {
        let job = self.jobs.remove(at);
        if job.writes() && matches!(end, DiscardEnd::Unknown(_)) {
            self.ask_what_writes();
        }
        if !job.dropped {
            self.events.push(DiscardEvent {
                job: job.id,
                verb: job.verb,
                end,
            });
        }
    }
}
