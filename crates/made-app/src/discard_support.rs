//! What the git view's Undo runs off the UI thread besides the discard core:
//! the removal of untracked files, the question whether the trash can take a
//! file, the check whether a restore is allowed here, and the read of a working
//! tree's submodules.
//!
//! Untracked files are not removed by git. The worker prepares the core's
//! guard once for one confirmation, after the unstage step, and then goes file
//! by file: the core checks the file right before its removal (exact name,
//! parents, kind, the state recorded when the question opened, and, once per
//! group, status and aliases), and the same worker removes it through the
//! explorer's guarded trash move or permanent deletion. Nothing is removed that
//! the check did not just allow. A removal that runs is never cancelled; only
//! quitting stops it between two files.
//!
//! Every reply carries the [`GitGate`] it was asked under and is dropped when
//! the root or connection has changed since.
//!
//! The questions and the deletions of an SSH tab are the server's to answer
//! ([`RemoteDiscards`]): none of the workers above is started for them, no path
//! of them becomes one of this machine, and no trash is asked about.

use std::collections::{BTreeSet, HashMap};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use made_remote::protocol::{
    DeletedWire, DiscardAnswer, DiscardItem, DiscardItems, DiscardRefusal, DiscardVerb, GitPath,
    RemotePath,
};

use crate::git_discard_view::{
    Checks, Discards, Mode, RemoteEffect, RemoteStep, RowView, Section, Ticket, UntrackedOutcome,
    BUSY_MESSAGE, TOO_MANY_FOR_SERVER,
};
use crate::remote_discard::{
    DiscardEnd, DiscardEvent, DiscardPlace, LOST_BEFORE_START, OTHER_PLACE,
};
use crate::remote_workspace::{
    file_failure_reason, ActionError, ConnectionState, RemoteGitGroup, RemoteWorkspace,
    NEEDS_UPDATED_HELPER,
};
use crate::wake::{AppWake, WakingSender};
use crate::worktree::{
    DiscardOutcome, GitGate, GitRunner, UntrackedRequest, WriteControl,
    DISCARD_FILE_FILTERS_MESSAGE, DISCARD_PENDING_AFTER,
};

/// Removes one path in the way a [`Mode`] says. Made by the explorer pane, which
/// owns the guarded trash move and permanent deletion.
pub type Remover = Arc<dyn Fn(&Path, Mode) -> UntrackedOutcome + Send + Sync>;

/// Says whether the trash can take a path.
pub type TrashProbe = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// A removal was refused because another one still runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemovalBusy;

/// The answer of one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupportReply {
    /// Whether the trash can take each path, in the order asked.
    Trash {
        /// What it was asked under.
        gate: GitGate,
        /// The question it answers.
        ticket: Ticket,
        /// One answer per path.
        usable: Vec<bool>,
    },
    /// The checks of a restore.
    Checks {
        /// What it was asked under.
        gate: GitGate,
        /// The question it answers.
        ticket: Ticket,
        /// What they found.
        checks: Checks,
    },
    /// The untracked files of one confirmation were removed or left alone.
    Deleted {
        /// What it was asked under.
        gate: GitGate,
        /// The confirmation it answers.
        confirmation: Ticket,
        /// One outcome per target, in order.
        outcomes: Vec<UntrackedOutcome>,
    },
}

impl SupportReply {
    const fn gate(&self) -> GitGate {
        match self {
            Self::Trash { gate, .. } | Self::Checks { gate, .. } | Self::Deleted { gate, .. } => {
                *gate
            }
        }
    }
}

struct RemovalJob {
    gate: GitGate,
    toplevel: PathBuf,
    request: UntrackedRequest,
    modes: Vec<Mode>,
    confirmation: Ticket,
    remover: Remover,
    flag: RemovalFlag,
}

/// Held from the request until the worker is done with it, however that ends.
struct RemovalFlag(Arc<AtomicBool>);

