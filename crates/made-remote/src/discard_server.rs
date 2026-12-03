//! The discards of one tab on the server: the one request transfer, the jobs it
//! starts, their answers, and the one write that runs at a time.
//!
//! The supervisor's loop only moves bytes here: a request is gathered from its
//! parts, a job is started on a thread of its own, and an answer, encoded
//! there, is read part by part. Git, the disk and every list of paths belong to
//! the job's thread, so the loop that serves the terminal never waits for one.
//!
//! A write takes the tab's [`WriteGate`] before its thread starts and keeps it
//! until the last git process or deletion has ended, also when the thread
//! panics. Nothing but the end of the lease stops a git write; closing the tab
//! stops a deletion of untracked files between two files. A dropped connection
//! stops neither, and takes with it the unfinished transfer and every check,
//! lookup and recording.
use crate::{
    discard_protocol::{
        discard_part, discard_parts, DeletedWire, DiscardAnswer, DiscardItem, DiscardItems,
        DiscardJobState, DiscardProgress, DiscardRecord, DiscardRefusal, DiscardVerb, GitPath,
        OutcomeWire, PathAnswer, RunningWrite, SkipWire, WriteKind, DISCARD_IDLE,
        MAX_DISCARD_BYTES, MAX_DISCARD_LOOKUPS, MAX_DISCARD_RECORDINGS, SEAL_BYTES,
    },
    filesystem::{native, Filesystem},
    git::{GitCommand, GitRunner},
    git_branch::{bounded, BranchOutcome, WriteControl},
    git_discard::{
        record_states, DiscardKind, DiscardOutcome, DiscardRequest, DiscardTarget, RecordedState,
        UntrackedRequest, UntrackedTarget,
    },
    protocol::{Chunk, ErrorCode, Operation, RemotePath, WriteState},
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
    thread,
    time::{Duration, Instant},
};

const OUTSIDE_MESSAGE: &str = "A path lies outside this folder, so nothing was discarded.";
const PLACE_MESSAGE: &str =
    "This folder is no longer the repository you confirmed, so nothing was discarded.";
const MALFORMED_MESSAGE: &str = "The request was not understood, so nothing was discarded.";
const FAILED_MESSAGE: &str = "Something failed on the server, so what was discarded is not known.";

/// Files recorded between two looks at whether the recording is still wanted.
const RECORD_GROUP: usize = 64;

/// Where a test may interfere with a worker.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkPoint {
    /// Before a write starts.
    BeforeWrite(WriteKind),
    /// After a write ended, before its result is stored.
    AfterWrite(WriteKind),
    /// Before the untracked file at this position is checked.
    Deleting(usize),
    /// Before a group of files is recorded.
    Recording,
}

#[derive(Clone, Default)]
pub(crate) struct WorkProbe(Option<Arc<dyn Fn(WorkPoint) + Send + Sync>>);

impl WorkProbe {
    pub(crate) fn new(probe: impl Fn(WorkPoint) + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(probe)))
    }

    pub(crate) fn at(&self, point: WorkPoint) {
        if let Some(probe) = &self.0 {
            probe(point);
        }
    }
}

// --- one write at a time ----------------------------------------------------------

/// The one write of a tab: a branch write or a discard, whatever root or
/// connection started it.
#[derive(Clone, Default)]
pub(crate) struct WriteGate(Arc<Mutex<Writes>>);

#[derive(Default)]
struct Writes {
    next: u64,
    running: Option<RunningWrite>,
    last_branch: Option<(u64, BranchOutcome)>,
}

