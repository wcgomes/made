//! The sync operations of one tab on the server: fetch, fast-forward-only
//! pull, push and publish, started by the client and run through the hardened
//! runner ([`GitRunner::sync`]) with the server user's own git, configuration
//! and credentials.
//!
//! A sync takes the tab's one write slot ([`WriteGate`]), shared with branch
//! writes and discards, before its thread starts, and keeps it until git has
//! ended. The supervisor's loop only starts the thread and answers for its
//! state, so the terminal never waits for git.
//!
//! The server runs no timer of its own and starts no sync by itself. The one
//! bound is the one an automatic fetch carries in its start request: the
//! runner stops git when it passes, whether or not a client is still
//! connected. A manual operation is never stopped for its duration; only the
//! end of the supervisor stops git, as it does a branch write.
use crate::{
    discard_protocol::WriteKind,
    discard_server::{WorkPoint, WorkProbe, WriteGate},
    git::GitRunner,
    git_sync::{SyncControl, SyncFailureKind, SyncOp, SyncOutcome},
    protocol::{ErrorCode, Operation, SyncState},
};
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc, Mutex, PoisonError},
    thread,
    time::Duration,
};

const FAILED_MESSAGE: &str =
    "Something failed on the server; the repository state is unknown until it is read again.";

/// The syncs of one tab: its write slot and the outcome of the last sync that
/// ended.
#[derive(Clone)]
pub(crate) struct Syncs {
    gate: WriteGate,
    last: Arc<Mutex<Option<(u64, SyncOutcome, bool)>>>,
}

impl Syncs {
    pub(crate) fn new(gate: &WriteGate) -> Self {
        Self {
            gate: gate.clone(),
            last: Arc::default(),
        }
    }

    /// Start `op` in the repository at `root` on a thread of its own and
    /// acknowledge at once. A second write while one runs starts nothing and
    /// names the one that runs.
    pub(crate) fn start(
        &self,
        git: &GitRunner,
        root: PathBuf,
        op: &SyncOp,
        automatic_bound_secs: Option<u32>,
        abort: &Arc<AtomicBool>,
        probe: &WorkProbe,
    ) -> Operation {
        let slot = match self.gate.start(WriteKind::Sync) {
            Ok(slot) => slot,
            Err(running) => {
                return Operation::SyncStarted {
                    sync_id: running,
                    fresh: false,
                }
            }
        };
        let id = slot.id();
        let runner = git.clone();
        let abort = Arc::clone(abort);
        let op = op.clone();
        let probe = probe.clone();
        let last = self.clone();
        let started = thread::Builder::new()
            .name("made-sync".to_owned())
            .spawn(move || {
                let (outcome, quiet) = catch_unwind(AssertUnwindSafe(|| {
                    probe.at(WorkPoint::BeforeWrite(WriteKind::Sync));
                    run(&runner, &root, &op, automatic_bound_secs, &abort)
                }))
                .unwrap_or_else(|_| {
                    (
                        SyncOutcome::Failed {
                            kind: SyncFailureKind::Other,
                            message: FAILED_MESSAGE.to_owned(),
                        },
                        false,
                    )
                });
                probe.at(WorkPoint::AfterWrite(WriteKind::Sync));
                // The outcome is kept before the slot is released, so a status
                // read never finds the sync neither running nor finished.
                *last.last.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some((id, outcome, quiet));
                drop(slot);
            });
        match started {
            Ok(_) => Operation::SyncStarted {
                sync_id: id,
                fresh: true,
            },
            Err(_) => Operation::Error {
                code: ErrorCode::Unavailable,
            },
        }
    }

    /// The state of the sync `id`: running while it holds the slot, finished
    /// when it was the last to end, unknown otherwise.
    pub(crate) fn state(&self, id: u64) -> SyncState {
        // The slot first: a sync stores its outcome before it releases it.
        if self
            .gate
            .running()
            .is_some_and(|running| running.write_id == id && running.kind == WriteKind::Sync)
        {
            return SyncState::Running;
        }
        match &*self.last.lock().unwrap_or_else(PoisonError::into_inner) {
            Some((last, outcome, quiet)) if *last == id => SyncState::Finished {
                outcome: outcome.clone(),
                quiet: *quiet,
            },
            _ => SyncState::Unknown,
        }
    }
}

/// Run one sync. An automatic fetch also reports whether it changed nothing
/// the strip shows, read before and after it as the client would.
fn run(
    git: &GitRunner,
    root: &std::path::Path,
    op: &SyncOp,
    automatic_bound_secs: Option<u32>,
    abort: &AtomicBool,
) -> (SyncOutcome, bool) {
    let kill_after = automatic_bound_secs.map(|secs| Duration::from_secs(u64::from(secs)));
    let before = kill_after.is_some().then(|| git.read_sync(root));
    let outcome = git.sync(
        root,
        op,
        &SyncControl {
            kill_after,
            abort: Some(abort),
        },
    );
    let quiet = outcome == SyncOutcome::Done
        && before.is_some_and(|before| before.is_some() && before == git.read_sync(root));
    (outcome, quiet)
}