impl Drop for RemovalFlag {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

enum ReadJob {
    Trash {
        gate: GitGate,
        ticket: Ticket,
        paths: Vec<PathBuf>,
        probe: TrashProbe,
    },
    Checks {
        gate: GitGate,
        ticket: Ticket,
        toplevel: PathBuf,
    },
}

/// The workers of the git view's Undo besides the discard core's.
#[derive(Debug)]
pub struct SupportOps {
    runner: GitRunner,
    abort: Arc<AtomicBool>,
    removing: Arc<AtomicBool>,
    removals: Option<Sender<RemovalJob>>,
    reads: Option<Sender<ReadJob>>,
    handles: Vec<thread::JoinHandle<()>>,
    replies: Receiver<SupportReply>,
    reply_sender: WakingSender<SupportReply>,
}

impl SupportOps {
    /// Workers that run `runner`'s git for what they read.
    pub fn new(runner: GitRunner) -> Self {
        Self::with_wake(runner, AppWake::new())
    }

    /// [`Self::new`] whose replies wake the window through `wake`.
    pub fn with_wake(runner: GitRunner, wake: AppWake) -> Self {
        let (reply_sender, replies) = WakingSender::channel(wake);
        Self {
            runner,
            abort: Arc::new(AtomicBool::new(false)),
            removing: Arc::new(AtomicBool::new(false)),
            removals: None,
            reads: None,
            handles: Vec::new(),
            replies,
            reply_sender,
        }
    }

    /// Whether files are being removed.
    pub fn is_removing(&self) -> bool {
        self.removing.load(Ordering::SeqCst)
    }

    /// Remove the untracked files of `request`, in the repository whose top
    /// level is `toplevel`, one at a time, each checked right before it goes.
    /// Refused, starting nothing, while another removal runs.
    ///
    /// # Errors
    ///
    /// [`RemovalBusy`] while a removal runs.
    pub fn remove(
        &mut self,
        gate: GitGate,
        toplevel: PathBuf,
        request: UntrackedRequest,
        modes: Vec<Mode>,
        confirmation: Ticket,
        remover: Remover,
    ) -> Result<(), RemovalBusy> {
        if self.removing.swap(true, Ordering::SeqCst) {
            return Err(RemovalBusy);
        }
        let job = RemovalJob {
            gate,
            toplevel,
            request,
            modes,
            confirmation,
            remover,
            flag: RemovalFlag(Arc::clone(&self.removing)),
        };
        if self.removals.is_none() {
            self.removals = self.start_removals();
        }
        let unsent = match &self.removals {
            Some(removals) => removals.send(job).err().map(|failed| failed.0),
            None => Some(job),
        };
        if let Some(job) = unsent {
            let outcomes = vec![UntrackedOutcome::Unknown; job.request.targets.len()];
            let _ = self.reply_sender.send(SupportReply::Deleted {
                gate: job.gate,
                confirmation: job.confirmation,
                outcomes,
            });
        }
        Ok(())
    }

    /// Ask whether the trash can take `paths`.
    pub fn probe_trash(
        &mut self,
        gate: GitGate,
        ticket: Ticket,
        paths: Vec<PathBuf>,
        probe: TrashProbe,
    ) {
        self.read(ReadJob::Trash {
            gate,
            ticket,
            paths,
            probe,
        });
    }

    /// Check whether a restore is allowed in the working tree at `toplevel`.
    pub fn check_restore(&mut self, gate: GitGate, ticket: Ticket, toplevel: PathBuf) {
        self.read(ReadJob::Checks {
            gate,
            ticket,
            toplevel,
        });
    }

    fn read(&mut self, job: ReadJob) {
        if self.reads.is_none() {
            self.reads = self.start_reads();
        }
        let unsent = match &self.reads {
            Some(reads) => reads.send(job).err().map(|failed| failed.0),
            None => Some(job),
        };
        // Nothing would answer: say that nothing is known.
        match unsent {
            Some(ReadJob::Trash {
                gate,
                ticket,
                paths,
                ..
            }) => {
                let _ = self.reply_sender.send(SupportReply::Trash {
                    gate,
                    ticket,
                    usable: vec![false; paths.len()],
                });
            }
            Some(ReadJob::Checks { gate, ticket, .. }) => {
                let _ = self.reply_sender.send(SupportReply::Checks {
                    gate,
                    ticket,
                    checks: Checks::RestoreRefused(UNCHECKED_MESSAGE.to_owned()),
                });
            }
            None => {}
        }
    }