impl WriteGate {
    fn writes(&self) -> MutexGuard<'_, Writes> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next_id(&self) -> u64 {
        let mut writes = self.writes();
        writes.next += 1;
        writes.next
    }

    pub(crate) fn running(&self) -> Option<RunningWrite> {
        self.writes().running
    }

    /// Whether what runs is left to finish when the tab is closed: git is, a
    /// deletion of untracked files stops between two files.
    pub(crate) fn continues_after_close(&self) -> bool {
        self.running()
            .is_some_and(|write| write.kind != WriteKind::Delete)
    }

    /// Take the slot, or say which write has it.
    pub(crate) fn start(&self, kind: WriteKind) -> Result<WriteSlot, u64> {
        let mut writes = self.writes();
        if let Some(running) = writes.running {
            return Err(running.write_id);
        }
        writes.next += 1;
        let id = writes.next;
        writes.running = Some(RunningWrite { write_id: id, kind });
        Ok(WriteSlot {
            gate: self.clone(),
            id,
        })
    }

    pub(crate) fn branch_state(&self, id: u64) -> WriteState {
        let writes = self.writes();
        if writes.running.is_some_and(|running| running.write_id == id) {
            return WriteState::Running;
        }
        match &writes.last_branch {
            Some((last, outcome)) if *last == id => WriteState::Finished {
                outcome: outcome.clone(),
            },
            _ => WriteState::Unknown,
        }
    }
}

/// Held by the thread that writes, until nothing of the write runs any more.
pub(crate) struct WriteSlot {
    gate: WriteGate,
    id: u64,
}

impl WriteSlot {
    pub(crate) const fn id(&self) -> u64 {
        self.id
    }

    /// Release the slot and keep the outcome, in one step.
    pub(crate) fn finish_branch(self, outcome: BranchOutcome) {
        let mut writes = self.gate.writes();
        writes.running = None;
        writes.last_branch = Some((self.id, outcome));
    }
}

impl Drop for WriteSlot {
    fn drop(&mut self) {
        let mut writes = self.gate.writes();
        if writes
            .running
            .is_some_and(|running| running.write_id == self.id)
        {
            writes.running = None;
        }
    }
}

// --- transfers and jobs -----------------------------------------------------------

/// A share of something the tab has a bound on, returned when dropped.
struct Share {
    of: Arc<AtomicU64>,
    amount: u64,
}

impl Share {
    fn take(of: &Arc<AtomicU64>, amount: u64, limit: u64) -> Result<Self, ErrorCode> {
        // Only the supervisor's loop takes; its workers only give back.
        if of.load(Ordering::SeqCst).saturating_add(amount) > limit {
            return Err(ErrorCode::Limit);
        }
        of.fetch_add(amount, Ordering::SeqCst);
        Ok(Self {
            of: Arc::clone(of),
            amount,
        })
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.of.fetch_sub(self.amount, Ordering::SeqCst);
    }
}

/// What one `DiscardBegin` states.
pub(crate) struct Begin<'a> {
    pub(crate) transfer_id: u64,
    pub(crate) verb: DiscardVerb,
    pub(crate) root: &'a RemotePath,
    pub(crate) toplevel: &'a RemotePath,
    pub(crate) paths: u32,
    pub(crate) parts: u32,
    pub(crate) total: u64,
}

/// The unfinished request.
struct Transfer {
    id: u64,
    verb: DiscardVerb,
    toplevel: RemotePath,
    paths: u32,
    progress: DiscardProgress,
    /// Its part of [`MAX_DISCARD_BYTES`].
    reserved: Share,
    touched: Instant,
}

struct Job {
    verb: DiscardVerb,
    cancel: Arc<AtomicBool>,
    answer: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
    /// When it was last asked about, or still ran.
    touched: Instant,
    /// Counts it among the jobs of its sort while it runs or has an answer.
    _count: Option<Arc<Share>>,
}