    /// The answers whose gate is `current`, in the order they came.
    pub fn poll(&mut self, current: GitGate) -> Vec<SupportReply> {
        self.replies
            .try_iter()
            .filter(|reply| reply.gate() == current)
            .collect()
    }

    /// The application is quitting: stop a removal between two files and wait
    /// briefly for its thread. Nothing further is reported.
    pub fn abandon_on_quit(&mut self) {
        self.abort.store(true, Ordering::SeqCst);
        self.removals = None;
        self.reads = None;
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(2);
        for handle in self.handles.drain(..) {
            while !handle.is_finished() && std::time::Instant::now() < limit {
                thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }

    fn start_removals(&mut self) -> Option<Sender<RemovalJob>> {
        let (removals, queue) = mpsc::channel::<RemovalJob>();
        let runner = self.runner.clone();
        let abort = Arc::clone(&self.abort);
        let sender = self.reply_sender.clone();
        let handle = thread::Builder::new()
            .name("made-git-discard-remove".to_owned())
            .spawn(move || {
                while let Ok(job) = queue.recv() {
                    let RemovalJob {
                        gate,
                        toplevel,
                        request,
                        modes,
                        confirmation,
                        remover,
                        flag,
                    } = job;
                    let count = request.targets.len();
                    let outcomes = catch_unwind(AssertUnwindSafe(|| {
                        remove_files(&runner, &abort, &toplevel, &request, &modes, &remover)
                    }))
                    .unwrap_or_else(|_| vec![UntrackedOutcome::Unknown; count]);
                    drop(flag);
                    if abort.load(Ordering::SeqCst) {
                        break;
                    }
                    let reply = SupportReply::Deleted {
                        gate,
                        confirmation,
                        outcomes,
                    };
                    if sender.send(reply).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        self.handles.push(handle);
        Some(removals)
    }

    fn start_reads(&mut self) -> Option<Sender<ReadJob>> {
        let (reads, queue) = mpsc::channel::<ReadJob>();
        let runner = self.runner.clone();
        let abort = Arc::clone(&self.abort);
        let sender = self.reply_sender.clone();
        let handle = thread::Builder::new()
            .name("made-git-discard-read".to_owned())
            .spawn(move || {
                while let Ok(job) = queue.recv() {
                    let reply = match job {
                        ReadJob::Trash {
                            gate,
                            ticket,
                            paths,
                            probe,
                        } => {
                            let usable = catch_unwind(AssertUnwindSafe(|| {
                                paths.iter().map(|path| probe(path)).collect::<Vec<_>>()
                            }))
                            .unwrap_or_else(|_| vec![false; paths.len()]);
                            SupportReply::Trash {
                                gate,
                                ticket,
                                usable,
                            }
                        }
                        ReadJob::Checks {
                            gate,
                            ticket,
                            toplevel,
                        } => SupportReply::Checks {
                            gate,
                            ticket,
                            checks: catch_unwind(AssertUnwindSafe(|| {
                                restore_checks(&runner, &abort, &toplevel)
                            }))
                            .unwrap_or_else(|_| {
                                Checks::RestoreRefused(UNCHECKED_MESSAGE.to_owned())
                            }),
                        },
                    };
                    if abort.load(Ordering::SeqCst) || sender.send(reply).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        self.handles.push(handle);
        Some(reads)
    }
}

/// Why a restore is not offered when its checks could not be made.
const UNCHECKED_MESSAGE: &str = "Made could not check this repository, so it will not discard changes here. You can discard them in the terminal.";

/// Remove the files of `request`: prepare the core's guard once, then check and
/// remove one file after the other. A quit stops it between two files.
fn remove_files(
    runner: &GitRunner,
    abort: &AtomicBool,
    toplevel: &Path,
    request: &UntrackedRequest,
    modes: &[Mode],
    remover: &Remover,
) -> Vec<UntrackedOutcome> {
    let count = request.targets.len();
    let control = WriteControl {
        soft_deadline: None,
        on_pending: None,
        abort: Some(abort),
    };
    let mut guard = match runner.untracked_guard(toplevel, request, &control) {
        Ok(guard) => guard,
        Err(outcome) => {
            let reason = refusal_text(&outcome);
            return vec![UntrackedOutcome::Refused(reason); count];
        }
    };
    let mut outcomes = Vec::with_capacity(count);
    for (at, target) in request.targets.iter().enumerate() {
        if abort.load(Ordering::SeqCst) {
            outcomes.push(UntrackedOutcome::Unknown);
            continue;
        }
        let mode = modes.get(at).copied().unwrap_or(Mode::Permanent);
        let outcome = match runner.check_untracked(&mut guard, at, &control) {
            Err(reason) => UntrackedOutcome::Skipped(reason),
            Ok(()) => remover(&toplevel.join(&target.path), mode),
        };
        outcomes.push(outcome);
    }
    outcomes
}

fn refusal_text(outcome: &DiscardOutcome) -> String {
    match outcome {
        DiscardOutcome::Refused { message } => message.clone(),
        DiscardOutcome::Invalid { reason }
        | DiscardOutcome::Unavailable { reason }
        | DiscardOutcome::Unknown { reason } => reason.clone(),
        DiscardOutcome::FileFilters => DISCARD_FILE_FILTERS_MESSAGE.to_owned(),
        DiscardOutcome::Finished(_) => UNCHECKED_MESSAGE.to_owned(),
    }
}

/// Whether a restore may run, as the discard core answers it. The core decides
/// again when it writes; this lets the dialog say so first.
fn restore_checks(runner: &GitRunner, abort: &AtomicBool, toplevel: &Path) -> Checks {
    let control = WriteControl {
        soft_deadline: None,
        on_pending: None,
        abort: Some(abort),
    };
    match runner.restore_refusal(toplevel, &control) {
        None => Checks::Passed,
        Some(refusal) => Checks::RestoreRefused(refusal_text(&refusal)),
    }
}

/// Which of `changed`, absolute paths in the working tree at `toplevel`, are
/// submodules. When git cannot say, every one of them may be.
pub fn read_submodules(
    runner: &GitRunner,
    toplevel: &Path,
    changed: &[PathBuf],
) -> BTreeSet<PathBuf> {
    if changed.is_empty() {
        return BTreeSet::new();
    }
    let relative: Option<Vec<PathBuf>> = changed
        .iter()
        .map(|path| path.strip_prefix(toplevel).ok().map(Path::to_path_buf))
        .collect();
    let found = relative.and_then(|paths| runner.submodules_among(toplevel, &paths).ok());
    match found {
        Some(found) => found.iter().map(|path| toplevel.join(path)).collect(),
        None => changed.iter().cloned().collect(),
    }
}

// --- an SSH tab -------------------------------------------------------------------

/// How soon the server is asked again which paths are submodules after it could
/// not say.
const SUBMODULES_RETRY: Duration = Duration::from_secs(2);

/// What a job of the server was asked for.
enum Asked {
    Record { ticket: Ticket, paths: Vec<GitPath> },
    Checks { ticket: Ticket },
    Submodules { paths: Vec<GitPath> },
    Step,
}

/// Undo in the git view of one SSH tab: its rows and questions, and the jobs on
/// the server that answer them. Nothing of it runs on this machine.
pub struct RemoteDiscards {
    model: Discards,
    /// The rows of `groups`, one for each, in their order.
    rows: Vec<RowView>,
    groups: Vec<RemoteGitGroup>,
    place: Option<DiscardPlace>,
    /// The root, its generation and the connection everything here belongs to.
    root: Option<RemotePath>,
    generation: u64,
    epoch: u64,
    /// Which paths of "Changes" are submodules, as far as the server said.
    submodules: HashMap<GitPath, bool>,
    /// When a lookup that failed is tried again.
    retry_submodules: Option<Instant>,
    jobs: HashMap<u64, Asked>,
    /// When the step that is out was started.
    step: Option<Instant>,
    /// A discard was running at the last tick.
    running: bool,
}

impl Default for RemoteDiscards {
    fn default() -> Self {
        Self {
            model: Discards::for_server(),
            rows: Vec::new(),
            groups: Vec::new(),
            place: None,
            root: None,
            generation: 0,
            epoch: 0,
            submodules: HashMap::new(),
            retry_submodules: None,
            jobs: HashMap::new(),
            step: None,
            running: false,
        }
    }
}

impl RemoteDiscards {
    /// The questions, the running discard and its result.
    pub const fn model(&self) -> &Discards {
        &self.model
    }

    /// [`Self::model`], to paint and to act on.
    pub const fn model_mut(&mut self) -> &mut Discards {
        &mut self.model
    }

    /// The rows Undo sees, in the order the git view lists them.
    pub fn rows(&self) -> &[RowView] {
        &self.rows
    }

    /// What painting needs: the model and the rows.
    pub fn parts_mut(&mut self) -> (&mut Discards, &[RowView]) {
        (&mut self.model, &self.rows)
    }

    /// Bring everything to what `workspace` shows now: apply what the server
    /// answered, drop what belongs to another root, and send what was asked.
    /// `unsaved` is the file open with unsaved edits.
    pub fn sync(
        &mut self,
        workspace: &mut RemoteWorkspace,
        unsaved: Option<&RemotePath>,
        now: Instant,
    ) {
        // Answers first: they were given for what was shown until now.
        for event in workspace.take_discard_events() {
            self.apply(event, now);
        }
        self.follow_identity(workspace);
        self.follow_rows(workspace);
        if self.retry_submodules.is_some_and(|at| now >= at) {
            self.retry_submodules = None;
            self.ask_submodules(workspace);
        }
        self.model.set_listing(
            self.jobs
                .values()
                .any(|asked| matches!(asked, Asked::Submodules { .. })),
        );
        self.model.set_unsaved_on_server(unsaved);
        self.model
            .set_busy_elsewhere(workspace.branch_writing() || workspace.writes_elsewhere());
        while let Some(effect) = self.model.take_remote_effect() {
            self.ask(workspace, effect);
        }
        while let Some(step) = self.model.next_remote_step() {
            self.start(workspace, step, now);
        }
        if self
            .step
            .is_some_and(|started| now.saturating_duration_since(started) >= DISCARD_PENDING_AFTER)
            && !self.model.is_still_running()
        {
            self.model.still_running();
        }
        let running = self.model.is_busy();
        if self.running && !running {
            // What was written is read again.
            self.step = None;
            let _ = workspace.note_written();
        }
        self.running = running;
        workspace.pump_discards(now);
    }

    /// Nothing of another root, or of another connection, is kept: a question,
    /// a result or a run of the old root is not the new one's. A connection that
    /// was lost, and a root that was asked for but not taken, leave the result
    /// that says so.
    fn follow_identity(&mut self, workspace: &RemoteWorkspace) {
        let identity = workspace.identity();
        let left = workspace.projection().requested_root.is_some();
        if identity.generation != self.generation || left {
            self.jobs.clear();
            self.model.close_questions();
            self.step = None;
            self.submodules.clear();
            self.retry_submodules = None;
        }
        if self.root.as_ref() != Some(workspace.root()) {
            self.model.abandon();
            self.root = Some(workspace.root().clone());
        }
        if identity.epoch != self.epoch {
            self.submodules.clear();
        }
        self.generation = identity.generation;
        self.epoch = identity.epoch;
    }

    fn follow_rows(&mut self, workspace: &mut RemoteWorkspace) {
        let supported = workspace.discards_supported();
        let available = self.model.is_available();
        self.model
            .set_unavailable((supported == Some(false)).then_some(NEEDS_UPDATED_HELPER));
        let connected = workspace.connection() == ConnectionState::Connected;
        let place = workspace
            .discard_place()
            .filter(|_| connected && supported.is_some());
        let groups = workspace
            .projection()
            .git_view
            .as_ref()
            .filter(|_| place.is_some())
            .map_or(&[][..], |view| view.groups.as_slice());
        if place == self.place
            && groups == self.groups.as_slice()
            && available == self.model.is_available()
        {
            return;
        }
        self.groups = groups.to_vec();
        if place != self.place {
            self.submodules.clear();
            if let Some(place) = &place {
                workspace.drop_held_discards(place);
            }
        }
        self.place = place;
        self.model.set_server_place(self.place.clone());
        self.ask_submodules(workspace);
        self.list();
    }

    /// The rows of what the git view lists. While the server has not said which
    /// paths of "Changes" are submodules, any may be one.
    fn list(&mut self) {
        let submodules = &self.submodules;
        let known = self.model.is_available();
        self.rows = match &self.place {
            Some(place) => RowView::rows_of_server(&self.groups, place, &|path| {
                known && submodules.get(path).copied().unwrap_or(true)
            }),
            None => Vec::new(),
        };
        self.model.set_rows(&self.rows);
    }

    /// Ask which listed paths of "Changes" are submodules: those not asked about
    /// yet, and those that were one.
    fn ask_submodules(&mut self, workspace: &mut RemoteWorkspace) {
        let Some(place) = self.place.clone().filter(|_| self.model.is_available()) else {
            return;
        };
        let listed: BTreeSet<GitPath> = self
            .groups
            .iter()
            .filter(|group| group.title == Section::Changes.title())
            .flat_map(|group| &group.rows)
            .filter_map(|row| crate::remote_discard::git_path(&place.toplevel, &row.path))
            .collect();
        self.submodules.retain(|path, _| listed.contains(path));
        let waiting: Vec<u64> = self
            .jobs
            .iter()
            .filter(|(_, asked)| matches!(asked, Asked::Submodules { .. }))
            .map(|(job, _)| *job)
            .collect();
        for job in waiting {
            workspace.cancel_discard(job);
            self.jobs.remove(&job);
        }
        let paths: Vec<GitPath> = listed
            .into_iter()
            .filter(|path| self.submodules.get(path).copied().unwrap_or(true))
            .collect();
        if paths.is_empty() {
            return;
        }
        let items = DiscardItems(paths.iter().cloned().map(DiscardItem::path).collect());
        if let Ok(job) = workspace.start_discard(DiscardVerb::Submodules, items, place) {
            self.jobs.insert(job, Asked::Submodules { paths });
        }
    }

    fn ask(&mut self, workspace: &mut RemoteWorkspace, effect: RemoteEffect) {
        let (ticket, verb, items, asked) = match effect {
            RemoteEffect::Close { ticket } => {
                let over: Vec<u64> = self
                    .jobs
                    .iter()
                    .filter(|(_, asked)| {
                        matches!(asked, Asked::Record { ticket: of, .. } | Asked::Checks { ticket: of } if *of == ticket)
                    })
                    .map(|(job, _)| *job)
                    .collect();
                for job in over {
                    workspace.cancel_discard(job);
                    self.jobs.remove(&job);
                }
                return;
            }
            RemoteEffect::Record { ticket, paths } => (
                ticket,
                DiscardVerb::Record,
                DiscardItems(paths.iter().cloned().map(DiscardItem::path).collect()),
                Asked::Record { ticket, paths },
            ),
            RemoteEffect::Checks { ticket } => (
                ticket,
                DiscardVerb::Check,
                DiscardItems::default(),
                Asked::Checks { ticket },
            ),
        };
        let started = match self.place.clone() {
            Some(place) => workspace.start_discard(verb, items, place),
            None => Err(ActionError::NotAttached),
        };
        match started {
            Ok(job) => {
                self.jobs.insert(job, asked);
            }
            Err(error) => self.model.remote_refused(ticket, refused_reason(error)),
        }
    }

    /// Start a step where it was confirmed, or not at all: nothing is kept for
    /// later.
    fn start(&mut self, workspace: &mut RemoteWorkspace, step: RemoteStep, now: Instant) {
        let moved = workspace.root() != &step.place.root
            || self
                .place
                .as_ref()
                .is_some_and(|place| place != &step.place);
        if moved {
            self.model.not_started(OTHER_PLACE);
            return;
        }
        match workspace.start_discard(step.verb, step.items, step.place) {
            Ok(job) => {
                self.jobs.insert(job, Asked::Step);
                self.step = Some(now);
            }
            Err(error) => self.model.not_started(refused_reason(error)),
        }
    }

    fn apply(&mut self, event: DiscardEvent, now: Instant) {
        let Some(asked) = self.jobs.remove(&event.job) else {
            return;
        };
        match asked {
            Asked::Record { ticket, paths } => match event.end {
                DiscardEnd::Answer(DiscardAnswer::Recorded { records }) => {
                    self.model
                        .remote_recorded(ticket, paths.into_iter().zip(records));
                }
                end => self.model.remote_refused(ticket, &end_reason(end)),
            },
            Asked::Checks { ticket } => {
                let checks = match event.end {
                    DiscardEnd::Answer(DiscardAnswer::Allowed) => Checks::Passed,
                    end => Checks::RestoreRefused(end_reason(end)),
                };
                self.model.checks_done(ticket, checks);
            }
            Asked::Submodules { paths } => {
                // When the server cannot say, every one of them may be one
                // until it can.
                let DiscardEnd::Answer(DiscardAnswer::Submodules { paths: found }) = event.end
                else {
                    self.retry_submodules = Some(now + SUBMODULES_RETRY);
                    return;
                };
                let found: BTreeSet<GitPath> = found.into_iter().collect();
                for path in paths {
                    let is = found.contains(&path);
                    self.submodules.insert(path, is);
                }
                self.list();
            }
            Asked::Step => {
                self.step = None;
                self.finish(event.verb, event.end);
            }
        }
    }

    fn finish(&mut self, verb: DiscardVerb, end: DiscardEnd) {
        match end {
            DiscardEnd::Answer(DiscardAnswer::Written { results, message }) => {
                let outcomes: Vec<_> = results
                    .into_iter()
                    .map(|result| result.result.into())
                    .collect();
                self.model
                    .remote_written(verb, &outcomes, message.as_deref());
            }
            DiscardEnd::Answer(DiscardAnswer::Deleted { results }) => {
                let outcomes = results
                    .into_iter()
                    .map(|result| match result.result {
                        DeletedWire::Deleted => UntrackedOutcome::Deleted,
                        DeletedWire::Skipped(reason) => UntrackedOutcome::Skipped(reason.into()),
                        DeletedWire::Failed(failure) => {
                            UntrackedOutcome::Refused(file_failure_reason(failure).to_owned())
                        }
                        DeletedWire::NotAttempted => UntrackedOutcome::NotAttempted,
                    })
                    .collect();
                self.model.deleted(outcomes);
            }
            DiscardEnd::Answer(DiscardAnswer::Refused(refusal)) => {
                let unknown = matches!(refusal, DiscardRefusal::Unknown { .. });
                let outcome = DiscardOutcome::from(refusal);
                match verb {
                    DiscardVerb::Restore => self.model.restored(outcome),
                    DiscardVerb::Unstage => self.model.unstaged(outcome),
                    _ if unknown => self.model.remote_lost(&refusal_text(&outcome)),
                    _ => self.model.deletion_refused(&refusal_text(&outcome)),
                }
            }
            DiscardEnd::NotStarted(reason) => self.model.not_started(&reason),
            // Nothing else answers a write.
            DiscardEnd::Answer(_) => self.model.remote_lost(UNCHECKED_MESSAGE),
            DiscardEnd::Unknown(reason) => self.model.remote_lost(&reason),
        }
    }
}

/// Why a request was not sent, in the words of a discard.
fn refused_reason(error: ActionError) -> &'static str {
    use made_remote::protocol::ProtocolError;
    match error {
        ActionError::Rejected(ProtocolError::Limit) => TOO_MANY_FOR_SERVER,
        ActionError::Rejected(ProtocolError::Path) => OTHER_PLACE,
        ActionError::ConnectionLost => LOST_BEFORE_START,
        ActionError::Busy => BUSY_MESSAGE,
        error => error.reason(),
    }
}

/// Why a question was not answered.
fn end_reason(end: DiscardEnd) -> String {
    match end {
        DiscardEnd::Answer(DiscardAnswer::Refused(refusal)) => {
            refusal_text(&DiscardOutcome::from(refusal))
        }
        DiscardEnd::Answer(_) => UNCHECKED_MESSAGE.to_owned(),
        DiscardEnd::NotStarted(reason) | DiscardEnd::Unknown(reason) => reason,
    }
}