impl Job {
    fn answer(&self) -> Option<Arc<Vec<u8>>> {
        self.answer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// The unfinished answer.
struct Reading {
    job: u64,
    next: u32,
    touched: Instant,
}

pub(crate) struct Discards {
    /// Seals the records of this tab.
    key: [u8; 32],
    idle: Duration,
    transfer: Option<Transfer>,
    reading: Option<Reading>,
    jobs: BTreeMap<u64, Job>,
    buffered: Arc<AtomicU64>,
    recordings: Arc<AtomicU64>,
    lookups: Arc<AtomicU64>,
    /// Worker threads that have not ended.
    workers: Arc<AtomicU64>,
    /// The tab was closed: a deletion stops between two files.
    stop: Arc<AtomicBool>,
    probe: WorkProbe,
}

impl Discards {
    pub(crate) fn new() -> Result<Self, ErrorCode> {
        let mut key = [0; 32];
        getrandom::fill(&mut key).map_err(|_| ErrorCode::Io)?;
        Ok(Self {
            key,
            idle: DISCARD_IDLE,
            transfer: None,
            reading: None,
            jobs: BTreeMap::new(),
            buffered: Arc::default(),
            recordings: Arc::default(),
            lookups: Arc::default(),
            workers: Arc::default(),
            stop: Arc::default(),
            probe: WorkProbe::default(),
        })
    }

    pub(crate) fn set_idle(&mut self, idle: Duration) {
        self.idle = idle;
    }

    pub(crate) fn set_probe(&mut self, probe: WorkProbe) {
        self.probe = probe;
    }

    /// Begin the request transfer, for the tab's current root only.
    pub(crate) fn begin(
        &mut self,
        begin: &Begin<'_>,
        root: &RemotePath,
        now: Instant,
    ) -> Result<(), ErrorCode> {
        if begin.root != root {
            return Err(ErrorCode::Stale);
        }
        self.expire(now);
        if self.transfer.is_some() {
            return Err(ErrorCode::Limit);
        }
        let progress = DiscardProgress::new(begin.parts, begin.total, MAX_DISCARD_BYTES)
            .map_err(|_| ErrorCode::Limit)?;
        self.transfer = Some(Transfer {
            id: begin.transfer_id,
            verb: begin.verb,
            toplevel: begin.toplevel.clone(),
            paths: begin.paths,
            progress,
            reserved: Share::take(&self.buffered, begin.total, MAX_DISCARD_BYTES)?,
            touched: now,
        });
        Ok(())
    }

    /// One part of the request transfer; a wrong one drops it whole.
    pub(crate) fn chunk(
        &mut self,
        id: u64,
        part: u32,
        data: &Chunk,
        now: Instant,
    ) -> Result<(), ErrorCode> {
        self.expire(now);
        let transfer = self
            .transfer
            .as_mut()
            .filter(|transfer| transfer.id == id)
            .ok_or(ErrorCode::InvalidRequest)?;
        if transfer.progress.append(part, data).is_err() {
            self.transfer = None;
            return Err(ErrorCode::InvalidRequest);
        }
        transfer.touched = now;
        Ok(())
    }

    pub(crate) fn abort_transfer(&mut self, id: u64) {
        self.transfer.take_if(|transfer| transfer.id == id);
    }

    /// Start the job of a whole transfer on a thread of its own and acknowledge
    /// at once. Whatever the answer, the transfer is used up.
    pub(crate) fn start(
        &mut self,
        id: u64,
        files: Filesystem,
        git: GitRunner,
        gate: &WriteGate,
        abort: &Arc<AtomicBool>,
        now: Instant,
    ) -> Result<Operation, ErrorCode> {
        self.expire(now);
        let transfer = self
            .transfer
            .take_if(|transfer| transfer.id == id)
            .ok_or(ErrorCode::InvalidRequest)?;
        let bytes = transfer
            .progress
            .finish()
            .map_err(|_| ErrorCode::InvalidRequest)?;
        let verb = transfer.verb;
        let (job_id, slot, count) = match verb.write() {
            Some(kind) => match gate.start(kind) {
                Ok(slot) => (slot.id(), Some(slot), None),
                Err(running) => {
                    return Ok(Operation::DiscardStarted {
                        job_id: running,
                        fresh: false,
                    })
                }
            },
            None => {
                let (of, limit) = if verb == DiscardVerb::Record {
                    (&self.recordings, MAX_DISCARD_RECORDINGS)
                } else {
                    (&self.lookups, MAX_DISCARD_LOOKUPS)
                };
                let count = Share::take(of, 1, limit as u64)?;
                (gate.next_id(), None, Some(Arc::new(count)))
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let work = Work {
            verb,
            toplevel: transfer.toplevel,
            paths: transfer.paths,
            files,
            git,
            key: self.key,
            cancel: Arc::clone(&cancel),
            stop: Arc::clone(&self.stop),
            abort: Arc::clone(abort),
            probe: self.probe.clone(),
        };
        let answer = Arc::default();
        let held = (
            slot,
            transfer.reserved,
            count.clone(),
            Share::take(&self.workers, 1, u64::MAX)?,
        );
        let answered: Arc<Mutex<Option<Arc<Vec<u8>>>>> = Arc::clone(&answer);
        thread::Builder::new()
            .name("made-discard".to_owned())
            .spawn(move || {
                let (slot, reserved, count, worker) = held;
                let bytes = catch_unwind(AssertUnwindSafe(|| {
                    encoded(&work.answer(bytes).unwrap_or_else(DiscardAnswer::Refused))
                }))
                .unwrap_or_else(|_| encoded(&failed()));
                // Nothing of the job runs any more. The next write may start
                // before this answer says that it may.
                drop((slot, reserved));
                *answered.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(bytes));
                drop((count, worker));
            })
            .map_err(|_| ErrorCode::Unavailable)?;
        if verb.write().is_some() {
            // Only the last write's answer is kept, and it has started.
            self.forget(|job| job.verb.write().is_some());
        }
        self.jobs.insert(
            job_id,
            Job {
                verb,
                cancel,
                answer,
                touched: now,
                _count: count,
            },
        );
        Ok(Operation::DiscardStarted {
            job_id,
            fresh: true,
        })
    }

    pub(crate) fn state(&mut self, id: u64, gate: &WriteGate, now: Instant) -> DiscardJobState {
        self.expire(now);
        let Some(job) = self.jobs.get_mut(&id) else {
            // The id of a branch write, learned from a refused start.
            return if gate.running().is_some_and(|write| write.write_id == id) {
                DiscardJobState::Running
            } else {
                DiscardJobState::Unknown
            };
        };
        job.touched = now;
        match job.answer() {
            Some(bytes) => DiscardJobState::Finished {
                parts: discard_parts(bytes.len() as u64),
                total: bytes.len() as u64,
            },
            None => DiscardJobState::Running,
        }
    }

    /// Part `part` of a finished answer: the next one, of one answer at a time.
    /// The answer is dropped with its last part.
    pub(crate) fn read(&mut self, id: u64, part: u32, now: Instant) -> Result<Chunk, ErrorCode> {
        self.expire(now);
        if self
            .reading
            .as_ref()
            .is_some_and(|reading| reading.job != id)
        {
            return Err(ErrorCode::Limit);
        }
        let job = self.jobs.get_mut(&id).ok_or(ErrorCode::InvalidRequest)?;
        let bytes = job.answer().ok_or(ErrorCode::InvalidRequest)?;
        let next = self.reading.take().map_or(0, |reading| reading.next);
        if part != next {
            return Err(ErrorCode::InvalidRequest);
        }
        let data = discard_part(&bytes, part).ok_or(ErrorCode::InvalidRequest)?;
        job.touched = now;
        if part + 1 >= discard_parts(bytes.len() as u64) {
            self.jobs.remove(&id);
        } else {
            self.reading = Some(Reading {
                job: id,
                next: part + 1,
                touched: now,
            });
        }
        Ok(data)
    }

    /// Drop a job that writes nothing. A write is never cancelled.
    pub(crate) fn cancel(&mut self, id: u64) -> Result<(), ErrorCode> {
        if self
            .jobs
            .get(&id)
            .is_some_and(|job| job.verb.write().is_some())
        {
            return Err(ErrorCode::InvalidRequest);
        }
        if let Some(job) = self.jobs.remove(&id) {
            job.cancel.store(true, Ordering::SeqCst);
        }
        self.reading.take_if(|reading| reading.job == id);
        Ok(())
    }

    /// The connection or the root is gone, and with it whatever was asked
    /// through it, except a write that started.
    pub(crate) fn leave(&mut self) {
        self.transfer = None;
        self.reading = None;
        self.forget(|job| job.verb.write().is_none());
    }

    /// The tab was closed: a deletion stops between two files.
    pub(crate) fn stop_deletion(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub(crate) fn bytes_held(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.buffered)
    }

    /// Whether a worker thread has not ended.
    pub(crate) fn working(&self) -> bool {
        self.workers.load(Ordering::SeqCst) > 0
    }

    /// Drop what went without a part, or without being read, for too long.
    /// When [`Self::expire`] next has something to do: the end of the idle
    /// time of the transfer, the read and each answered job it may forget,
    /// or `now + refresh` while such a job still runs (its idle time counts
    /// from its end, which nothing announces).
    pub(crate) fn next_expiry(&self, now: Instant, refresh: Duration) -> Option<Instant> {
        let jobs = self
            .jobs
            .values()
            .filter(|job| job.verb.write().is_none())
            .map(|job| match job.answer() {
                Some(_) => job.touched.checked_add(self.idle),
                None => Some(now + refresh),
            });
        self.transfer
            .as_ref()
            .map(|transfer| transfer.touched.checked_add(self.idle))
            .into_iter()
            .chain(
                self.reading
                    .as_ref()
                    .map(|reading| reading.touched.checked_add(self.idle)),
            )
            .chain(jobs)
            .flatten()
            .min()
    }

    pub(crate) fn expire(&mut self, now: Instant) {
        let idle = self.idle;
        let old = |touched: Instant| now.saturating_duration_since(touched) >= idle;
        self.transfer.take_if(|transfer| old(transfer.touched));
        self.reading.take_if(|reading| old(reading.touched));
        for job in self.jobs.values_mut() {
            if job.answer().is_none() {
                job.touched = now;
            }
        }
        self.forget(|job| job.verb.write().is_none() && old(job.touched));
    }

    fn forget(&mut self, unwanted: impl Fn(&Job) -> bool) {
        self.jobs.retain(|_, job| {
            let keep = !unwanted(job);
            if !keep {
                job.cancel.store(true, Ordering::SeqCst);
            }
            keep
        });
        let jobs = &self.jobs;
        self.reading
            .take_if(|reading| !jobs.contains_key(&reading.job));
    }
}

/// The bytes of `answer`, or of one that fits.
fn encoded(answer: &DiscardAnswer) -> Vec<u8> {
    answer
        .encode()
        .or_else(|_| failed().encode())
        .unwrap_or_default()
}

fn failed() -> DiscardAnswer {
    DiscardAnswer::Refused(DiscardRefusal::Unknown {
        reason: FAILED_MESSAGE.to_owned(),
    })
}

fn invalid(reason: &str) -> DiscardRefusal {
    DiscardRefusal::Invalid {
        reason: reason.to_owned(),
    }
}

// --- one job ----------------------------------------------------------------------

/// What the thread of one job has.
struct Work {
    verb: DiscardVerb,
    toplevel: RemotePath,
    paths: u32,
    files: Filesystem,
    git: GitRunner,
    key: [u8; 32],
    cancel: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
    probe: WorkProbe,
}

/// Where a discard acts, as the server resolves it.
struct Place {
    /// The canonical top level of the working tree.
    toplevel: PathBuf,
    /// The explorer root relative to it.
    root: PathBuf,
}

impl Work {
    fn answer(&self, bytes: Vec<u8>) -> Result<DiscardAnswer, DiscardRefusal> {
        let items = DiscardItems::decode(self.verb, self.paths, &bytes)
            .map_err(|_| invalid(MALFORMED_MESSAGE))?
            .0;
        drop(bytes);
        let place = self.place()?;
        self.confine(&items, &place)?;
        match self.verb {
            DiscardVerb::Check => {
                let control = WriteControl {
                    abort: Some(self.ends()),
                    ..WriteControl::default()
                };
                match self.git.restore_refusal(&place.toplevel, &control) {
                    None => Ok(DiscardAnswer::Allowed),
                    Some(outcome) => Err(refusal(outcome)),
                }
            }
            DiscardVerb::Submodules => self.submodules(&items, &place),
            DiscardVerb::Record => self.record(&items, &place),
            DiscardVerb::Restore => self.write(WriteKind::Restore, &items, &place),
            DiscardVerb::Unstage => self.write(WriteKind::Unstage, &items, &place),
            DiscardVerb::Delete => self.delete(&items, &place),
        }
    }

    /// What ends this job's reads of git early: a git write only the end of the
    /// lease, a deletion also the close of its tab, and everything else its
    /// connection.
    fn ends(&self) -> &AtomicBool {
        match self.verb.write() {
            None => &self.cancel,
            Some(WriteKind::Delete) => &self.stop,
            Some(_) => &self.abort,
        }
    }

    /// The working tree the tab's root is in now. It must be the one the
    /// request names: its paths and records mean nothing in another.
    fn place(&self) -> Result<Place, DiscardRefusal> {
        let root = self.files.root();
        let canonical = |path: &Path| fs::canonicalize(path).ok();
        let named = native(&self.toplevel)
            .ok()
            .and_then(|path| canonical(&path));
        let limits = self.git.limits();
        let reported = self
            .git
            .read_fixed(
                GitCommand::ShowToplevel,
                root,
                limits.deadline.map(|limit| Instant::now() + limit),
                limits.max_output_bytes,
                Some(self.ends()),
            )
            .map_err(|error| DiscardRefusal::Unavailable {
                reason: bounded(&error.to_string()),
            })?
            .stdout;
        let line = reported.strip_suffix(b"\n").unwrap_or(&reported);
        let toplevel =
            made_platform::os_string_from_bytes(line).and_then(|path| canonical(Path::new(&path)));
        match toplevel {
            Some(toplevel) if named.as_ref() == Some(&toplevel) => {
                // The root itself, not something that took its place.
                let relative = canonical(root)
                    .filter(|canonical| canonical == root)
                    .and_then(|root| root.strip_prefix(&toplevel).ok().map(Path::to_path_buf));
                match relative {
                    Some(root) => Ok(Place { toplevel, root }),
                    None => Err(invalid(PLACE_MESSAGE)),
                }
            }
            _ => Err(invalid(PLACE_MESSAGE)),
        }
    }

    /// Every path must lie in the explorer root, whatever is asked of it, or
    /// the whole request is refused.
    fn confine(&self, items: &[DiscardItem], place: &Place) -> Result<(), DiscardRefusal> {
        let root = made_platform::os_str_to_bytes(place.root.as_os_str())
            .ok_or_else(|| invalid(OUTSIDE_MESSAGE))?;
        let inside = |path: &GitPath| {
            root.is_empty()
                || path
                    .as_bytes()
                    .strip_prefix(&*root)
                    .is_some_and(|rest| rest.first() == Some(&b'/'))
        };
        if items
            .iter()
            .flat_map(|item| std::iter::once(&item.path).chain(&item.original))
            .all(inside)
        {
            Ok(())
        } else {
            Err(invalid(OUTSIDE_MESSAGE))
        }
    }

    fn submodules(
        &self,
        items: &[DiscardItem],
        place: &Place,
    ) -> Result<DiscardAnswer, DiscardRefusal> {
        let paths = items
            .iter()
            .map(|item| native_path(&item.path))
            .collect::<Result<Vec<_>, _>>()?;
        let found = self
            .git
            .submodules_among_with(
                &place.toplevel,
                &paths,
                &WriteControl {
                    abort: Some(self.ends()),
                    ..WriteControl::default()
                },
            )
            .map_err(refusal)?;
        let paths = found
            .iter()
            .map(|path| {
                made_platform::os_str_to_bytes(path.as_os_str())
                    .and_then(|bytes| GitPath::new(bytes).ok())
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| invalid(MALFORMED_MESSAGE))?;
        Ok(DiscardAnswer::Submodules { paths })
    }

    fn record(
        &self,
        items: &[DiscardItem],
        place: &Place,
    ) -> Result<DiscardAnswer, DiscardRefusal> {
        let mut records = Vec::with_capacity(items.len());
        for group in items.chunks(RECORD_GROUP) {
            self.probe.at(WorkPoint::Recording);
            if self.cancel.load(Ordering::SeqCst) {
                return Err(invalid(MALFORMED_MESSAGE));
            }
            let paths = group
                .iter()
                .map(|item| native_path(&item.path))
                .collect::<Result<Vec<_>, _>>()?;
            let states = record_states(&place.toplevel, &paths);
            for (item, state) in group.iter().zip(states) {
                let seal = self.seal(place, &item.path, &state)?;
                records.push(DiscardRecord::new(state, seal));
            }
        }
        Ok(DiscardAnswer::Recorded { records })
    }

    /// What ties a record to this tab, this working tree and its path.
    fn seal(
        &self,
        place: &Place,
        path: &GitPath,
        state: &RecordedState,
    ) -> Result<[u8; SEAL_BYTES], DiscardRefusal> {
        let state = serde_json::to_vec(state).map_err(|_| invalid(MALFORMED_MESSAGE))?;
        let toplevel = made_platform::os_str_to_bytes(place.toplevel.as_os_str())
            .ok_or_else(|| invalid(PLACE_MESSAGE))?;
        let mut inner = Sha256::new();
        inner.update(self.key);
        for part in [&*toplevel, path.as_bytes(), &state] {
            inner.update((part.len() as u64).to_be_bytes());
            inner.update(part);
        }
        let mut outer = Sha256::new();
        outer.update(self.key);
        outer.update(inner.finalize());
        let mut seal = [0; SEAL_BYTES];
        seal.copy_from_slice(&outer.finalize()[..SEAL_BYTES]);
        Ok(seal)
    }

    /// The recorded state of an item, if it was recorded here, for this path.
    fn recorded<'i>(
        &self,
        item: &'i DiscardItem,
        place: &Place,
    ) -> Result<Option<&'i RecordedState>, DiscardRefusal> {
        let Some(record) = &item.record else {
            return Ok(None);
        };
        let seal = self.seal(place, &item.path, record.state())?;
        Ok(record.sealed_with(&seal).then(|| record.state()))
    }

    /// Restore or unstage. A target with the record of another path, tab or
    /// machine is not given to the core: it is skipped as changed, and is an
    /// entry the others must not touch.
    fn write(
        &self,
        kind: WriteKind,
        items: &[DiscardItem],
        place: &Place,
    ) -> Result<DiscardAnswer, DiscardRefusal> {
        let discard = if kind == WriteKind::Restore {
            DiscardKind::Restore
        } else {
            DiscardKind::Unstage
        };
        let mut results = vec![OutcomeWire::Skipped(SkipWire::ChangedSinceAsked); items.len()];
        let mut targets = Vec::with_capacity(items.len());
        let mut given = Vec::with_capacity(items.len());
        for (at, item) in items.iter().enumerate() {
            let state = self.recorded(item, place)?;
            if item.record.is_some() && state.is_none() {
                continue;
            }
            targets.push(DiscardTarget {
                path: native_path(&item.path)?,
                original: item.original.as_ref().map(native_path).transpose()?,
                letter: item.letter.unwrap_or_default(),
                state: state.cloned(),
            });
            given.push(at);
        }
        let mut message = None;
        if !targets.is_empty() {
            self.probe.at(WorkPoint::BeforeWrite(kind));
            let outcome = self.git.write_discard_with(
                &place.toplevel,
                &DiscardRequest {
                    kind: discard,
                    root: place.root.clone(),
                    targets,
                },
                &WriteControl {
                    soft_deadline: None,
                    on_pending: None,
                    abort: Some(self.ends()),
                },
            );
            self.probe.at(WorkPoint::AfterWrite(kind));
            let report = match outcome {
                DiscardOutcome::Finished(report) if report.paths.len() == given.len() => report,
                outcome => return Err(refusal(outcome)),
            };
            for (at, result) in given.into_iter().zip(report.paths) {
                results[at] = result.outcome.into();
            }
            message = report.message;
        }
        Ok(DiscardAnswer::Written {
            results: answers(items, results),
            message,
        })
    }

    /// Delete untracked files, each right after its check allowed it. Closing
    /// the tab, or the end of the lease, stops it between two files.
    fn delete(
        &self,
        items: &[DiscardItem],
        place: &Place,
    ) -> Result<DiscardAnswer, DiscardRefusal> {
        let mut own = Vec::with_capacity(items.len());
        let mut targets = Vec::with_capacity(items.len());
        for item in items {
            let state = self.recorded(item, place)?;
            own.push(state.is_some());
            targets.push(UntrackedTarget {
                path: native_path(&item.path)?,
                state: state.cloned().unwrap_or(RecordedState::unreadable()),
            });
        }
        let request = UntrackedRequest {
            root: place.root.clone(),
            targets,
        };
        let control = WriteControl {
            abort: Some(self.ends()),
            ..WriteControl::default()
        };
        let stopped = || self.stop.load(Ordering::SeqCst) || self.abort.load(Ordering::SeqCst);
        self.probe.at(WorkPoint::BeforeWrite(WriteKind::Delete));
        let mut guard = self
            .git
            .untracked_guard(&place.toplevel, &request, &control)
            .map_err(refusal)?;
        let mut results = vec![DeletedWire::NotAttempted; items.len()];
        for (at, target) in request.targets.iter().enumerate() {
            self.probe.at(WorkPoint::Deleting(at));
            if stopped() {
                break;
            }
            if !own[at] {
                results[at] = DeletedWire::Skipped(SkipWire::ChangedSinceAsked);
                continue;
            }
            let checked = self.git.check_untracked(&mut guard, at, &control);
            // A check that was cut short says nothing of its file.
            if stopped() {
                break;
            }
            results[at] = match checked {
                Err(reason) => DeletedWire::Skipped(reason.into()),
                Ok(()) => match self
                    .files
                    .delete_untracked(&place.toplevel.join(&target.path))
                {
                    Ok(()) => DeletedWire::Deleted,
                    Err(reason) => DeletedWire::Failed(reason),
                },
            };
        }
        self.probe.at(WorkPoint::AfterWrite(WriteKind::Delete));
        Ok(DiscardAnswer::Deleted {
            results: answers(items, results),
        })
    }
}

fn answers<T>(items: &[DiscardItem], results: Vec<T>) -> Vec<PathAnswer<T>> {
    items
        .iter()
        .zip(results)
        .map(|(item, result)| PathAnswer {
            path: item.path.clone(),
            result,
        })
        .collect()
}

fn native_path(path: &GitPath) -> Result<PathBuf, DiscardRefusal> {
    made_platform::os_string_from_bytes(path.as_bytes())
        .map(PathBuf::from)
        .ok_or_else(|| invalid(MALFORMED_MESSAGE))
}

/// A core outcome that is not the result of a discard that ran.
fn refusal(outcome: DiscardOutcome) -> DiscardRefusal {
    match outcome {
        DiscardOutcome::Refused { message } => DiscardRefusal::Refused { message },
        DiscardOutcome::FileFilters => DiscardRefusal::FileFilters,
        DiscardOutcome::Invalid { reason } => DiscardRefusal::Invalid { reason },
        DiscardOutcome::Unavailable { reason } => DiscardRefusal::Unavailable { reason },
        DiscardOutcome::Unknown { reason } => DiscardRefusal::Unknown { reason },
        DiscardOutcome::Finished(_) => DiscardRefusal::Unknown {
            reason: FAILED_MESSAGE.to_owned(),
        },
    }
}
